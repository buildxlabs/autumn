//! One sandboxed Luau VM running one torrent provider.
//!
//! The VM is built and loaded in [`Vm::load`] and called through
//! [`Vm::search`]. Both run the script under a host `xpcall` wrapper, so an
//! uncaught error comes back with its message and `debug.traceback` instead
//! of mlua's own formatting. Callers serialise access through the actor in
//! [`crate::actor`] (ADR 0014), which also enforces [`crate::limits`].

use std::{mem::size_of, sync::Arc};

use domain::ExtensionId;
use mlua::{Function, Lua, LuaString, Table, Value, VmState};

use crate::{
    error::ExtensionError,
    host::{self, CallLog, CallSettings, Http, Network},
    limits::{Kill, KillSwitch, Limits},
    provider::{ProviderRequest, ProviderTorrent},
    scratch,
    settings::SettingsSnapshot,
};

/// Luau's error value for a failed allocation.
const OUT_OF_MEMORY: &str = "not enough memory";

/// The Luau row limit matches the number of rows search can use.
const MAX_RESULT_ROWS: usize = 200;
/// Limit decoded Rust row and file entries and UTF-8 text to one VM's memory budget.
const MAX_RESULT_BYTES: usize = Limits::PHASE_4.memory;

/// Prepended to the extension's source on its first line, so line numbers
/// don't move. Luau compiles a call through the *global* `pcall` or `xpcall`
/// to a fast path that runs the VM's builtin and skips [`KILL_GUARDS`];
/// through a local it makes an ordinary call to the guarded function.
const GUARD_PRELUDE: &str = "local pcall, xpcall = pcall, xpcall; ";

/// Wraps `pcall`, `xpcall` and `coroutine.resume` so a kill the host decided
/// on is raised again instead of caught, and a caught out-of-memory error
/// still counts as a memory kill (#267 §3). Runs with `is_killed` as its
/// argument, before `sandbox(true)` freezes the builtins.
const KILL_GUARDS: &str = r"
local is_killed = ...
local error, raw_pcall, raw_xpcall, raw_resume = error, pcall, xpcall, coroutine.resume
local function pass(ok, ...)
    if not ok and is_killed((...)) then
        error((...), 0)
    end
    return ok, ...
end
pcall = function(...)
    return pass(raw_pcall(...))
end
xpcall = function(fn, handler, ...)
    return pass(raw_xpcall(fn, function(err)
        if is_killed(err) then
            return err
        end
        return handler(err)
    end, ...))
end
coroutine.resume = function(...)
    return pass(raw_resume(...))
end
";

/// Runs `fn(arg)` under `xpcall` and returns `true, result` or
/// `false, { message, traceback }`. Builtins are captured as upvalues while
/// the VM is still writable, so nothing a script does can swap them out.
const PROTECTED_CALL: &str = r#"
local xpcall, tostring, type, traceback = xpcall, tostring, type, debug.traceback
return function(fn, arg)
    return xpcall(fn, function(err)
        local message
        if type(err) == "table" and type(err.message) == "string" then
            message = err.message
        else
            message = tostring(err)
        end
        return { message = message, traceback = traceback(nil, 2) }
    end, arg)
end
"#;

/// Globals removed before `sandbox(true)` (#267 §4). mlua's `require` reads
/// the filesystem and survives the sandbox; the other three complicate
/// isolation or compile code at run time.
const REMOVED_GLOBALS: [&str; 4] = ["require", "getfenv", "setfenv", "loadstring"];

/// Installs extra globals before `sandbox(true)`; tests use it for host
/// functions the host API doesn't offer.
pub(crate) type Prepare = fn(&Lua) -> mlua::Result<()>;

/// A loaded torrent provider and the VM it lives in.
#[derive(Debug)]
pub(crate) struct Vm {
    id: ExtensionId,
    lua: Lua,
    protected_call: Function,
    search: Function,
    switch: Arc<KillSwitch>,
    log: CallLog,
    http: Arc<Http>,
    settings: Arc<CallSettings>,
}

impl Vm {
    /// Builds a sandboxed VM capped at `memory` bytes, wires its interrupt to
    /// `switch`, and runs the provider chunk in it.
    ///
    /// # Errors
    ///
    /// - [`ExtensionError::Runtime`] when the chunk fails to compile or raises.
    /// - [`ExtensionError::InvalidProvider`] when it doesn't return a table
    ///   with a function `search`.
    /// - [`ExtensionError::Vm`] when preparing the VM fails.
    pub(crate) async fn load(
        id: ExtensionId,
        source: &str,
        memory: usize,
        switch: Arc<KillSwitch>,
        network: Network,
        prepare: Prepare,
        snapshot: &SettingsSnapshot,
    ) -> Result<Self, ExtensionError> {
        let lua = Lua::new();
        let globals = lua.globals();
        for name in REMOVED_GLOBALS {
            globals.raw_set(name, Value::Nil)?;
        }
        let log = CallLog::new(id.clone());
        let http = Http::new(network, Arc::clone(&switch));
        let settings = Arc::new(CallSettings::default());
        host::install(&lua, &log, &http, &settings)?;
        lua.load(KILL_GUARDS)
            .set_name("=autumn")
            .call::<()>(is_killed(&lua, &switch)?)?;
        let protected_call: Function = lua.load(PROTECTED_CALL).set_name("=autumn").eval()?;
        prepare(&lua)?;
        lua.sandbox(true)?;
        let interrupt_switch = Arc::clone(&switch);
        switch.attach(lua.set_interrupt_oneshot(move |lua| {
            sample_memory(lua);
            match interrupt_switch.reason() {
                Some(kill) => {
                    // Raise again at the next safepoint until the call unwinds.
                    interrupt_switch.rearm();
                    Err(mlua::Error::runtime(kill.message()))
                }
                None => Ok(VmState::Continue),
            }
        }));
        lua.set_memory_limit(memory)?;

        sample_memory(&lua);
        let chunk = lua
            .load(format!("{GUARD_PRELUDE}{source}"))
            .set_name(format!("={id}"))
            .into_function();
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(mlua::Error::SyntaxError { message, .. }) => {
                return Err(ExtensionError::runtime(message, String::new()));
            }
            Err(error) => return Err(error.into()),
        };
        let call = log.begin_call();
        http.begin_call();
        begin_settings(&log, &http, &settings, snapshot);
        let provider = protected(&protected_call, chunk, Value::Nil).await;
        sample_memory(&lua);
        drop(call);
        let provider = blocked_as_network(&http, provider)?;
        let search = provider_search(provider)?;
        Ok(Self {
            id,
            lua,
            protected_call,
            search,
            switch,
            log,
            http,
            settings,
        })
    }

    /// The switch that kills this VM's calls.
    pub(crate) fn switch(&self) -> Arc<KillSwitch> {
        Arc::clone(&self.switch)
    }

    /// Calls the provider's `search(request)` and decodes its rows.
    ///
    /// # Errors
    ///
    /// - [`ExtensionError::Runtime`] when the script raises.
    /// - [`ExtensionError::InvalidResult`] when it doesn't return an array or
    ///   exceeds the row or decoded byte limit.
    /// - [`ExtensionError::Vm`] when encoding the request fails.
    pub(crate) async fn search(
        &self,
        request: &ProviderRequest,
        snapshot: &SettingsSnapshot,
    ) -> Result<Vec<ProviderTorrent>, ExtensionError> {
        let request = encode_request(&self.lua, request)?;
        let _call = self.log.begin_call();
        self.http.begin_call();
        begin_settings(&self.log, &self.http, &self.settings, snapshot);
        let results = protected(
            &self.protected_call,
            self.search.clone(),
            Value::Table(request),
        )
        .await;
        sample_memory(&self.lua);
        let results = blocked_as_network(&self.http, results)?;
        decode_results(&self.id, results)
    }
}

fn sample_memory(lua: &Lua) {
    if scratch::active() {
        scratch::memory(lua.used_memory());
    }
}

/// Points a call's settings, log redaction and LAN host exceptions at
/// `snapshot`.
fn begin_settings(
    log: &CallLog,
    http: &Http,
    settings: &CallSettings,
    snapshot: &SettingsSnapshot,
) {
    log.set_secrets(snapshot.secrets());
    http.set_lan_exceptions(snapshot.lan());
    settings.begin_call(snapshot.clone());
}

/// Reports an uncaught `blocked` error from `autumn.http.fetch` as
/// [`ExtensionError::NetworkBlocked`], so health can tell it apart.
fn blocked_as_network(
    http: &Http,
    outcome: Result<Value, ExtensionError>,
) -> Result<Value, ExtensionError> {
    match outcome {
        Err(ExtensionError::Runtime { message, .. }) if http.was_blocked(&message) => {
            Err(ExtensionError::NetworkBlocked(message))
        }
        other => other,
    }
}

/// The guards' `is_killed(err)`: whether the host killed the call, counting
/// an out-of-memory error as a memory kill.
fn is_killed(lua: &Lua, switch: &Arc<KillSwitch>) -> mlua::Result<Function> {
    let switch = Arc::clone(switch);
    lua.create_function(move |_, err: Value| {
        let out_of_memory = match &err {
            Value::String(err) => err.as_bytes().as_ref() == OUT_OF_MEMORY.as_bytes(),
            Value::Error(err) => matches!(**err, mlua::Error::MemoryError(_)),
            _ => false,
        };
        if out_of_memory {
            switch.kill(Kill::Memory);
        }
        Ok(switch.reason().is_some())
    })
}

/// Runs `function(arg)` through the `xpcall` wrapper.
async fn protected(
    protected_call: &Function,
    function: Function,
    arg: Value,
) -> Result<Value, ExtensionError> {
    let (ok, value): (bool, Value) = protected_call.call_async((function, arg)).await?;
    if ok {
        return Ok(value);
    }
    let (message, traceback) = match value {
        Value::Table(error) => (
            error
                .raw_get::<Option<String>>("message")?
                .unwrap_or_default(),
            error
                .raw_get::<Option<String>>("traceback")?
                .unwrap_or_default(),
        ),
        // The handler itself failed, so `xpcall` returned its own message.
        other => (other.to_string()?, String::new()),
    };
    scratch::traceback(&traceback);
    Err(ExtensionError::runtime(message, traceback))
}

/// Checks the chunk's return is `{ search = function }` (#268 Q1).
fn provider_search(provider: Value) -> Result<Function, ExtensionError> {
    let Value::Table(provider) = provider else {
        return Err(ExtensionError::InvalidProvider(format!(
            "provider: expected table, got {}",
            provider.type_name()
        )));
    };
    match provider.raw_get::<Value>("search")? {
        Value::Function(search) => Ok(search),
        other => Err(ExtensionError::InvalidProvider(format!(
            "search: expected function, got {}",
            other.type_name()
        ))),
    }
}

/// A fresh, unfrozen request table; absent fields stay `nil`.
fn encode_request(lua: &Lua, request: &ProviderRequest) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.raw_set("keyword", request.keyword.as_str())?;
    if let Some(episode) = &request.episode {
        table.raw_set(
            "titles",
            lua.create_sequence_from(episode.titles.iter().map(String::as_str))?,
        )?;
        table.raw_set("season", episode.season)?;
        table.raw_set("episode", episode.episode)?;
    }
    table.raw_set("absolute_episode", request.absolute_episode)?;
    table.raw_set("anidb_aid", request.anidb_aid)?;
    table.raw_set("anidb_eid", request.anidb_eid)?;
    Ok(table)
}

/// Checks `results` is a sequence with keys exactly `1..n` and decodes each
/// row under the shared result limits (#268 Q4 step 1).
fn decode_results(
    id: &ExtensionId,
    results: Value,
) -> Result<Vec<ProviderTorrent>, ExtensionError> {
    let Value::Table(results) = results else {
        return Err(ExtensionError::InvalidResult(format!(
            "results: expected array, got {}",
            results.type_name()
        )));
    };
    let mut keys = Vec::new();
    for pair in results.pairs::<Value, Value>() {
        let (key, _) = pair?;
        if keys.len() == MAX_RESULT_ROWS {
            return Err(ExtensionError::InvalidResult(format!(
                "results: exceeds the {MAX_RESULT_ROWS}-row limit"
            )));
        }
        keys.push(key);
    }
    let len = keys.len();
    if let Some(key) = keys.iter().find(|key| !is_sequence_key(key, len)) {
        return Err(ExtensionError::InvalidResult(format!(
            "results: expected array, got table with key {}",
            describe(key)
        )));
    }
    let mut budget = ResultBudget(MAX_RESULT_BYTES);
    budget.charge(len * size_of::<ProviderTorrent>())?;
    let mut rows = Vec::with_capacity(len);
    for index in 1..=len {
        let row = results.raw_get::<Value>(index)?;
        rows.push(decode_row(id, index, &row, &mut budget)?);
    }
    Ok(rows)
}

/// Whether `key` is a whole number in `1..=len`.
fn is_sequence_key(key: &Value, len: usize) -> bool {
    match key {
        Value::Integer(index) => {
            usize::try_from(*index).is_ok_and(|index| (1..=len).contains(&index))
        }
        Value::Number(index) => {
            let len = f64::from(u32::try_from(len).unwrap_or(u32::MAX));
            index.fract() == 0.0 && (1.0..=len).contains(index)
        }
        _ => false,
    }
}

/// A short description of a malformed array key without running Luau code.
fn describe(key: &Value) -> String {
    match key {
        Value::String(key) => {
            let bytes = key.as_bytes();
            match bytes.get(..128) {
                Some(prefix) if prefix.len() < bytes.len() => {
                    format!("{:?}…", String::from_utf8_lossy(prefix))
                }
                _ => format!("{:?}", String::from_utf8_lossy(&bytes)),
            }
        }
        Value::Boolean(key) => key.to_string(),
        Value::Integer(key) => key.to_string(),
        Value::Number(key) => key.to_string(),
        other => other.type_name().to_owned(),
    }
}

/// Tracks decoded storage across all rows, including repeated references.
struct ResultBudget(usize);

impl ResultBudget {
    fn charge(&mut self, bytes: usize) -> Result<(), ExtensionError> {
        self.0 = self.0.checked_sub(bytes).ok_or_else(|| {
            ExtensionError::InvalidResult(format!(
                "results: exceeds the {MAX_RESULT_BYTES}-byte decoded result limit"
            ))
        })?;
        Ok(())
    }

    fn copy_string(&mut self, value: &LuaString) -> Result<String, ExtensionError> {
        let bytes = value.as_bytes();
        self.charge(bytes.len())?;
        if let Ok(text) = str::from_utf8(&bytes) {
            return Ok(text.to_owned());
        }

        // Lossy UTF-8 can expand invalid sequences. Count the replacement
        // bytes before allocating the Rust copy.
        let extra_bytes = bytes
            .utf8_chunks()
            .filter(|chunk| !chunk.invalid().is_empty())
            .map(|chunk| char::REPLACEMENT_CHARACTER.len_utf8() - chunk.invalid().len())
            .sum::<usize>();
        self.charge(extra_bytes)?;
        let mut text = String::with_capacity(bytes.len() + extra_bytes);
        for chunk in bytes.utf8_chunks() {
            text.push_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                text.push(char::REPLACEMENT_CHARACTER);
            }
        }
        Ok(text)
    }
}

/// Decodes one row; a non-table row decodes to an empty one, which `search`
/// drops for having no name.
fn decode_row(
    id: &ExtensionId,
    index: usize,
    row: &Value,
    budget: &mut ResultBudget,
) -> Result<ProviderTorrent, ExtensionError> {
    let Value::Table(row) = row else {
        tracing::debug!(
            target: "extension",
            extension = %id,
            "results[{index}]: expected table, got {}",
            row.type_name()
        );
        return Ok(ProviderTorrent::default());
    };
    let mut field = Field {
        id,
        index,
        row,
        budget,
    };
    Ok(ProviderTorrent {
        name: field.string("name")?,
        infohash: field.string("infohash")?,
        magnet_url: field.string("magnet_url")?,
        torrent_url: field.string("torrent_url")?,
        size: field.number("size")?,
        seeders: field.number("seeders")?,
        leechers: field.number("leechers")?,
        downloads: field.number("downloads")?,
        published: field.number("published")?,
        is_batch: field.boolean("is_batch")?,
        anidb_aid: field.number("anidb_aid")?,
        anidb_eid: field.number("anidb_eid")?,
        num_files: field.number("num_files")?,
        files: field.strings("files")?,
    })
}

/// Reads typed fields from one result row, clearing wrong types.
struct Field<'row> {
    id: &'row ExtensionId,
    index: usize,
    row: &'row Table,
    budget: &'row mut ResultBudget,
}

impl Field<'_> {
    fn string(&mut self, name: &str) -> Result<Option<String>, ExtensionError> {
        Ok(match self.row.raw_get::<Value>(name)? {
            Value::Nil => None,
            Value::String(value) => Some(self.budget.copy_string(&value)?),
            other => self.wrong_type(name, "string", &other),
        })
    }

    #[expect(
        clippy::as_conversions,
        clippy::cast_precision_loss,
        reason = "mlua reports a Luau double as Integer only when it converts back exactly"
    )]
    fn number(&self, name: &str) -> mlua::Result<Option<f64>> {
        Ok(match self.row.raw_get::<Value>(name)? {
            Value::Nil => None,
            Value::Number(value) => Some(value),
            Value::Integer(value) => Some(value as f64),
            other => self.wrong_type(name, "number", &other),
        })
    }

    fn boolean(&self, name: &str) -> mlua::Result<Option<bool>> {
        Ok(match self.row.raw_get::<Value>(name)? {
            Value::Nil => None,
            Value::Boolean(value) => Some(value),
            other => self.wrong_type(name, "boolean", &other),
        })
    }

    fn strings(&mut self, name: &str) -> Result<Option<Vec<String>>, ExtensionError> {
        Ok(match self.row.raw_get::<Value>(name)? {
            Value::Nil => None,
            Value::Table(list) => {
                let mut strings = Vec::new();
                for (index, value) in list.sequence_values::<Value>().enumerate() {
                    if let Ok(Value::String(value)) = value {
                        self.budget.charge(size_of::<String>())?;
                        strings.push(self.budget.copy_string(&value)?);
                    } else if scratch::active() {
                        scratch::cleared(self.index, &format!("files[{}]", index + 1), || {
                            "expected a string".to_owned()
                        });
                    }
                }
                Some(strings)
            }
            other => self.wrong_type(name, "array of strings", &other),
        })
    }

    fn wrong_type<T>(&self, name: &str, expected: &str, got: &Value) -> Option<T> {
        scratch::cleared(self.index, name, || {
            format!("expected {expected}, got {}", got.type_name())
        });
        tracing::debug!(
            target: "extension",
            extension = %self.id,
            "results[{}].{name}: expected {expected}, got {}",
            self.index,
            got.type_name()
        );
        None
    }
}
