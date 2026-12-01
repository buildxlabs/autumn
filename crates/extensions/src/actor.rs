//! One single-caller Tokio actor per extension, and the host handle that
//! routes calls to them (ADR 0003, ADR 0014).
//!
//! Each actor owns its extension's [`Vm`] and runs one call at a time under
//! [`Limits`]. Different extensions never share a VM or a queue, so a call
//! stuck in one extension never delays another. After any failure other than
//! `InvalidResult` (a clean return, #268 Q4) the VM is dropped and rebuilt,
//! re-running the chunk, on the next call.

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use domain::ExtensionId;
use net::{DeclaredHost, ExtensionHosts, GuardedClient};
use serde_json::{Map, Value};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

use crate::{
    declarative::Definition,
    error::ExtensionError,
    host::Network,
    limits::{KillSwitch, Limits, Metered, Watch},
    manifest::{Manifest, Payload},
    provider::{ProviderRequest, ProviderTorrent},
    runtime::{Prepare, Vm},
    scratch::{self, LogLine, Recorder, ScratchRun},
    settings::{NoSettings, SettingsSnapshot, SettingsSource},
};

/// How many calls may wait for one extension before callers wait to queue.
const QUEUE_DEPTH: usize = 32;

/// One torrent provider to run: its identity and code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSource {
    /// The manifest slug.
    pub id: ExtensionId,
    /// The display name.
    pub name: String,
    /// The manifest version.
    pub version: String,
    /// What runs: Luau source or a declarative definition.
    pub source: ProviderCode,
    /// The hosts its requests may reach (`permissions.hosts`).
    pub hosts: Vec<DeclaredHost>,
}

impl From<Manifest> for ProviderSource {
    /// Takes the provider code and host permissions from a manifest.
    fn from(manifest: Manifest) -> Self {
        let settings = manifest.setting_keys();
        let source = match manifest.payload {
            Payload::Luau(source) => ProviderCode::Luau(source),
            Payload::Declarative(definition) => ProviderCode::Declarative {
                definition,
                settings,
            },
        };
        Self {
            id: manifest.id,
            name: manifest.name,
            version: manifest.version.to_string(),
            source,
            hosts: manifest.hosts,
        }
    }
}

/// A provider's code, by runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProviderCode {
    /// Luau source, run in a sandboxed VM.
    Luau(String),
    /// A declarative definition (the manifest's `declarative` object), run
    /// natively (ADR 0016).
    Declarative {
        /// The definition.
        definition: Map<String, Value>,
        /// The setting keys the manifest declares, which its templates may
        /// read as `settings.<key>`.
        settings: Vec<String>,
    },
}

impl From<String> for ProviderCode {
    /// Luau source.
    fn from(source: String) -> Self {
        Self::Luau(source)
    }
}

/// A provider the host can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInfo {
    /// The manifest slug.
    pub id: ExtensionId,
    /// The display name.
    pub name: String,
    /// The manifest version.
    pub version: String,
}

/// The torrent providers' runtime: one actor per extension.
///
/// Cloning is cheap and shares the actors. They stop once every clone is
/// dropped, or when [`Self::stop`] is called.
#[derive(Debug, Clone)]
pub struct ExtensionHost {
    providers: Arc<[Provider]>,
}

#[derive(Debug)]
struct Provider {
    info: ProviderInfo,
    calls: mpsc::Sender<Call>,
    stop: watch::Sender<bool>,
    actor: Mutex<Option<JoinHandle<()>>>,
}

/// A queued `search` call and where its answer goes.
struct Call {
    request: ProviderRequest,
    reply: oneshot::Sender<Result<Vec<ProviderTorrent>, ExtensionError>>,
    /// Set when the caller drops its future, so the watchdog can interrupt
    /// Luau that is running.
    caller_gone: Arc<AtomicBool>,
}

/// Sets its flag when dropped.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl ExtensionHost {
    /// Starts one actor per provider. The first source with a given id wins;
    /// later duplicates are skipped with a warning.
    ///
    /// Every request goes through `http`, held to the source's declared
    /// hosts and rate-limited per extension id.
    ///
    /// Must be called inside a Tokio runtime. Each VM is built on its first
    /// call, and rebuilt on the next call after a failure.
    #[must_use]
    pub fn start(sources: Vec<ProviderSource>, http: &GuardedClient) -> Self {
        let settings: Arc<dyn SettingsSource> = Arc::new(NoSettings);
        Self::start_with_settings(sources, http, &settings)
    }

    /// [`Self::start`], with each call reading its `autumn.settings`, secret
    /// redaction and LAN host exceptions from a snapshot `settings` takes
    /// when the call starts (#307). A save during a call changes the next
    /// call only.
    #[must_use]
    pub fn start_with_settings(
        sources: Vec<ProviderSource>,
        http: &GuardedClient,
        settings: &Arc<dyn SettingsSource>,
    ) -> Self {
        Self::spawn(sources, http, Limits::PHASE_4, |_| Ok(()), settings)
    }

    /// Starts a host with shorter active CPU and wall-clock caps for fixtures.
    /// Memory and HTTP request caps are the same as in production.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn start_with_test_time_limits(
        sources: Vec<ProviderSource>,
        http: &GuardedClient,
        settings: &Arc<dyn SettingsSource>,
        cpu: std::time::Duration,
        wall: std::time::Duration,
    ) -> Self {
        let limits = Limits {
            cpu,
            wall,
            ..Limits::PHASE_4
        };
        Self::spawn(sources, http, limits, |_| Ok(()), settings)
    }

    /// [`Self::start`] under other caps and with extra globals, for tests.
    #[cfg(test)]
    pub(crate) fn start_with(
        sources: Vec<ProviderSource>,
        http: &GuardedClient,
        limits: Limits,
        prepare: Prepare,
    ) -> Self {
        let settings: Arc<dyn SettingsSource> = Arc::new(NoSettings);
        Self::spawn(sources, http, limits, prepare, &settings)
    }

    fn spawn(
        sources: Vec<ProviderSource>,
        http: &GuardedClient,
        limits: Limits,
        prepare: Prepare,
        settings: &Arc<dyn SettingsSource>,
    ) -> Self {
        let mut providers: Vec<Provider> = Vec::with_capacity(sources.len());
        for source in sources {
            if providers
                .iter()
                .any(|provider| provider.info.id == source.id)
            {
                tracing::warn!(extension = %source.id, "skipping a duplicate extension id");
                continue;
            }
            let (calls, queue) = mpsc::channel(QUEUE_DEPTH);
            let (stop, stopping) = watch::channel(false);
            let network = Network {
                client: http.clone(),
                hosts: ExtensionHosts::new(source.id.as_str(), source.hosts),
            };
            let actor = Actor {
                id: source.id.clone(),
                source: source.source,
                network,
                limits,
                prepare,
                settings: Arc::clone(settings),
                stopping,
                vm: None,
                definition: None,
            };
            let actor = tokio::spawn(actor.run(queue));
            providers.push(Provider {
                info: ProviderInfo {
                    id: source.id,
                    name: source.name,
                    version: source.version,
                },
                calls,
                stop,
                actor: Mutex::new(Some(actor)),
            });
        }
        Self {
            providers: providers.into(),
        }
    }

    /// The providers this host can run, in the order they were given.
    pub fn providers(&self) -> impl Iterator<Item = &ProviderInfo> {
        self.providers.iter().map(|provider| &provider.info)
    }

    /// Runs one provider's `search(request)`.
    ///
    /// Dropping the future while the call waits in the queue skips it without
    /// touching the VM; dropping it mid-call kills the call.
    ///
    /// # Errors
    ///
    /// - [`ExtensionError::UnknownExtension`] when no provider has `id`.
    /// - [`ExtensionError::Stopped`] when its actor has stopped.
    /// - [`ExtensionError::Cancelled`] when the extension is stopped while
    ///   the call waits or runs.
    /// - Otherwise the load, call or kill error from the VM.
    pub async fn search(
        &self,
        id: &ExtensionId,
        request: ProviderRequest,
    ) -> Result<Vec<ProviderTorrent>, ExtensionError> {
        let provider = self.provider(id)?;
        let (reply, answer) = oneshot::channel();
        let caller_gone = Arc::new(AtomicBool::new(false));
        let _guard = SetOnDrop(Arc::clone(&caller_gone));
        provider
            .calls
            .send(Call {
                request,
                reply,
                caller_gone,
            })
            .await
            .map_err(|_| ExtensionError::Stopped(id.clone()))?;
        answer
            .await
            .map_err(|_| ExtensionError::Stopped(id.clone()))?
    }

    /// Stops one extension's actor (disable, remove and update, #266 §5).
    ///
    /// Kills the call in flight, fails queued callers with
    /// [`ExtensionError::Cancelled`], and resolves once the VM is dropped.
    /// Later calls fail with [`ExtensionError::Stopped`].
    ///
    /// # Errors
    ///
    /// [`ExtensionError::UnknownExtension`] when no provider has `id`.
    pub async fn stop(&self, id: &ExtensionId) -> Result<(), ExtensionError> {
        let provider = self.provider(id)?;
        provider.stop.send_replace(true);
        let actor = provider
            .actor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(actor) = actor
            && let Err(error) = actor.await
        {
            tracing::warn!(extension = %id, %error, "extension actor ended abnormally");
        }
        Ok(())
    }

    /// Loads and calls one disposable provider under a single Phase 4 budget.
    ///
    /// The callback receives each redacted log line on the actor task. It
    /// must return promptly. Dropping this future interrupts the actor and
    /// cancels suspended HTTP. No installed host, settings source or health
    /// monitor is used.
    ///
    /// # Errors
    ///
    /// Returns a VM error if the task fails before invoking `finished`. The
    /// completion callback receives the report even after this future is
    /// dropped, including the cancellation outcome and partial telemetry.
    pub async fn run_scratch(
        source: ProviderSource,
        http: GuardedClient,
        snapshot: SettingsSnapshot,
        request: ProviderRequest,
        live_log: impl Fn(LogLine) + Send + Sync + 'static,
        finished: impl FnOnce(ScratchRun) + Send + 'static,
    ) -> Result<(), ExtensionError> {
        let (mut reply, answer) = oneshot::channel();
        let caller_gone = Arc::new(AtomicBool::new(false));
        let _guard = SetOnDrop(Arc::clone(&caller_gone));
        let recorder = Recorder::new(snapshot.secrets(), Box::new(live_log));
        let worker = Arc::clone(&recorder);
        tokio::spawn(scratch::RECORDER.scope(recorder, async move {
            let started = tokio::time::Instant::now();
            let (_stop, stopping) = watch::channel(false);
            let mut actor = Actor {
                network: Network {
                    client: http,
                    hosts: ExtensionHosts::new(format!("scratch:{}", source.id), source.hosts),
                },
                id: source.id,
                source: source.source,
                limits: Limits::PHASE_4,
                prepare: |_| Ok(()),
                settings: Arc::new(NoSettings),
                stopping,
                vm: None,
                definition: None,
            };
            let outcome = tokio::select! {
                biased;
                () = reply.closed() => Err(ExtensionError::Cancelled),
                outcome = actor.call(&request, caller_gone, Some(snapshot)) => outcome,
            };
            // Releasing the VM drops any suspended host futures before the
            // recorder drains their partial traces.
            drop(actor);
            let mut report = worker.finish(started, outcome);
            // A final synchronous poll can finish after the caller drops.
            if reply.is_closed() {
                report.outcome = Err(ExtensionError::Cancelled);
            }
            finished(report);
            let _ = reply.send(());
        }));
        answer
            .await
            .map_err(|_| ExtensionError::Vm("scratch task ended without a report".to_owned()))
    }

    /// Loads `source`'s chunk once under the Phase 4 limits, without calling
    /// `search`, so an install can refuse a provider that doesn't load
    /// (#310). During this preview HTTP requests are blocked locally.
    /// Top-level `autumn.settings.get` reads `settings`' defaults.
    /// A declarative source is compiled instead, so a bad definition is
    /// refused the same way.
    ///
    /// # Errors
    ///
    /// The load error: [`ExtensionError::Runtime`] for a compile error or a
    /// raise, [`ExtensionError::InvalidProvider`] when the chunk returns no
    /// `search` function, or a limit kill.
    pub async fn check_load(
        source: ProviderSource,
        http: &GuardedClient,
        settings: SettingsSnapshot,
    ) -> Result<(), ExtensionError> {
        let (_stop, stopping) = watch::channel(false);
        let mut actor = Actor {
            network: Network {
                client: http.clone(),
                hosts: ExtensionHosts::new(source.id.as_str(), Vec::new()),
            },
            id: source.id,
            source: source.source,
            limits: Limits::PHASE_4,
            prepare: |_| Ok(()),
            settings: Arc::new(NoSettings),
            stopping,
            vm: None,
            definition: None,
        };
        actor.load(&settings).await
    }

    fn provider(&self, id: &ExtensionId) -> Result<&Provider, ExtensionError> {
        self.providers
            .iter()
            .find(|provider| &provider.info.id == id)
            .ok_or_else(|| ExtensionError::UnknownExtension(id.clone()))
    }
}

/// The task that owns one extension's VM.
struct Actor {
    id: ExtensionId,
    source: ProviderCode,
    network: Network,
    limits: Limits,
    prepare: Prepare,
    settings: Arc<dyn SettingsSource>,
    stopping: watch::Receiver<bool>,
    vm: Option<Vm>,
    /// A declarative source's compiled definition, kept between calls.
    definition: Option<Definition>,
}

impl Actor {
    /// Serves calls in order until the host is dropped or stops this
    /// extension.
    async fn run(mut self, mut queue: mpsc::Receiver<Call>) {
        let mut stopping = self.stopping.clone();
        loop {
            let call = tokio::select! {
                biased;
                _ = stopping.wait_for(|stop| *stop) => break,
                call = queue.recv() => call,
            };
            let Some(Call {
                request,
                mut reply,
                caller_gone,
            }) = call
            else {
                return;
            };
            if reply.is_closed() {
                continue;
            }
            let outcome = tokio::select! {
                outcome = self.call(&request, caller_gone, None) => outcome,
                () = reply.closed() => Err(ExtensionError::Cancelled),
                _ = stopping.wait_for(|stop| *stop) => Err(ExtensionError::Cancelled),
            };
            if !matches!(outcome, Ok(_) | Err(ExtensionError::InvalidResult(_))) {
                self.vm = None;
            }
            // The caller may have gone in the meantime; nobody is left to tell.
            let _ = reply.send(outcome);
        }
        self.vm = None;
        queue.close();
        while let Some(call) = queue.recv().await {
            let _ = call.reply.send(Err(ExtensionError::Cancelled));
        }
    }

    /// Builds the VM under the limits, as the first call would.
    async fn load(&mut self, snapshot: &SettingsSnapshot) -> Result<(), ExtensionError> {
        let source = match &self.source {
            ProviderCode::Luau(source) => source,
            ProviderCode::Declarative {
                definition,
                settings,
            } => {
                return Definition::compile(definition, settings)
                    .map(drop)
                    .map_err(|error| ExtensionError::InvalidProvider(error.to_string()));
            }
        };
        let switch = Arc::new(KillSwitch::default());
        let watch = Watch::start(
            Arc::clone(&switch),
            self.limits,
            Arc::new(AtomicBool::new(false)),
            self.stopping.clone(),
        )?;
        let run = Metered::new(&watch, async {
            Vm::load(
                self.id.clone(),
                source,
                self.limits.memory,
                Arc::clone(&switch),
                self.network.clone(),
                self.prepare,
                snapshot,
            )
            .await
            .map(drop)
        });
        let outcome = tokio::time::timeout(self.limits.wall, run)
            .await
            .unwrap_or(Err(ExtensionError::WallTimeout));
        match switch.reason() {
            Some(kill) => Err(kill.into()),
            None => outcome,
        }
    }

    /// Runs one call under the limits, loading the VM first if needed.
    async fn call(
        &mut self,
        request: &ProviderRequest,
        caller_gone: Arc<AtomicBool>,
        scratch_snapshot: Option<SettingsSnapshot>,
    ) -> Result<Vec<ProviderTorrent>, ExtensionError> {
        let snapshot = async {
            match scratch_snapshot {
                Some(snapshot) => Ok(snapshot),
                None => self
                    .settings
                    .snapshot(&self.id)
                    .await
                    .map_err(ExtensionError::Vm),
            }
        };
        let source = match &self.source {
            ProviderCode::Luau(source) => source,
            ProviderCode::Declarative {
                definition,
                settings,
            } => {
                let compiled = match &self.definition {
                    Some(compiled) => compiled,
                    None => self.definition.insert(
                        Definition::compile(definition, settings)
                            .map_err(|error| ExtensionError::InvalidProvider(error.to_string()))?,
                    ),
                };
                let network = &self.network;
                let run = async {
                    // The same per-call snapshot a Luau call reads: values,
                    // secrets and LAN host exceptions (#307).
                    let snapshot = snapshot.await?;
                    let network = Network {
                        client: network.client.clone(),
                        hosts: network.hosts.clone().with_lan_exceptions(snapshot.lan()),
                    };
                    let now = time::OffsetDateTime::now_utc().unix_timestamp();
                    compiled
                        .search(request, &snapshot.template_values(), &network, now)
                        .await
                };
                return tokio::time::timeout(self.limits.wall, run)
                    .await
                    .unwrap_or(Err(ExtensionError::WallTimeout));
            }
        };
        let switch = self
            .vm
            .as_ref()
            .map_or_else(|| Arc::new(KillSwitch::default()), Vm::switch);
        let watch = Watch::start(
            Arc::clone(&switch),
            self.limits,
            caller_gone,
            self.stopping.clone(),
        )?;
        let run = Metered::new(&watch, async {
            let snapshot = snapshot.await?;
            let vm = match &mut self.vm {
                Some(vm) => vm,
                vm @ None => vm.insert(
                    Vm::load(
                        self.id.clone(),
                        source,
                        self.limits.memory,
                        Arc::clone(&switch),
                        self.network.clone(),
                        self.prepare,
                        &snapshot,
                    )
                    .await?,
                ),
            };
            vm.search(request, &snapshot).await
        });
        let outcome = tokio::time::timeout(self.limits.wall, run)
            .await
            .unwrap_or(Err(ExtensionError::WallTimeout));
        // A kill decides the outcome, whatever the script returned.
        match switch.reason() {
            Some(kill) => Err(kill.into()),
            None => outcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::AtomicUsize,
        time::{Duration, Instant},
    };

    use mlua::Lua;

    use super::*;

    /// Short caps so kills land fast.
    const TEST_LIMITS: Limits = Limits {
        memory: 4 * 1024 * 1024,
        cpu: Duration::from_millis(200),
        wall: Duration::from_millis(400),
    };

    /// How many `hang()` futures have been dropped.
    static HANG_DROPS: AtomicUsize = AtomicUsize::new(0);

    struct DropProbe;

    impl Drop for DropProbe {
        fn drop(&mut self) {
            HANG_DROPS.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Installs `hang()`, a host function that never resolves.
    fn install_hang(lua: &Lua) -> mlua::Result<()> {
        let hang = lua.create_async_function(|_, ()| async {
            let _probe = DropProbe;
            std::future::pending::<()>().await;
            Ok(())
        })?;
        lua.globals().raw_set("hang", hang)
    }

    fn client() -> GuardedClient {
        GuardedClient::new().unwrap()
    }

    fn source(lua: &str) -> ProviderSource {
        ProviderSource {
            id: ExtensionId::new("t"),
            name: "T".to_owned(),
            version: "1.0.0".to_owned(),
            source: lua.to_owned().into(),
            hosts: Vec::new(),
        }
    }

    fn host(lua: &str) -> ExtensionHost {
        ExtensionHost::start_with(vec![source(lua)], &client(), TEST_LIMITS, install_hang)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scratch_cancellation_during_synchronous_finalization_wins() {
        let finishing = Arc::new(tokio::sync::Notify::new());
        let blocked = Arc::clone(&finishing);
        let (release, resume) = std::sync::mpsc::channel();
        let resume = Mutex::new(resume);
        let (finished, report) = oneshot::channel();
        let script = source(
            r#"
            return {search = function()
                for _ = 1, 201 do print("line") end
                return {}
            end}
        "#,
        );
        let run = tokio::spawn(ExtensionHost::run_scratch(
            script,
            client(),
            SettingsSnapshot::default(),
            ProviderRequest::keyword("fixture"),
            move |line| {
                // The overflow note is emitted after search has returned.
                if line.message.ends_with("lines dropped") {
                    blocked.notify_one();
                    resume
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                }
            },
            move |run| finished.send(run).unwrap(),
        ));
        tokio::time::timeout(Duration::from_secs(5), finishing.notified())
            .await
            .unwrap();
        run.abort();
        assert!(run.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        let report = tokio::time::timeout(Duration::from_secs(5), report)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(report.outcome.unwrap_err(), ExtensionError::Cancelled);
        assert_eq!(report.logs.len(), 201);
    }

    /// Calls `search` with `keyword`.
    fn call(
        host: &ExtensionHost,
        keyword: &str,
    ) -> impl Future<Output = Result<Vec<ProviderTorrent>, ExtensionError>> + use<> {
        let host = host.clone();
        let request = ProviderRequest::keyword(keyword);
        async move { host.search(&ExtensionId::new("t"), request).await }
    }

    /// The first row's name: the VM's call count, which a rebuild resets.
    async fn count(host: &ExtensionHost) -> String {
        let rows = call(host, "count").await.unwrap();
        rows.into_iter().next().and_then(|row| row.name).unwrap()
    }

    /// Runs `work` when the keyword is `work`; every call returns the VM's
    /// call count.
    fn on_work(work: &str) -> String {
        format!(
            r#"
            local calls = 0
            return {{ search = function(request)
                calls += 1
                if request.keyword == "work" then
                    {work}
                end
                return {{ {{ name = tostring(calls) }} }}
            end }}
            "#
        )
    }

    #[tokio::test]
    async fn a_hung_host_future_times_out_and_is_dropped() {
        let host = host(&on_work("hang()"));
        assert_eq!(count(&host).await, "1");
        let started = Instant::now();
        assert_eq!(call(&host, "work").await, Err(ExtensionError::WallTimeout));
        assert!(
            started.elapsed() >= TEST_LIMITS.wall,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            HANG_DROPS.load(Ordering::SeqCst),
            1,
            "the host future was dropped"
        );
        assert_eq!(count(&host).await, "1", "the VM was rebuilt");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn allocating_past_the_cap_is_a_memory_kill_even_under_pcall() {
        let grow = "local t = {} while true do table.insert(t, string.rep('x', 1024)) end";
        let cases = [
            grow.to_owned(),
            format!("pcall(function() {grow} end)"),
            format!("xpcall(function() {grow} end, function(e) return e end)"),
        ];
        for work in cases {
            let host = host(&on_work(&work));
            assert_eq!(count(&host).await, "1");
            assert_eq!(
                call(&host, "work").await,
                Err(ExtensionError::MemoryLimit),
                "{work}"
            );
            assert_eq!(count(&host).await, "1", "a clean call on a fresh VM");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_runtime_error_rebuilds_but_an_invalid_result_keeps_the_vm() {
        let lua = r#"
            local calls = 0
            return { search = function(request)
                calls += 1
                if request.keyword == "invalid" then return "not rows" end
                if request.keyword == "error" then error("broken") end
                return { { name = tostring(calls) } }
            end }
        "#;
        let host = host(lua);
        assert_eq!(count(&host).await, "1");
        assert!(matches!(
            call(&host, "invalid").await,
            Err(ExtensionError::InvalidResult(_))
        ));
        assert_eq!(
            count(&host).await,
            "3",
            "an invalid result keeps the VM warm"
        );
        assert!(matches!(
            call(&host, "error").await,
            Err(ExtensionError::Runtime { .. })
        ));
        assert_eq!(count(&host).await, "1", "the error rebuilt the VM");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_caller_mid_loop_kills_and_rebuilds() {
        let host = ExtensionHost::start_with(
            vec![source(&on_work("while true do end"))],
            &client(),
            Limits {
                cpu: Duration::from_secs(30),
                wall: Duration::from_secs(30),
                ..TEST_LIMITS
            },
            install_hang,
        );
        assert_eq!(count(&host).await, "1");
        let started = Instant::now();
        let dropped = tokio::time::timeout(Duration::from_millis(100), call(&host, "work")).await;
        assert!(dropped.is_err(), "the call was still running");
        assert_eq!(count(&host).await, "1", "the cancelled VM was rebuilt");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_kills_the_running_call_and_cancels_the_queue() {
        let host = ExtensionHost::start_with(
            vec![source(&on_work("while true do end"))],
            &client(),
            Limits {
                cpu: Duration::from_secs(30),
                wall: Duration::from_secs(30),
                ..TEST_LIMITS
            },
            install_hang,
        );
        let running = tokio::spawn(call(&host, "work"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let queued = tokio::spawn(call(&host, "count"));
        tokio::time::sleep(Duration::from_millis(50)).await;

        let started = Instant::now();
        host.stop(&ExtensionId::new("t")).await.unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(running.await.unwrap(), Err(ExtensionError::Cancelled));
        assert_eq!(queued.await.unwrap(), Err(ExtensionError::Cancelled));
        assert_eq!(
            call(&host, "count").await,
            Err(ExtensionError::Stopped(ExtensionId::new("t")))
        );
    }
}
