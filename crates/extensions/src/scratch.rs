//! Per-run telemetry for a scratch actor. Installed calls have no recorder.

use std::{
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use net::{BlockReason, Method, Request, RequestObservation};
use url::Url;

use crate::{
    ExtensionError, ProviderTorrent, ResultIssue,
    error::{MAX_MESSAGE_BYTES, MAX_TRACEBACK_BYTES, truncate},
    host::{MAX_REQUESTS_PER_CALL, percent_prefix},
    limits::Limits,
};

/// The severity passed to `autumn.log`. `print` uses `Info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogLevel {
    /// Diagnostic output.
    Debug,
    /// Informational output.
    Info,
    /// A warning.
    Warn,
    /// An error logged by the provider.
    Error,
}

/// A redacted, capped log line from a scratch run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LogLine {
    /// The level chosen by the provider.
    pub level: LogLevel,
    /// The formatted message.
    pub message: String,
}

impl LogLine {
    /// Creates a line with its display level and a redacted message.
    #[must_use]
    pub fn new(level: LogLevel, message: impl Into<String>) -> Self {
        Self {
            level,
            message: message.into(),
        }
    }
}

/// HTTP activity from one scratch request, including blocked requests.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpTrace {
    /// Original request method, when the attempt supplied a supported one.
    pub method: Option<Method>,
    /// Original host with secret values redacted.
    pub host: String,
    /// Original path with secret values redacted. Queries are omitted.
    pub path: String,
    /// Response status if headers arrived.
    pub status: Option<u16>,
    /// Request validation, budget, guard or transport error, or an interruption.
    pub error: Option<String>,
    /// Elapsed milliseconds, including rate-limit and body waits.
    pub duration_ms: u128,
    /// Number of response body bytes read.
    pub response_bytes: usize,
    /// Number of redirect hops seen, including a refused hop.
    pub redirect_hops: usize,
    /// The outbound guard rule that refused the request.
    pub block_reason: Option<BlockReason>,
}

impl HttpTrace {
    /// Starts a trace for a request's redacted host and path.
    #[must_use]
    pub fn new(host: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            method: None,
            host: host.into(),
            path: path.into(),
            status: None,
            error: None,
            duration_ms: 0,
            response_bytes: 0,
            redirect_hops: 0,
            block_reason: None,
        }
    }
}

/// The raw outcome and observations from a disposable provider run.
#[non_exhaustive]
pub struct ScratchRun {
    /// The provider's decoded rows or its execution error. Map the rows
    /// before applying [`Self::redactor`] to anything shown to the user.
    pub outcome: Result<Vec<ProviderTorrent>, ExtensionError>,
    /// Wall time in milliseconds, including loading and host waits.
    pub wall_ms: u128,
    /// Active VM time in milliseconds, including loading.
    pub cpu_ms: u128,
    /// Highest observed Luau memory in bytes, or `None` for declarative runs.
    pub peak_memory_bytes: Option<usize>,
    /// HTTP calls counted by the budget, including malformed calls and the rejected ninth.
    pub http_count: usize,
    /// Bounded redacted logs from loading and running the provider.
    pub logs: Vec<LogLine>,
    /// Redacted Luau traceback, when available.
    pub traceback: Option<String>,
    /// Every HTTP attempt counted by this run.
    pub http: Vec<HttpTrace>,
    /// Fields discarded while decoding the runtime's result rows.
    pub issues: Vec<ResultIssue>,
    redactor: ScratchRedactor,
}

impl fmt::Debug for ScratchRun {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScratchRun")
            .field("error", &self.outcome.as_ref().err())
            .field("wall_ms", &self.wall_ms)
            .field("http_count", &self.http_count)
            .finish_non_exhaustive()
    }
}

impl ScratchRun {
    /// Active VM time budget in milliseconds.
    pub const CPU_LIMIT_MS: u128 = Limits::PHASE_4.cpu.as_millis();
    /// VM memory budget in bytes.
    pub const MEMORY_LIMIT_BYTES: usize = Limits::PHASE_4.memory;
    /// Request budget shared by loading and calling the provider.
    pub const HTTP_LIMIT: usize = MAX_REQUESTS_PER_CALL;

    /// Copies the run's redactor for processing mapped and decoded result rows.
    #[must_use]
    pub fn redactor(&self) -> ScratchRedactor {
        self.redactor.clone()
    }
}

/// Replaces test secrets in text shown after a scratch run.
#[derive(Clone)]
pub struct ScratchRedactor(Arc<[String]>);

impl fmt::Debug for ScratchRedactor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScratchRedactor")
            .finish_non_exhaustive()
    }
}

impl ScratchRedactor {
    fn new(secrets: Vec<String>) -> Self {
        let mut variants: Vec<String> = secrets
            .into_iter()
            .filter(|secret| !secret.is_empty())
            .flat_map(|secret| {
                let host = secret.to_ascii_lowercase();
                [secret, host]
            })
            .collect();
        variants.sort_unstable();
        variants.dedup();
        Self(variants.into())
    }

    /// Replaces literal, percent-encoded and query-encoded test secrets.
    #[must_use]
    pub fn redact(&self, text: String) -> String {
        if self.0.is_empty() {
            return text;
        }
        let mut matches = Vec::new();
        for secret in self.0.iter() {
            matches.extend(
                text.match_indices(secret)
                    .map(|(start, found)| (start, start + found.len())),
            );
        }
        if text.contains('%') {
            self.encoded_matches(&text, b'+', &mut matches);
        }
        if text.contains('+') {
            self.encoded_matches(&text, b' ', &mut matches);
        }
        if matches.is_empty() {
            return text;
        }

        matches.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in matches {
            if let Some(last) = merged.last_mut()
                && start < last.1
            {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        let mut redacted = String::new();
        let mut cursor = 0;
        for (start, end) in merged {
            redacted.push_str(text.get(cursor..start).unwrap_or_default());
            redacted.push_str("<redacted>");
            cursor = end;
        }
        redacted.push_str(text.get(cursor..).unwrap_or_default());
        redacted
    }

    fn encoded_matches(&self, text: &str, plus: u8, matches: &mut Vec<(usize, usize)>) {
        let mut remaining = text.as_bytes();
        let mut decoded = Vec::new();
        let mut escapes = Vec::new();
        while let Some((&byte, tail)) = remaining.split_first() {
            if let Some((byte, after)) = percent_prefix(remaining) {
                decoded.push(byte);
                escapes.push(decoded.len());
                remaining = after;
            } else {
                decoded.push(if byte == b'+' { plus } else { byte });
                remaining = tail;
            }
        }
        // Each escape consumes two extra source bytes. Map only the
        // matching spans back so unrelated URL escapes stay intact.
        let source_offset = |offset| offset + 2 * escapes.partition_point(|&end| end <= offset);
        let mut base = 0;
        for chunk in decoded.utf8_chunks() {
            for secret in self.0.iter() {
                for (start, found) in chunk.valid().match_indices(secret) {
                    matches.push((
                        source_offset(base + start),
                        source_offset(base + start + found.len()),
                    ));
                }
            }
            base += chunk.valid().len() + chunk.invalid().len();
        }
    }
}

type LogSink = Box<dyn Fn(LogLine) + Send + Sync>;

tokio::task_local! {
    pub(crate) static RECORDER: Arc<Recorder>;
}

pub(crate) struct Recorder {
    redactor: ScratchRedactor,
    live_log: LogSink,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    cpu: Duration,
    peak_memory: Option<usize>,
    http_count: usize,
    logs: Vec<LogLine>,
    dropped_logs: usize,
    traceback: Option<String>,
    http: Vec<HttpTrace>,
    issues: Vec<ResultIssue>,
}

impl Recorder {
    pub(crate) fn new(secrets: Vec<String>, live_log: LogSink) -> Arc<Self> {
        Arc::new(Self {
            redactor: ScratchRedactor::new(secrets),
            live_log,
            state: Mutex::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn log(&self, level: LogLevel, message: String) {
        let line = LogLine { level, message };
        self.lock().logs.push(line.clone());
        (self.live_log)(line);
    }

    fn error(&self, error: ExtensionError) -> ExtensionError {
        let brief = |message| {
            let mut message = self.redactor.redact(message);
            truncate(&mut message, MAX_MESSAGE_BYTES);
            message
        };
        match error {
            ExtensionError::Runtime { message, traceback } => {
                let mut traceback = self.redactor.redact(traceback);
                truncate(&mut traceback, MAX_TRACEBACK_BYTES);
                ExtensionError::Runtime {
                    message: brief(message),
                    traceback,
                }
            }
            ExtensionError::InvalidProvider(message) => {
                ExtensionError::InvalidProvider(brief(message))
            }
            ExtensionError::InvalidResult(message) => ExtensionError::InvalidResult(brief(message)),
            ExtensionError::NetworkBlocked(message) => {
                ExtensionError::NetworkBlocked(brief(message))
            }
            ExtensionError::Vm(message) => ExtensionError::Vm(brief(message)),
            error => error,
        }
    }

    pub(crate) fn finish(
        &self,
        started: tokio::time::Instant,
        outcome: Result<Vec<ProviderTorrent>, ExtensionError>,
    ) -> ScratchRun {
        let wall_ms = started.elapsed().as_millis();
        let dropped = self.lock().dropped_logs;
        if dropped > 0 {
            self.log(LogLevel::Warn, format!("… {dropped} lines dropped"));
        }
        let state = std::mem::take(&mut *self.lock());
        ScratchRun {
            outcome: outcome.map_err(|error| self.error(error)),
            wall_ms,
            cpu_ms: state.cpu.as_millis(),
            peak_memory_bytes: state.peak_memory,
            http_count: state.http_count,
            logs: state.logs,
            traceback: state.traceback,
            http: state.http,
            issues: state.issues,
            redactor: self.redactor.clone(),
        }
    }
}

pub(crate) fn active() -> bool {
    RECORDER.try_with(|_| ()).is_ok()
}

pub(crate) fn log(level: LogLevel, message: String, max_bytes: usize) {
    let _ = RECORDER.try_with(|recorder| {
        let mut message = recorder.redactor.redact(message);
        truncate(&mut message, max_bytes);
        recorder.log(level, message);
    });
}

pub(crate) fn drop_log() {
    let _ = RECORDER.try_with(|recorder| recorder.lock().dropped_logs += 1);
}

pub(crate) fn request() {
    let _ = RECORDER.try_with(|recorder| recorder.lock().http_count += 1);
}

pub(crate) fn cpu(used: Duration) {
    let _ = RECORDER.try_with(|recorder| recorder.lock().cpu = used);
}

pub(crate) fn memory(used: usize) {
    let _ = RECORDER.try_with(|recorder| {
        let mut state = recorder.lock();
        state.peak_memory = Some(state.peak_memory.unwrap_or_default().max(used));
    });
}

pub(crate) fn traceback(traceback: &str) {
    if !traceback.is_empty() {
        let _ = RECORDER.try_with(|recorder| {
            let mut traceback = recorder.redactor.redact(traceback.to_owned());
            truncate(&mut traceback, MAX_TRACEBACK_BYTES);
            recorder.lock().traceback = Some(traceback);
        });
    }
}

pub(crate) fn cleared(row: usize, field: &str, reason: impl FnOnce() -> String) {
    let _ = RECORDER.try_with(|recorder| {
        recorder
            .lock()
            .issues
            .push(ResultIssue::new(row, Some(field.to_owned()), reason()));
    });
}

pub(crate) fn dropped_rows(first: usize, reason: String) {
    let _ = RECORDER.try_with(|recorder| {
        recorder
            .lock()
            .issues
            .push(ResultIssue::new(first, None, reason));
    });
}

/// Runs the same network operation, recording its transport progress when scoped to scratch.
pub(crate) async fn observe_http<T>(request: Request, send: impl AsyncFnOnce(Request) -> T) -> T {
    let Ok(recorder) = RECORDER.try_with(Arc::clone) else {
        return send(request).await;
    };
    let mut trace = PendingTrace::new(recorder, Some(request.method()), Some(request.url()));
    let outcome = trace.observation.observe(send(request)).await;
    trace.completed = true;
    outcome
}

struct PendingTrace {
    recorder: Arc<Recorder>,
    started: Instant,
    method: Option<Method>,
    host: String,
    path: String,
    observation: RequestObservation,
    completed: bool,
    rejection: Option<String>,
}

pub(crate) fn rejected_http(details: impl FnOnce() -> (Option<Method>, Option<String>, String)) {
    if let Ok(recorder) = RECORDER.try_with(Arc::clone) {
        let (method, url, error) = details();
        let mut trace = PendingTrace::new(recorder, method, url.as_deref());
        trace.rejection = Some(error);
    }
}

impl PendingTrace {
    fn new(recorder: Arc<Recorder>, method: Option<Method>, url: Option<&str>) -> Self {
        let parsed = url.and_then(|url| Url::parse(url).ok());
        Self {
            recorder,
            started: Instant::now(),
            method,
            host: parsed
                .as_ref()
                .and_then(Url::host_str)
                .unwrap_or_default()
                .to_owned(),
            path: parsed.as_ref().map_or("", Url::path).to_owned(),
            observation: RequestObservation::default(),
            completed: false,
            rejection: None,
        }
    }
}

impl Drop for PendingTrace {
    fn drop(&mut self) {
        let metrics = self.observation.metrics();
        let error = self
            .rejection
            .take()
            .or(metrics.error)
            .map(|error| self.recorder.redactor.redact(error))
            .or_else(|| (!self.completed).then(|| "request interrupted".to_owned()));
        let trace = HttpTrace {
            method: self.method,
            host: self
                .recorder
                .redactor
                .redact(std::mem::take(&mut self.host)),
            path: self
                .recorder
                .redactor
                .redact(std::mem::take(&mut self.path)),
            status: metrics.status,
            error,
            duration_ms: self.started.elapsed().as_millis(),
            response_bytes: metrics.response_bytes,
            redirect_hops: metrics.redirect_hops,
            block_reason: metrics.block_reason,
        };
        self.recorder.lock().http.push(trace);
    }
}
