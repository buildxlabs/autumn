//! Scratch provider execution and search result validation (#317).

use std::{collections::BTreeMap, fmt};

use domain::ExtensionId;
use extensions::{
    ExtensionError, ExtensionHost, ExtensionSettings, HttpTrace, LogLine, Manifest, ManifestError,
    ProviderRequest, ProviderTorrent, ResultIssue, ScratchRun, SettingKind, SettingValue,
    SettingsError, SettingsSnapshot,
};
use flume::Sender;
use net::{GuardedClient, LanHostException};
use search::{PROVIDER_DEADLINE, ProviderMeta, Torrent, validate_rows_with_issues};

/// An editable package and the request and settings for one playground run.
#[derive(Debug, Clone)]
pub struct ScratchInput {
    /// The in-memory scratch manifest, with its inline payload.
    pub manifest: Manifest,
    /// What the provider receives as its search request.
    pub request: ProviderRequest,
    /// The test values and temporary outbound permission.
    pub settings: ScratchSettings,
}

/// In-memory overrides for one run. Omitted fields use their manifest defaults.
#[derive(Debug, Default, Clone)]
pub struct ScratchSettings {
    /// Test values keyed by the scratch manifest's declared setting keys.
    pub values: BTreeMap<String, ScratchSetting>,
    /// One user-approved LAN host or host:port for this run.
    pub lan_host: Option<String>,
}

/// Where one scratch test setting gets its value.
#[derive(Clone)]
#[non_exhaustive]
pub enum ScratchSetting {
    /// A user-supplied test value, including a secret typed for this run.
    Value(SettingValue),
    /// Explicitly use the same setting key from an installed extension's keychain.
    InstalledSecret(ExtensionId),
}

impl fmt::Debug for ScratchSetting {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(_) => formatter.write_str("Value(<redacted>)"),
            Self::InstalledSecret(id) => {
                formatter.debug_tuple("InstalledSecret").field(id).finish()
            }
        }
    }
}

/// Errors preparing a scratch run or receiving its report.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ScratchError {
    /// The scratch manifest failed validation.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A setting value or an explicitly chosen installed secret could not be read.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// The session LAN host override could not be parsed.
    #[error("invalid scratch LAN host: {0}")]
    LanHost(net::Error),
    /// The worker ended without reporting an outcome.
    #[error(transparent)]
    Worker(#[from] ExtensionError),
    /// The service implementation has no playground worker (for example a UI fake).
    #[error("scratch runs are unavailable")]
    Unavailable,
}

/// A playground run as it would look to search, with diagnostics and telemetry.
#[derive(Debug)]
#[non_exhaustive]
pub struct ScratchReport {
    /// Search-validated results or the provider's error kind.
    pub outcome: Result<Vec<Torrent>, ExtensionError>,
    /// Decoded provider rows before search mapping. Empty when the runtime
    /// rejects the result array, including when Luau returns more than 200 rows.
    pub raw_rows: Vec<ProviderTorrent>,
    /// Diagnostics from runtime decoding and search validation. A Luau array
    /// over the row cap fails before per-row diagnostics can be collected.
    pub issues: Vec<ResultIssue>,
    /// Wall time in milliseconds, including loading the provider and host waits.
    pub wall_ms: u128,
    /// Active Luau time in milliseconds, including loading. Zero for declarative runs.
    pub cpu_ms: u128,
    /// Highest observed Luau memory use, in bytes. Absent for declarative runs.
    pub peak_memory_bytes: Option<usize>,
    /// HTTP calls charged to the budget, including malformed calls and the rejected ninth.
    pub http_count: usize,
    /// Whether the run exceeded the search lane's 10 s deadline.
    pub would_time_out_in_search: bool,
    /// Capped redacted logs, including debug lines.
    pub logs: Vec<LogLine>,
    /// Redacted Luau traceback, when available.
    pub traceback: Option<String>,
    /// One trace per counted attempt, including rejected requests.
    pub http: Vec<HttpTrace>,
}

impl ScratchReport {
    /// Builds a report (for UI fakes; the struct is `#[non_exhaustive]`).
    #[must_use]
    #[expect(clippy::too_many_arguments, reason = "a flat telemetry record")]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a single would_time_out_in_search flag"
    )]
    pub fn new(
        outcome: Result<Vec<Torrent>, ExtensionError>,
        raw_rows: Vec<ProviderTorrent>,
        issues: Vec<ResultIssue>,
        wall_ms: u128,
        cpu_ms: u128,
        peak_memory_bytes: Option<usize>,
        http_count: usize,
        would_time_out_in_search: bool,
        logs: Vec<LogLine>,
        traceback: Option<String>,
        http: Vec<HttpTrace>,
    ) -> Self {
        Self {
            outcome,
            raw_rows,
            issues,
            wall_ms,
            cpu_ms,
            peak_memory_bytes,
            http_count,
            would_time_out_in_search,
            logs,
            traceback,
            http,
        }
    }

    /// The active VM time limit in milliseconds.
    pub const CPU_LIMIT_MS: u128 = ScratchRun::CPU_LIMIT_MS;
    /// The VM memory limit in bytes.
    pub const MEMORY_LIMIT_BYTES: usize = ScratchRun::MEMORY_LIMIT_BYTES;
    /// The HTTP request limit shared by loading and running the provider.
    pub const HTTP_LIMIT: usize = ScratchRun::HTTP_LIMIT;
}

pub(crate) async fn run(
    input: ScratchInput,
    http: GuardedClient,
    installed: &ExtensionSettings,
    logs: Sender<LogLine>,
    report: tokio::sync::oneshot::Sender<ScratchReport>,
) -> Result<(), ScratchError> {
    let ScratchInput {
        manifest,
        request,
        settings,
    } = input;
    let manifest = Manifest::parse(&manifest.inline_json())?;
    let snapshot = snapshot(settings, &manifest, installed).await?;
    let meta = ProviderMeta::new(
        manifest.id.clone(),
        manifest.name.as_str(),
        manifest.version.to_string(),
        manifest.hosts.iter().map(ToString::to_string).collect(),
    );
    ExtensionHost::run_scratch(
        manifest.into(),
        http,
        snapshot,
        request,
        move |line| {
            let _ = logs.try_send(line);
        },
        move |run| {
            let _ = report.send(map_report(run, &meta));
        },
    )
    .await?;
    Ok(())
}

fn map_report(run: ScratchRun, meta: &ProviderMeta) -> ScratchReport {
    let redactor = run.redactor();
    let mut issues = run.issues;
    let (raw_rows, outcome) = match run.outcome {
        Ok(mut rows) => {
            let mut outcome =
                validate_rows_with_issues(&rows, meta, &mut issues).map_err(|error| match error {
                    search::Error::ProviderInvalidResult { message, .. } => {
                        ExtensionError::InvalidResult(message)
                    }
                    error => ExtensionError::InvalidResult(error.to_string()),
                });
            let redact = |text: &mut String| *text = redactor.redact(std::mem::take(text));
            for row in &mut rows {
                [
                    row.name.as_mut(),
                    row.infohash.as_mut(),
                    row.magnet_url.as_mut(),
                    row.torrent_url.as_mut(),
                ]
                .into_iter()
                .flatten()
                .for_each(redact);
                row.files.iter_mut().flatten().for_each(redact);
            }
            if let Ok(torrents) = &mut outcome {
                for torrent in torrents {
                    redact(&mut torrent.name);
                    redact(&mut torrent.infohash);
                    torrent.magnet_url.iter_mut().for_each(redact);
                    torrent.torrent_url.iter_mut().for_each(redact);
                    torrent.files.iter_mut().for_each(redact);
                }
            }
            (rows, outcome)
        }
        Err(error) => (Vec::new(), Err(error)),
    };
    issues.sort_by_key(|issue| issue.row);
    ScratchReport {
        outcome,
        raw_rows,
        issues,
        wall_ms: run.wall_ms,
        cpu_ms: run.cpu_ms,
        peak_memory_bytes: run.peak_memory_bytes,
        http_count: run.http_count,
        would_time_out_in_search: run.wall_ms > PROVIDER_DEADLINE.as_millis(),
        logs: run.logs,
        traceback: run.traceback,
        http: run.http,
    }
}

async fn snapshot(
    settings: ScratchSettings,
    manifest: &Manifest,
    installed: &ExtensionSettings,
) -> Result<SettingsSnapshot, ScratchError> {
    let lan = settings
        .lan_host
        .as_deref()
        .map(LanHostException::parse)
        .transpose()
        .map_err(ScratchError::LanHost)?;
    let mut resolved = BTreeMap::new();
    for (key, choice) in settings.values {
        let value = match choice {
            ScratchSetting::Value(value) => value,
            ScratchSetting::InstalledSecret(id) => {
                let field = manifest
                    .settings
                    .iter()
                    .find(|field| field.key == key)
                    .ok_or_else(|| SettingsError::UnknownKey(key.clone()))?;
                if !matches!(field.kind, SettingKind::Secret) {
                    return Err(SettingsError::Invalid {
                        key,
                        reason: "only secret fields can read an installed keychain value"
                            .to_owned(),
                    }
                    .into());
                }
                installed.scratch_secret(&id, &key).await?
            }
        };
        resolved.insert(key, value);
    }
    Ok(SettingsSnapshot::for_scratch(
        &manifest.settings,
        resolved,
        lan,
    )?)
}
