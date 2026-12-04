//! Extensions: sandboxed Luau torrent providers, one VM per extension behind
//! a single-caller actor (ARCHITECTURE §6, ADR 0003, ADR 0014).
//!
//! [`ExtensionHost`] is the plain async API the engine and `search` use. It
//! knows no GPUI and no `search` types: providers return raw
//! [`ProviderTorrent`] rows and `search` validates them (ADR 0011).

mod actor;
mod declarative;
mod error;
mod health;
mod host;
mod limits;
mod manifest;
mod package;
mod provider;
mod repository;
mod runtime;
mod scratch;
mod settings;
mod updates;

pub use actor::{ExtensionHost, ProviderCode, ProviderInfo, ProviderSource};
pub use declarative::MAX_SCANNED_ROWS;
pub use error::ExtensionError;
pub use health::{HealthChange, HealthMonitor, STRIKES, failure_kind};
pub use host::{AUTUMN_D_LUAU, SUPPORTED_API_VERSIONS};
pub use manifest::{
    ExtensionKind, MAX_DESCRIPTOR_BYTES, MAX_PAYLOAD_BYTES, Manifest, ManifestError, Payload,
    SelectOption, SettingField, SettingKind,
};
pub use package::{Package, PackageError, Packages};
pub use provider::{EpisodeQuery, ProviderRequest, ProviderTorrent, ResultIssue};
#[cfg(any(test, feature = "test-util"))]
pub use repository::normalize_https_url;
pub use repository::{
    EntryProblem, EntryState, INDEX_SCHEMA_VERSION, INDEX_TTL, InstallOutcome, InstallSource,
    InstallSummary, MAX_INDEX_BYTES, MAX_MANIFEST_BYTES, MarketplaceEntry, Origin, PreparedInstall,
    Repositories, RepositoryError, RepositorySummary,
};
pub use scratch::{HttpTrace, LogLevel, LogLine, ScratchRedactor, ScratchRun};
pub use settings::{
    ExtensionSettings, KEYCHAIN_SERVICE, KeychainError, MemoryKeychain, Migration, NoSettings,
    OsKeychain, SecretStore, SettingChange, SettingState, SettingValue, SettingsError,
    SettingsSnapshot, SettingsSource, SettingsView, keychain_account, needs_input, plan_migration,
    validate,
};
pub use updates::{
    CHECK_INTERVAL, FIRST_CHECK_DELAY, HostDiff, PayloadDiff, ReviewedCandidate, SettingsDiff,
    UpdateCheck, UpdateError, UpdateReview, UpdateState, Updates, host_diff, is_newer,
    payload_diff, settings_diff,
};
