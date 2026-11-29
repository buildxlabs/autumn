//! Per-run telemetry for a scratch actor. Installed calls have no recorder.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use net::{BlockReason, Method, Request, RequestObservation};
use url::Url;

use crate::{
    ExtensionError, ProviderTorrent, ResultIssue,
    error::{MAX_MESSAGE_BYTES, MAX_TRACEBACK_BYTES, truncate},
    host::{MAX_REQUESTS_PER_CALL, percent_decode, percent_encode},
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

/// HTTP activity from one scratch request, including blocked requests.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpTrace {
    /// Original request method.
    pub method: Method,
    /// Original host with secret values redacted.
    pub host: String,
    /// Original path with secret values redacted. Queries are omitted.
    pub path: String,
    /// Response status if headers arrived.
    pub status: Option<u16>,
    /// Transport, guard or body error, or an interruption before completion.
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

/// The raw outcome and observations from a disposable provider run.
#[derive(Debug)]
#[non_exhaustive]
pub struct ScratchRun {
    /// The provider's decoded rows or its execution error.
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
    /// Guarded HTTP requests observed during the run.
    pub http: Vec<HttpTrace>,
    /// Fields discarded while decoding the runtime's result rows.
    pub issues: Vec<ResultIssue>,
}

impl ScratchRun {
    /// Active VM time budget in milliseconds.
    pub const CPU_LIMIT_MS: u128 = Limits::PHASE_4.cpu.as_millis();
    /// VM memory budget in bytes.
    pub const MEMORY_LIMIT_BYTES: usize = Limits::PHASE_4.memory;
    /// Request budget shared by loading and calling the provider.
    pub const HTTP_LIMIT: usize = MAX_REQUESTS_PER_CALL;
}

type LogSink = Box<dyn Fn(LogLine) + Send + Sync>;

tokio::task_local! {
    pub(crate) static RECORDER: Arc<Recorder>;
}

pub(crate) struct Recorder {
    secrets: Vec<String>,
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
        let mut variants: Vec<String> = secrets
            .into_iter()
            .filter(|secret| !secret.is_empty())
            .flat_map(|secret| {
                let encoded: String =
                    url::form_urlencoded::byte_serialize(secret.as_bytes()).collect();
                let path_encoded = percent_encode(secret.as_bytes());
                let host = secret.to_ascii_lowercase();
                [secret, encoded, path_encoded, host]
            })
            .collect();
        variants.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        variants.dedup();
        Arc::new(Self {
            secrets: variants,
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

    fn redact(&self, mut text: String) -> String {
        for secret in &self.secrets {
            text = text.replace(secret, "<redacted>");
        }
        text
    }

    fn redact_path(&self, path: String) -> String {
        if !self.secrets.is_empty() && path.contains('%') {
            // Partial encodings can disguise a secret without changing the
            // path seen by the server, for example `%6Bey` for `key`.
            let decoded = percent_decode(path.as_bytes());
            let decoded = String::from_utf8_lossy(&decoded);
            if self.secrets.iter().any(|secret| decoded.contains(secret)) {
                return self.redact(decoded.into_owned());
            }
        }
        self.redact(path)
    }

    fn error(&self, error: ExtensionError) -> ExtensionError {
        let brief = |message| {
            let mut message = self.redact(message);
            truncate(&mut message, MAX_MESSAGE_BYTES);
            message
        };
        match error {
            ExtensionError::Runtime { message, traceback } => {
                let mut traceback = self.redact(traceback);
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
        started: Instant,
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
        }
    }
}

pub(crate) fn active() -> bool {
    RECORDER.try_with(|_| ()).is_ok()
}

pub(crate) fn log(level: LogLevel, message: &str) -> bool {
    RECORDER
        .try_with(|recorder| recorder.log(level, message.to_owned()))
        .is_ok()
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
            let mut traceback = recorder.redact(traceback.to_owned());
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

/// Runs the same network operation, recording its transport progress when scoped to scratch.
pub(crate) async fn observe_http<T>(request: Request, send: impl AsyncFnOnce(Request) -> T) -> T {
    let Ok(recorder) = RECORDER.try_with(Arc::clone) else {
        return send(request).await;
    };
    let parsed = Url::parse(request.url()).ok();
    let mut trace = PendingTrace {
        recorder,
        started: Instant::now(),
        method: request.method(),
        host: parsed
            .as_ref()
            .and_then(Url::host_str)
            .unwrap_or_default()
            .to_owned(),
        path: parsed.as_ref().map_or("", Url::path).to_owned(),
        observation: RequestObservation::default(),
        completed: false,
    };
    let outcome = trace.observation.observe(send(request)).await;
    trace.completed = true;
    outcome
}

struct PendingTrace {
    recorder: Arc<Recorder>,
    started: Instant,
    method: Method,
    host: String,
    path: String,
    observation: RequestObservation,
    completed: bool,
}

impl Drop for PendingTrace {
    fn drop(&mut self) {
        let metrics = self.observation.metrics();
        let error = metrics
            .error
            .map(|error| self.recorder.redact(error))
            .or_else(|| (!self.completed).then(|| "request interrupted".to_owned()));
        let trace = HttpTrace {
            method: self.method,
            host: self.recorder.redact(std::mem::take(&mut self.host)),
            path: self.recorder.redact_path(std::mem::take(&mut self.path)),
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
