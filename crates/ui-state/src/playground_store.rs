//! The Playground tab store (#318, #273).
//!
//! Edits an isolated scratch copy of a package, runs it on a disposable
//! scratch VM through [`EngineServices::run_scratch_with_report`] under the
//! real limits and outbound guard, and shows telemetry. Secrets are
//! in-memory only and never persisted. `render()` never calls the engine;
//! the bridge spawns runs, and `cancel` drops the task. One non-secret
//! draft survives tab/route changes.
//!
//! UI screens never name `engine` or `extensions` types; this store owns
//! its [`PlaygroundReport`] view and maps engine output.

use std::{collections::BTreeMap, sync::Arc};

use domain::ExtensionId;
use engine::EngineServices;
use gpui_kit::{Context, Task};

use crate::entry_store::call;

/// A minimal `torrent-provider` scratch template (#318).
pub const SCRATCH_TEMPLATE: &str = r#"{
  "id": "scratch",
  "name": "Scratch",
  "version": "0.1.0",
  "api_version": 1,
  "type": "torrent-provider",
  "runtime": "luau",
  "author": "you",
  "permissions": { "hosts": [] },
  "settings": [],
  "payload": "return { search = function(request)\n  return {}\nend }"
}"#;

/// The scratch test-setting value (in-memory only; secrets never persisted).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ScratchSettingView {
    /// A typed test value for this run only.
    Value(ScratchValueView),
    /// Explicitly use this key from an installed extension's keychain.
    InstalledSecret(ExtensionId),
}

/// A scratch test value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ScratchValueView {
    /// Boolean.
    Bool(bool),
    /// Number.
    Number(f64),
    /// String.
    Text(String),
}

/// Output panes from a finished scratch run (#273 §4).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PlaygroundReport {
    /// `Ok`, or the failure kind/message.
    pub outcome: String,
    /// Wall time in ms.
    pub wall_ms: u128,
    /// Active CPU time in ms (against the 1 s limit).
    pub cpu_ms: u128,
    /// Peak VM memory in bytes (against 32 MiB).
    pub peak_memory_bytes: Option<usize>,
    /// HTTP calls `n / 8`.
    pub http_count: usize,
    /// Run exceeded 10 s search deadline.
    pub would_time_out_in_search: bool,
    /// Mapped results (debug string per row).
    pub results: Vec<String>,
    /// Dropped-row / validation diagnostics.
    pub issues: Vec<String>,
    /// Redacted logs, all levels.
    pub logs: Vec<String>,
    /// Redacted traceback.
    pub traceback: Option<String>,
    /// HTTP trace lines.
    pub http: Vec<String>,
}

/// The Playground tab's scratch state.
pub struct PlaygroundStore {
    services: Option<Arc<dyn EngineServices>>,
    /// Non-secret scratch draft (manifest JSON), kept across navigation.
    draft: String,
    /// In-memory scratch test secrets (never persisted).
    secrets: BTreeMap<String, String>,
    /// The last run's output.
    report: Option<PlaygroundReport>,
    /// The last error (invalid manifest, keychain, LAN, etc.).
    error: Option<String>,
    /// The running task; `cancel` drops it.
    running: Option<Task<()>>,
    /// Whether a run is in flight.
    running_flag: bool,
    /// The id whose installed package was copied in, if any.
    source_extension: Option<ExtensionId>,
}

impl std::fmt::Debug for PlaygroundStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlaygroundStore")
            .field("draft_len", &self.draft.len())
            .field("running", &self.running_flag)
            .field("has_report", &self.report.is_some())
            .finish_non_exhaustive()
    }
}

impl PlaygroundStore {
    /// A store calling engine services through the bridge.
    #[must_use]
    pub fn new(services: Arc<dyn EngineServices>) -> Self {
        Self {
            services: Some(services),
            ..Self::inert()
        }
    }

    /// No engine; starts from the minimal template.
    #[must_use]
    pub fn inert() -> Self {
        Self {
            services: None,
            draft: SCRATCH_TEMPLATE.to_owned(),
            secrets: BTreeMap::new(),
            report: None,
            error: None,
            running: None,
            running_flag: false,
            source_extension: None,
        }
    }

    /// The scratch draft (manifest JSON with inline payload).
    #[must_use]
    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// Replaces the scratch draft; never persisted secrets.
    pub fn set_draft(&mut self, draft: String, cx: &mut Context<'_, Self>) {
        self.draft = draft;
        cx.notify();
    }

    /// Sets an in-memory scratch test secret for `key` (never persisted).
    pub fn set_secret(&mut self, key: String, value: String, cx: &mut Context<'_, Self>) {
        if value.is_empty() {
            self.secrets.remove(&key);
        } else {
            self.secrets.insert(key, value);
        }
        cx.notify();
    }

    /// Whether `key` has an in-memory scratch secret.
    #[must_use]
    pub fn has_secret(&self, key: &str) -> bool {
        self.secrets.contains_key(key)
    }

    /// The last run's output panes.
    #[must_use]
    pub fn report(&self) -> Option<&PlaygroundReport> {
        self.report.as_ref()
    }

    /// The last error.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether a run is in flight (Run shows Cancel).
    #[must_use]
    pub fn running(&self) -> bool {
        self.running_flag
    }

    /// The installed extension this scratch copy came from.
    #[must_use]
    pub fn source_extension(&self) -> Option<&ExtensionId> {
        self.source_extension.as_ref()
    }

    /// The bundled `autumn.d.luau` reference, when services are present.
    #[must_use]
    pub fn autumn_d_luau(&self) -> Option<&'static str> {
        self.services
            .as_ref()
            .map(|services| services.autumn_d_luau())
    }

    /// Loads a copy of an installed package into the scratch buffer (#273).
    /// Never mutates the installed extension.
    pub fn load_installed(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        let target = id.clone();
        let task = cx.spawn(async move |store, cx| {
            let json = call(cx, services.extension_package_json(target.clone())).await;
            let _ = store.update(cx, |store, cx| {
                match json {
                    Ok(Some(json)) => {
                        store.draft = json;
                        store.error = None;
                    }
                    Ok(None) => store.error = Some("extension not installed".to_owned()),
                    Err(message) => store.error = Some(message),
                }
                store.source_extension = Some(target);
                cx.notify();
            });
        });
        self.running = Some(task);
    }

    /// Cancels the in-flight run: drops the task, cancelling host futures.
    pub fn cancel(&mut self, cx: &mut Context<'_, Self>) {
        self.running = None;
        self.running_flag = false;
        cx.notify();
    }

    /// Validates the scratch manifest JSON.
    ///
    /// # Errors
    ///
    /// Returns a message when the scratch package is invalid.
    pub fn validate(&self) -> Result<(), String> {
        let Some(services) = self.services.as_ref() else {
            return Ok(());
        };
        match services.validate_scratch(&self.draft) {
            Ok(_) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Runs a scratch provider search on a disposable VM under real limits.
    /// `keyword` fills `ProviderRequest::keyword`. Cancel drops the task.
    pub fn run(&mut self, keyword: String, lan_host: Option<String>, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        // Invalid manifest: report, don't run.
        if let Err(message) = self.validate() {
            self.error = Some(message);
            self.report = None;
            cx.notify();
            return;
        }
        let manifest_json = self.draft.clone();
        let mut scratch_values = BTreeMap::new();
        // In-memory secrets are passed for this run only.
        for (k, v) in &self.secrets {
            scratch_values.insert(
                k.clone(),
                engine::ScratchSetting::Value(extensions::SettingValue::Text(v.clone())),
            );
        }
        let task = cx.spawn(async move |store, cx| {
            let _ = store.update(cx, |store, cx| {
                store.running_flag = true;
                store.error = None;
                cx.notify();
            });
            let manifest = match extensions::Manifest::parse(&manifest_json) {
                Ok(manifest) => manifest,
                Err(error) => {
                    let _ = store.update(cx, |store, cx| {
                        store.running_flag = false;
                        store.error = Some(error.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            let input = engine::ScratchInput {
                manifest,
                request: extensions::ProviderRequest::keyword(keyword),
                settings: engine::ScratchSettings {
                    values: scratch_values,
                    lan_host,
                },
            };
            let (logs_tx, _logs_rx) = flume::unbounded();
            let (report_tx, report_rx) = tokio::sync::oneshot::channel();
            let run = services.run_scratch_with_report(input, logs_tx, report_tx);
            let _ = run.await;
            let report = report_rx.await.ok();
            let _ = store.update(cx, |store, cx| {
                store.running_flag = false;
                store.report = report.as_ref().map(map_report);
                cx.notify();
            });
        });
        self.running = Some(task);
    }
}

fn map_report(report: &engine::ScratchReport) -> PlaygroundReport {
    let outcome = match &report.outcome {
        Ok(rows) => format!("Ok ({} results)", rows.len()),
        Err(error) => format!("Error: {error}"),
    };
    PlaygroundReport {
        outcome,
        wall_ms: report.wall_ms,
        cpu_ms: report.cpu_ms,
        peak_memory_bytes: report.peak_memory_bytes,
        http_count: report.http_count,
        would_time_out_in_search: report.would_time_out_in_search,
        results: report
            .outcome
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|t| format!("{} {}", t.infohash, t.name))
            .collect(),
        issues: report
            .issues
            .iter()
            .map(|i| format!("row {}: {}", i.row, i.reason))
            .collect(),
        logs: report
            .logs
            .iter()
            .map(|l| format!("{}: {}", log_level(l.level), l.message))
            .collect(),
        traceback: report.traceback.clone(),
        http: report
            .http
            .iter()
            .map(|h| {
                format!(
                    "{} {} -> {}",
                    h.method.map_or_else(String::new, |m| format!("{m:?}")),
                    h.host,
                    h.status
                        .map(|s| s.to_string())
                        .or_else(|| h.error.clone())
                        .unwrap_or_else(|| "error".to_owned())
                )
            })
            .collect(),
    }
}

fn log_level(_level: extensions::LogLevel) -> &'static str {
    "info"
}
