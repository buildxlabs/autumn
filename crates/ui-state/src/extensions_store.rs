//! The Extensions screen's mirror of the installed extensions (#312).
//!
//! The store loads the installed list and the pending update offers through
//! the bridge, and keeps them current from the engine's health and update
//! [`AppEvent`]s, so the rail badge and the screen read one copy. `render()`
//! never calls the engine (ARCHITECTURE §4).

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::SystemTime,
};

use domain::{AppEvent, ExtensionHealth, ExtensionId, FailureKind};
use engine::{BoxFuture, EngineError, EngineServices};
use extensions::{
    EntryProblem, EntryState, HostDiff, InstallOutcome, InstallSource, InstallSummary,
    MarketplaceEntry, RepositorySummary, SettingField, SettingKind, SettingsDiff, UpdateCheck,
    UpdateReview, UpdateState,
};
use futures::channel::oneshot;
use gpui_kit::{App, Context, EventEmitter, Task};

use crate::{BadgeTone, entry_store::call};

/// Installed extension information used by the sidebar and Extensions screen.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExtensionSummary {
    /// The manifest slug, unique among installed extensions.
    pub id: ExtensionId,
    /// The manifest's display name.
    pub name: String,
    /// The manifest's semantic version, as written.
    pub version: String,
    /// The manifest's `runtime`: `luau` or `declarative`.
    pub runtime: String,
    /// The user's toggle. A disabled extension keeps its row and settings but
    /// gets no search calls.
    pub enabled: bool,
    /// Healthy, failing with its last error, or auto-disabled. Survives a
    /// restart.
    pub health: ExtensionHealth,
    /// The traceback of the last script error, kept in memory until the next
    /// success, Clear error or restart.
    pub traceback: Option<String>,
    /// A `required` setting has no value, so the extension gets no search
    /// calls until the user fills it in (#307).
    pub needs_configuration: bool,
    /// The URL of the repository it was installed from, when the user has
    /// since removed that repository (#310). It still runs, and skips update
    /// checks until the URL is added again.
    pub removed_origin: Option<String>,
    /// Where it was installed from: a repository index URL or manifest URL.
    pub origin_url: String,
    /// Labels of `required` settings with no value (never values); the
    /// `Needs configuration · …` message. Empty when fully configured.
    pub missing_settings: Vec<String>,
    /// The manifest's `author`, for the detail sheet header.
    pub author: String,
    /// The manifest's `license`, when it names one.
    pub license: Option<String>,
    /// The manifest `type` spelling; Phase 4 is always `torrent-provider`.
    pub extension_type: String,
    /// Hosts the extension may contact, from `permissions.hosts`.
    pub declared_hosts: Vec<String>,
    /// Previous version kept in the one-step rollback slot, if any.
    pub rollback_version: Option<String>,
}

impl ExtensionSummary {
    /// An enabled, healthy, fully configured extension with no traceback and
    /// an unspecified origin.
    #[must_use]
    pub fn new(
        id: ExtensionId,
        name: impl Into<String>,
        version: impl Into<String>,
        runtime: impl Into<String>,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            version: version.into(),
            runtime: runtime.into(),
            enabled: true,
            health: ExtensionHealth::Healthy,
            traceback: None,
            needs_configuration: false,
            removed_origin: None,
            origin_url: String::new(),
            missing_settings: Vec::new(),
            author: String::new(),
            license: None,
            extension_type: "torrent-provider".to_owned(),
            declared_hosts: Vec::new(),
            rollback_version: None,
        }
    }

    fn from_engine(row: engine::ExtensionSummary) -> Self {
        Self {
            id: row.id,
            name: row.name,
            version: row.version,
            runtime: row.runtime,
            enabled: row.enabled,
            health: row.health,
            traceback: row.traceback,
            needs_configuration: row.needs_configuration,
            removed_origin: row.removed_origin,
            origin_url: row.origin_url,
            missing_settings: row.missing_settings,
            author: row.author,
            license: row.license,
            extension_type: row.extension_type,
            declared_hosts: row.declared_hosts,
            rollback_version: row.rollback_version,
        }
    }
}

type HealthUpdates = HashMap<ExtensionId, (ExtensionHealth, Option<String>)>;

enum SettingsWrite {
    Setting(String, extensions::SettingChange),
    AddHost(String),
    RemoveHost(String),
}

impl SettingsWrite {
    fn run(
        self,
        services: &dyn EngineServices,
        id: ExtensionId,
    ) -> BoxFuture<'static, Result<(), EngineError>> {
        match self {
            Self::Setting(key, change) => services.save_extension_settings(id, vec![(key, change)]),
            Self::AddHost(host) => services.add_extension_lan_host(id, host),
            Self::RemoveHost(host) => services.remove_extension_lan_host(id, host),
        }
    }
}

struct SettingsWrites {
    pending: VecDeque<SettingsWrite>,
    _task: Task<()>,
}

/// The installed extensions, their health, repositories, Marketplace
/// listings and pending update offers.
pub struct ExtensionsStore {
    services: Option<Arc<dyn EngineServices>>,
    installed: Vec<ExtensionSummary>,
    /// The offered version per extension with a compatible, unskipped
    /// update or replace waiting for review.
    offers: HashMap<ExtensionId, String>,
    /// Extensions whose latest remote version needs a newer Autumn (#316).
    incompatible_offers: HashMap<ExtensionId, String>,
    /// When the user last completed an update check, if known.
    last_update_check: Option<SystemTime>,
    /// Whether an explicit update check is currently running.
    checking_updates: bool,
    /// Active explicit update-check task.
    update_check_task: Option<Task<()>>,
    /// The added repositories' URLs, names, status and entry counts.
    repositories: Vec<RepositoryInfo>,
    /// Listings from shown repositories.
    marketplace: Vec<MarketplaceItem>,
    marketplace_loading: bool,
    marketplace_error: Option<String>,
    marketplace_refresh_error: Option<String>,
    marketplace_requested: bool,
    marketplace_refresh: Option<Task<()>>,
    load: Option<Task<()>>,
    snapshot_waiters: Vec<oneshot::Sender<Result<(), String>>>,
    commands: HashMap<ExtensionId, Task<()>>,
    confirmed: HashMap<ExtensionId, Task<()>>,
    repo_commands: HashMap<String, Task<()>>,
    error: Option<String>,
    /// Health events received since the current refresh started.
    health_during_load: Option<HealthUpdates>,
    /// The settings form per extension, once loaded (#307).
    settings: HashMap<ExtensionId, ExtensionSettingsView>,
    /// In-flight settings loads per extension.
    settings_tasks: HashMap<ExtensionId, Task<()>>,
    /// In-flight settings mutations per extension.
    settings_commands: HashMap<ExtensionId, SettingsWrites>,
    /// The last settings-save refusal, e.g. a keychain error (#265).
    settings_errors: HashMap<ExtensionId, String>,
}

/// Whether a repository participates in Marketplace browsing and update checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RepositoryVisibility {
    /// Include the repository.
    Shown,
    /// Keep it added while excluding its listings.
    Hidden,
}

/// An added repository index, as shown on extension rows and the
/// Repositories tab.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepositoryInfo {
    /// The normalized index URL extensions were installed from.
    pub url: String,
    /// The index's `name`, once a fetch succeeded.
    pub name: Option<String>,
    /// Whether its entries are hidden from the Marketplace and update checks.
    pub hidden: bool,
    /// When the cached index was last successfully refreshed, if known.
    pub refreshed_at: Option<SystemTime>,
    /// Why the last refresh failed; cached entries are then stale.
    pub error: Option<String>,
    /// How many entries the cached index lists.
    pub entries: usize,
}

impl RepositoryInfo {
    /// A visible, unrefreshed repository summary with no cached entries.
    #[must_use]
    pub fn new(url: impl Into<String>, name: Option<String>) -> Self {
        Self {
            url: url.into(),
            name,
            hidden: false,
            refreshed_at: None,
            error: None,
            entries: 0,
        }
    }

    /// Marks the repository as hidden from the Marketplace.
    #[must_use]
    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// Sets the last refresh timestamp.
    #[must_use]
    pub fn with_refreshed_at(mut self, at: Option<SystemTime>) -> Self {
        self.refreshed_at = at;
        self
    }

    /// Sets the last refresh error.
    #[must_use]
    pub fn with_error(mut self, error: Option<String>) -> Self {
        self.error = error;
        self
    }

    /// Sets the cached entry count.
    #[must_use]
    pub fn with_entries(mut self, entries: usize) -> Self {
        self.entries = entries;
        self
    }

    fn from_engine(row: RepositorySummary) -> Self {
        Self {
            url: row.url,
            name: row.name,
            hidden: row.hidden,
            refreshed_at: row.refreshed_at,
            error: row.error,
            entries: row.entries,
        }
    }
}

/// One Marketplace entry's state against what is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MarketplaceItemState {
    /// Not installed; it can be installed.
    Installable,
    /// Installed from this repository at `version`.
    Installed {
        /// The installed version.
        version: String,
    },
    /// Installed from this repository, which lists a newer version.
    UpdateAvailable {
        /// The installed version.
        installed: String,
    },
    /// An extension with this id is installed from another origin.
    OtherOrigin {
        /// Where the installed extension came from.
        origin: String,
    },
    /// This version of Autumn cannot run the extension.
    Incompatible {
        /// Why it cannot run.
        reason: String,
    },
    /// The entry's manifest is invalid and stays hidden.
    Invalid {
        /// Why it is invalid.
        reason: String,
    },
}

/// One extension listed in the Marketplace tab.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MarketplaceItem {
    /// The repository's normalized URL.
    pub repository: String,
    /// The repository's display name, if known.
    pub repository_name: Option<String>,
    /// The entry's `id`, when readable.
    pub id: Option<String>,
    /// The entry's `name`, when readable.
    pub name: Option<String>,
    /// The entry's `version`, when readable.
    pub version: Option<String>,
    /// The entry's `author`, when readable.
    pub author: Option<String>,
    /// The entry's `description`.
    pub description: Option<String>,
    /// The entry's `runtime`, when readable.
    pub runtime: Option<String>,
    /// Whether it can be installed, updated, replaced or is unavailable.
    pub state: MarketplaceItemState,
    /// Why the repository's last refresh failed, when cached listings are stale.
    pub stale: Option<String>,
}

impl MarketplaceItem {
    /// A Marketplace entry with optional metadata defaulted to `None`.
    #[must_use]
    pub fn new(
        repository: impl Into<String>,
        id: Option<String>,
        name: Option<String>,
        state: MarketplaceItemState,
    ) -> Self {
        Self {
            repository: repository.into(),
            repository_name: None,
            id,
            name,
            version: None,
            author: None,
            description: None,
            runtime: None,
            state,
            stale: None,
        }
    }

    /// Sets the repository display name.
    #[must_use]
    pub fn with_repository_name(mut self, name: Option<String>) -> Self {
        self.repository_name = name;
        self
    }

    /// Sets the version string.
    #[must_use]
    pub fn with_version(mut self, version: Option<String>) -> Self {
        self.version = version;
        self
    }

    /// Sets the author name.
    #[must_use]
    pub fn with_author(mut self, author: Option<String>) -> Self {
        self.author = author;
        self
    }

    /// Sets the description.
    #[must_use]
    pub fn with_description(mut self, description: Option<String>) -> Self {
        self.description = description;
        self
    }

    /// Sets the runtime label (`luau` or `declarative`).
    #[must_use]
    pub fn with_runtime(mut self, runtime: Option<String>) -> Self {
        self.runtime = runtime;
        self
    }

    /// Sets the stale error reason.
    #[must_use]
    pub fn with_stale(mut self, stale: Option<String>) -> Self {
        self.stale = stale;
        self
    }

    fn from_engine(entry: MarketplaceEntry) -> Self {
        let state = match entry.state {
            EntryState::Installable => MarketplaceItemState::Installable,
            EntryState::Installed { version } => MarketplaceItemState::Installed { version },
            EntryState::UpdateAvailable { installed } => {
                MarketplaceItemState::UpdateAvailable { installed }
            }
            EntryState::OtherOrigin { origin } => MarketplaceItemState::OtherOrigin { origin },
            EntryState::Unavailable(EntryProblem::Incompatible(reason)) => {
                MarketplaceItemState::Incompatible { reason }
            }
            EntryState::Unavailable(EntryProblem::Invalid(reason)) => {
                MarketplaceItemState::Invalid { reason }
            }
            _ => MarketplaceItemState::Invalid {
                reason: "unsupported entry state".to_owned(),
            },
        };
        Self {
            repository: entry.repository,
            repository_name: entry.repository_name,
            id: entry.id,
            name: entry.name,
            version: entry.version,
            author: entry.author,
            description: entry.description,
            runtime: entry.runtime,
            state,
            stale: entry.stale,
        }
    }
}

/// Where an install request comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstallOrigin {
    /// An entry of an added repository.
    RepositoryEntry {
        /// The repository's URL.
        repository: String,
        /// The entry's `id`.
        id: String,
    },
    /// A direct HTTPS manifest URL.
    ManifestUrl(String),
}

impl InstallOrigin {
    /// Targets a repository entry by repository URL and extension id.
    #[must_use]
    pub fn repository_entry(repository: impl Into<String>, id: impl Into<String>) -> Self {
        Self::RepositoryEntry {
            repository: repository.into(),
            id: id.into(),
        }
    }

    /// Targets a direct HTTPS manifest URL.
    #[must_use]
    pub fn manifest_url(url: impl Into<String>) -> Self {
        Self::ManifestUrl(url.into())
    }

    fn into_engine(self) -> InstallSource {
        match self {
            Self::RepositoryEntry { repository, id } => InstallSource::Entry { repository, id },
            Self::ManifestUrl(url) => InstallSource::ManifestUrl(url),
        }
    }
}

/// A setting field listed in the install summary dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstallSettingField {
    /// The setting key.
    pub key: String,
    /// The display label shown in the summary.
    pub label: String,
    /// Whether the extension requires this setting to run.
    pub required: bool,
    /// Whether the setting is a secret stored in the OS keychain.
    pub secret: bool,
}

impl InstallSettingField {
    /// Creates an optional, non-secret install-summary setting entry.
    #[must_use]
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            required: false,
            secret: false,
        }
    }

    /// Marks the setting as required.
    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Marks the setting as a keychain-backed secret.
    #[must_use]
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    fn from_engine(field: &SettingField) -> Self {
        Self {
            key: field.key.clone(),
            label: field.label.clone(),
            required: field.required,
            secret: matches!(field.kind, SettingKind::Secret),
        }
    }
}

/// What the install confirmation dialog displays.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstallPreview {
    /// The manifest slug.
    pub id: ExtensionId,
    /// The display name.
    pub name: String,
    /// The semantic version.
    pub version: String,
    /// The author.
    pub author: String,
    /// The repository index URL or manifest URL.
    pub origin_url: String,
    /// The repository's display name, when installed from a known repository.
    pub repository_name: Option<String>,
    /// What the extension provides, such as `torrent-provider`.
    pub kind: String,
    /// `luau` or `declarative`.
    pub runtime: String,
    /// Declared hosts the extension may contact.
    pub hosts: Vec<String>,
    /// Declared settings fields.
    pub settings: Vec<InstallSettingField>,
    /// Whether installing leaves at least one required setting unset.
    pub needs_configuration: bool,
}

impl InstallPreview {
    /// Builds an install preview for tests and UI previews.
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "view model constructor mirrors all summary fields"
    )]
    pub fn new(
        id: ExtensionId,
        name: impl Into<String>,
        version: impl Into<String>,
        author: impl Into<String>,
        origin_url: impl Into<String>,
        repository_name: Option<String>,
        kind: impl Into<String>,
        runtime: impl Into<String>,
        hosts: Vec<String>,
        settings: Vec<InstallSettingField>,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            version: version.into(),
            author: author.into(),
            origin_url: origin_url.into(),
            repository_name,
            kind: kind.into(),
            runtime: runtime.into(),
            hosts,
            settings,
            needs_configuration: false,
        }
    }

    /// Marks that installing this extension requires configuration before it runs.
    #[must_use]
    pub fn with_needs_configuration(mut self) -> Self {
        self.needs_configuration = true;
        self
    }

    fn from_engine(summary: &InstallSummary, repository_name: Option<String>) -> Self {
        let needs_configuration = summary.settings.iter().any(requires_input);
        Self {
            id: summary.id.clone(),
            name: summary.name.clone(),
            version: summary.version.clone(),
            author: summary.author.clone(),
            origin_url: summary.origin_url.clone(),
            repository_name,
            kind: summary.kind.clone(),
            runtime: summary.runtime.clone(),
            hosts: summary.hosts.clone(),
            settings: summary
                .settings
                .iter()
                .map(InstallSettingField::from_engine)
                .collect(),
            needs_configuration,
        }
    }
}

fn requires_input(field: &SettingField) -> bool {
    if !field.required {
        return false;
    }
    match &field.kind {
        SettingKind::Text { default } | SettingKind::Select { default, .. } => default.is_none(),
        SettingKind::Number { default, .. } => default.is_none(),
        SettingKind::Toggle { default } => default.is_none(),
        _ => true,
    }
}

/// A validated, loaded package ready to install once confirmed.
#[derive(Debug, Clone)]
pub struct PreparedPackage {
    /// What the install summary dialog displays.
    pub preview: InstallPreview,
    inner: extensions::PreparedInstall,
}

/// What preparing an install produced.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum InstallPreparation {
    /// Ready to install once the user confirms.
    Ready(PreparedPackage),
    /// An extension with this id is already installed from another origin.
    NeedsReplace {
        /// The package that would replace the existing extension.
        package: PreparedPackage,
        /// The currently installed extension's origin URL.
        installed_origin: String,
    },
}

/// The opaque handle a review sheet passes back to apply or skip a candidate.
/// It carries the version, origin and digest the user actually reviewed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedUpdateCandidate {
    /// The reviewed extension's id.
    pub id: ExtensionId,
    /// The reviewed version.
    pub version: String,
    /// The reviewed origin URL.
    pub origin: String,
    /// The reviewed manifest digest, when it had one.
    pub digest: Option<String>,
}

impl ReviewedUpdateCandidate {
    fn from_engine(candidate: extensions::ReviewedCandidate) -> Self {
        Self {
            id: candidate.id,
            version: candidate.version,
            origin: candidate.origin,
            digest: candidate.digest,
        }
    }

    fn into_engine(self) -> extensions::ReviewedCandidate {
        extensions::ReviewedCandidate {
            id: self.id,
            version: self.version,
            origin: self.origin,
            digest: self.digest,
        }
    }
}

/// A bounded payload diff prepared with the review, off the UI thread.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PayloadDiffView {
    /// A unified patch, empty when the payload exceeded the diff budget.
    pub patch: String,
    /// Lines added by the candidate.
    pub additions: usize,
    /// Lines removed by the installed version.
    pub deletions: usize,
    /// Whether the patch was skipped and a changed-line count is shown.
    pub too_large: bool,
}

/// Host permission differences between an installed extension and an update.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct HostChanges {
    /// New host patterns added by the update.
    pub added: Vec<String>,
    /// Host patterns widened to a wildcard, as `(old, new)`.
    pub widened: Vec<(String, String)>,
    /// Host patterns removed by the update.
    pub removed: Vec<String>,
}

impl HostChanges {
    /// Creates host changes with explicit added, widened and removed lists.
    #[must_use]
    pub fn new(added: Vec<String>, widened: Vec<(String, String)>, removed: Vec<String>) -> Self {
        Self {
            added,
            widened,
            removed,
        }
    }

    /// Whether there are no declared host changes at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.widened.is_empty() && self.removed.is_empty()
    }

    /// Whether any new or widened host requires fresh user consent.
    #[must_use]
    pub fn has_new_or_widened(&self) -> bool {
        !self.added.is_empty() || !self.widened.is_empty()
    }

    fn from_engine(hosts: HostDiff) -> Self {
        Self {
            added: hosts.added,
            widened: hosts.widened,
            removed: hosts.removed,
        }
    }
}

/// Settings-schema differences shown in the update review sheet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SettingsChanges {
    /// New `required` settings keys with no default.
    pub added_required: Vec<String>,
    /// Settings keys removed by the update.
    pub removed: Vec<String>,
    /// Settings keys whose type changed so values are cleared.
    pub retyped: Vec<String>,
    /// Secret keys whose keychain entries are cleared.
    pub secrets_cleared: Vec<String>,
}

impl SettingsChanges {
    /// Whether there are no settings-schema changes at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added_required.is_empty()
            && self.removed.is_empty()
            && self.retyped.is_empty()
            && self.secrets_cleared.is_empty()
    }

    /// Sets the `added_required` keys.
    #[must_use]
    pub fn with_added_required(mut self, keys: Vec<String>) -> Self {
        self.added_required = keys;
        self
    }

    /// Sets the `removed` keys.
    #[must_use]
    pub fn with_removed(mut self, keys: Vec<String>) -> Self {
        self.removed = keys;
        self
    }

    /// Sets the `retyped` keys.
    #[must_use]
    pub fn with_retyped(mut self, keys: Vec<String>) -> Self {
        self.retyped = keys;
        self
    }

    /// Sets the `secrets_cleared` keys.
    #[must_use]
    pub fn with_secrets_cleared(mut self, keys: Vec<String>) -> Self {
        self.secrets_cleared = keys;
        self
    }

    fn from_engine(settings: SettingsDiff) -> Self {
        Self {
            added_required: settings.added_required,
            removed: settings.removed,
            retyped: settings.retyped,
            secrets_cleared: settings.secrets_cleared,
        }
    }
}

/// Everything the update or replace review sheet presents before applying.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpdateReviewView {
    /// The extension id.
    pub id: ExtensionId,
    /// Display name from the candidate manifest.
    pub name: String,
    /// Currently installed version.
    pub from_version: String,
    /// Candidate version to install.
    pub to_version: String,
    /// Candidate manifest `api_version`.
    pub api_version: u32,
    /// Candidate manifest runtime (`luau` or `declarative`).
    pub runtime: String,
    /// Candidate origin URL.
    pub origin_url: String,
    /// Display name of the repository carrying the update, when known.
    pub repository: Option<String>,
    /// Candidate release `notes`, if any.
    pub notes: Option<String>,
    /// Present for cross-origin replacements as `(old_origin, new_origin)`.
    pub origin_change: Option<(String, String)>,
    /// Host permission changes.
    pub hosts: HostChanges,
    /// Settings-schema changes.
    pub settings: SettingsChanges,
    /// Previous payload text (Luau source or declarative JSON).
    pub old_payload: String,
    /// New payload text (Luau source or declarative JSON).
    pub new_payload: String,
    /// The handle apply and skip must present at commit time.
    pub candidate: ReviewedUpdateCandidate,
    /// The bounded diff of the two payloads.
    pub diff: PayloadDiffView,
}

impl UpdateReviewView {
    /// Builds a clean review model for tests, defaulting unchanged fields.
    #[must_use]
    pub fn new(
        id: ExtensionId,
        name: impl Into<String>,
        from_version: impl Into<String>,
        to_version: impl Into<String>,
    ) -> Self {
        let to_version = to_version.into();
        Self {
            id: id.clone(),
            name: name.into(),
            from_version: from_version.into(),
            to_version: to_version.clone(),
            api_version: 1,
            runtime: "luau".to_owned(),
            origin_url: String::new(),
            repository: None,
            notes: None,
            origin_change: None,
            hosts: HostChanges::default(),
            settings: SettingsChanges::default(),
            old_payload: String::new(),
            new_payload: String::new(),
            candidate: ReviewedUpdateCandidate {
                id,
                version: to_version,
                origin: String::new(),
                digest: None,
            },
            diff: PayloadDiffView::default(),
        }
    }

    /// Sets the repository name and origin URL.
    #[must_use]
    pub fn with_origin(
        mut self,
        origin_url: impl Into<String>,
        repository: Option<String>,
    ) -> Self {
        self.origin_url = origin_url.into();
        self.repository = repository;
        self
    }

    /// Sets `api_version`.
    #[must_use]
    pub fn with_api_version(mut self, api_version: u32) -> Self {
        self.api_version = api_version;
        self
    }

    /// Sets the runtime (`"luau"` or `"declarative"`).
    #[must_use]
    pub fn with_runtime(mut self, runtime: impl Into<String>) -> Self {
        self.runtime = runtime.into();
        self
    }

    /// Sets release notes.
    #[must_use]
    pub fn with_notes(mut self, notes: Option<String>) -> Self {
        self.notes = notes;
        self
    }

    /// Sets the origin change banner `(old, new)`.
    #[must_use]
    pub fn with_origin_change(mut self, origin_change: Option<(String, String)>) -> Self {
        self.origin_change = origin_change;
        self
    }

    /// Sets host permission changes.
    #[must_use]
    pub fn with_hosts(mut self, hosts: HostChanges) -> Self {
        self.hosts = hosts;
        self
    }

    /// Sets settings-schema changes.
    #[must_use]
    pub fn with_settings(mut self, settings: SettingsChanges) -> Self {
        self.settings = settings;
        self
    }

    /// Sets old and new payload text.
    #[must_use]
    pub fn with_payloads(
        mut self,
        old_payload: impl Into<String>,
        new_payload: impl Into<String>,
    ) -> Self {
        self.old_payload = old_payload.into();
        self.new_payload = new_payload.into();
        self
    }

    /// Sets the reviewed candidate handle, for resolved offers and tests.
    #[must_use]
    pub fn with_candidate(mut self, candidate: ReviewedUpdateCandidate) -> Self {
        self.candidate = candidate;
        self
    }

    /// Sets a prepared payload diff, for precomputed reviews and tests.
    #[must_use]
    pub fn with_diff(mut self, diff: PayloadDiffView) -> Self {
        self.diff = diff;
        self
    }

    fn from_engine(review: UpdateReview) -> Self {
        Self {
            id: review.id,
            name: review.name,
            from_version: review.from_version,
            to_version: review.to_version,
            api_version: review.api_version,
            runtime: review.runtime,
            origin_url: review.origin_url,
            repository: review.repository,
            notes: review.notes,
            origin_change: review.origin_change,
            hosts: HostChanges::from_engine(review.hosts),
            settings: SettingsChanges::from_engine(review.settings),
            old_payload: review.old_payload,
            new_payload: review.new_payload,
            candidate: ReviewedUpdateCandidate::from_engine(review.candidate),
            diff: PayloadDiffView {
                patch: review.diff.patch,
                additions: review.diff.additions,
                deletions: review.diff.deletions,
                too_large: review.diff.too_large,
            },
        }
    }
}

/// What the screen needs to know happened, beyond the store's contents.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExtensionNotice {
    /// Three CPU or memory kills in a row turned an extension off. The
    /// screen shows the one-time 3-strike toast (#306, #313).
    AutoDisabled {
        /// The extension that was turned off.
        id: ExtensionId,
        /// Its display name, for the toast title.
        name: String,
        /// The kill that made the third strike.
        kind: FailureKind,
    },
}

impl EventEmitter<ExtensionNotice> for ExtensionsStore {}

impl std::fmt::Debug for ExtensionsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionsStore")
            .field("installed", &self.installed.len())
            .field("offers", &self.offers.len())
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl ExtensionsStore {
    /// A store that calls engine services through the bridge.
    #[must_use]
    pub fn new(services: Arc<dyn EngineServices>) -> Self {
        Self {
            services: Some(services),
            ..Self::inert()
        }
    }

    /// Opens a scratch Playground using the same engine as the installed list.
    #[must_use]
    pub fn playground(&self) -> crate::PlaygroundStore {
        self.services
            .clone()
            .map_or_else(crate::PlaygroundStore::inert, crate::PlaygroundStore::new)
    }

    /// A store with no engine behind it, used until the composition root
    /// supplies one. It lists nothing and ignores refreshes.
    #[must_use]
    pub fn inert() -> Self {
        Self {
            services: None,
            installed: Vec::new(),
            offers: HashMap::new(),
            incompatible_offers: HashMap::new(),
            last_update_check: None,
            checking_updates: false,
            update_check_task: None,
            repositories: Vec::new(),
            marketplace: Vec::new(),
            marketplace_loading: false,
            marketplace_error: None,
            marketplace_refresh_error: None,
            marketplace_requested: false,
            marketplace_refresh: None,
            load: None,
            snapshot_waiters: Vec::new(),
            commands: HashMap::new(),
            confirmed: HashMap::new(),
            repo_commands: HashMap::new(),
            error: None,
            health_during_load: None,
            settings: HashMap::new(),
            settings_tasks: HashMap::new(),
            settings_commands: HashMap::new(),
            settings_errors: HashMap::new(),
        }
    }

    /// Every installed extension, enabled or not, in the engine's order.
    #[must_use]
    pub fn installed(&self) -> &[ExtensionSummary] {
        &self.installed
    }

    /// Installed, rows needing action first (failing, auto-disabled, needs
    /// configuration, update pending), then by name (#313).
    #[must_use]
    pub fn sorted_installed(&self) -> Vec<&ExtensionSummary> {
        let mut rows: Vec<&ExtensionSummary> = self.installed.iter().collect();
        rows.sort_by(|a, b| {
            self.needs_action(b)
                .cmp(&self.needs_action(a))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        rows
    }

    /// Whether a row needs action, sorting it first.
    #[must_use]
    pub fn needs_action(&self, summary: &ExtensionSummary) -> bool {
        !matches!(summary.health, ExtensionHealth::Healthy)
            || (summary.needs_configuration && summary.enabled)
            || self.offers.contains_key(&summary.id)
    }

    /// The installed extension `id`, or `None` when it is not installed, so
    /// a route naming an unknown id shows the plain tab.
    #[must_use]
    pub fn extension(&self, id: &ExtensionId) -> Option<&ExtensionSummary> {
        self.installed.iter().find(|summary| &summary.id == id)
    }

    /// The version offered to `id` by a pending update, if any.
    #[must_use]
    pub fn offer(&self, id: &ExtensionId) -> Option<&str> {
        self.offers.get(id).map(String::as_str)
    }

    /// Reason an available newer version cannot run on this Autumn build (#316).
    #[must_use]
    pub fn incompatible_offer(&self, id: &ExtensionId) -> Option<&str> {
        self.incompatible_offers.get(id).map(String::as_str)
    }

    /// When update checks last finished, if checked in this session.
    #[must_use]
    pub fn last_update_check(&self) -> Option<SystemTime> {
        self.last_update_check
    }

    /// Whether an update check is currently running.
    #[must_use]
    pub fn checking_updates(&self) -> bool {
        self.checking_updates
    }

    /// Extension ids with pending compatible update offers, in screen order.
    #[must_use]
    pub fn sorted_offers(&self) -> Vec<ExtensionId> {
        self.sorted_installed()
            .into_iter()
            .filter(|row| self.offers.contains_key(&row.id))
            .map(|row| row.id.clone())
            .collect()
    }

    /// The added repositories, for the row origin line and the count.
    #[must_use]
    pub fn repositories(&self) -> &[RepositoryInfo] {
        &self.repositories
    }

    /// The display name of the repository `url`, once known.
    #[must_use]
    pub fn repository_name(&self, url: &str) -> Option<&str> {
        self.repositories
            .iter()
            .find(|repo| repo.url == url)
            .and_then(|repo| repo.name.as_deref())
    }

    /// Whether `url` is a still-added repository.
    #[must_use]
    pub fn has_repository(&self, url: &str) -> bool {
        self.repositories.iter().any(|repo| repo.url == url)
    }

    /// Whether any repository is added.
    #[must_use]
    pub fn has_repositories(&self) -> bool {
        !self.repositories.is_empty()
    }

    /// A failure from the last load, until it is read and shown.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Takes the last load failure, so it is shown only once.
    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// The rail badge: one per extension with a pending offer, a failure, an
    /// auto-disable or (while enabled) a missing required setting. It is
    /// [`BadgeTone::Danger`] when any counted extension is failing or
    /// auto-disabled, [`BadgeTone::Accent`] otherwise. A user-disabled or
    /// orphaned extension with none of those is not counted.
    #[must_use]
    pub fn badge(&self) -> (u32, BadgeTone) {
        let mut count = 0_u32;
        let mut tone = BadgeTone::Accent;
        for summary in &self.installed {
            // A user-disabled extension gets no calls and no updates, so it
            // is never counted (#312/#313). An auto-disabled one is
            // enabled in the engine but broken, so it still counts.
            if !summary.enabled {
                continue;
            }
            let broken = !matches!(summary.health, ExtensionHealth::Healthy);
            let configure = summary.needs_configuration;
            if broken || configure || self.offers.contains_key(&summary.id) {
                count = count.saturating_add(1);
            }
            if broken {
                tone = BadgeTone::Danger;
            }
        }
        (count, tone)
    }

    /// Reloads extension and repository state. A newer snapshot supersedes an older one.
    pub fn refresh(&mut self, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        let load_marketplace = self.marketplace_requested;
        self.marketplace_loading = load_marketplace;
        self.health_during_load = Some(HashMap::new());
        cx.notify();

        self.load = Some(cx.spawn(async move |store, cx| {
            let marketplace = if load_marketplace {
                Some(call(cx, services.marketplace()).await)
            } else {
                None
            };
            let installed = call(cx, services.installed_extensions()).await;
            let offers = call(cx, services.extension_update_offers()).await;
            let repositories = call(cx, services.repositories()).await;
            let _ = store.update(cx, |store, cx| {
                let mut health = store.health_during_load.take().unwrap_or_default();
                let snapshot = installed.and_then(|installed| Ok((installed, offers?)));
                let outcome = snapshot.as_ref().map(|_| ()).map_err(Clone::clone);
                match snapshot {
                    Ok((installed, offers)) => {
                        store.installed = installed
                            .into_iter()
                            .map(|row| {
                                let mut row = ExtensionSummary::from_engine(row);
                                if let Some((latest, traceback)) = health.remove(&row.id) {
                                    row.health = latest;
                                    row.traceback = traceback;
                                }
                                row
                            })
                            .collect();
                        store.offers = offers.into_iter().collect();
                        store.error = None;
                    }
                    Err(message) => store.error = Some(message),
                }
                if let Ok(repositories) = repositories {
                    store.repositories = repositories
                        .into_iter()
                        .map(RepositoryInfo::from_engine)
                        .collect();
                }
                if let Some(items) = marketplace {
                    store.marketplace_loading = false;
                    match items {
                        Ok(items) => {
                            store.marketplace = items
                                .into_iter()
                                .map(MarketplaceItem::from_engine)
                                .collect();
                            store.marketplace_error = None;
                        }
                        Err(message) => store.marketplace_error = Some(message),
                    }
                }
                for waiter in store.snapshot_waiters.drain(..) {
                    let _ = waiter.send(outcome.clone());
                }
                cx.notify();
            });
        }));
    }

    // A superseding refresh inherits these waiters. Its snapshot is at
    // least as recent as the refresh requested after the mutation.
    fn refresh_after_mutation(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (send, receive) = oneshot::channel();
        self.snapshot_waiters.push(send);
        self.refresh(cx);
        receive
    }

    /// Cached or refreshed Marketplace listings from all shown repositories.
    #[must_use]
    pub fn marketplace(&self) -> &[MarketplaceItem] {
        &self.marketplace
    }

    /// Whether a Marketplace load or refresh is currently running.
    #[must_use]
    pub fn marketplace_loading(&self) -> bool {
        self.marketplace_refresh.is_some() || self.marketplace_loading
    }

    /// The error from the last Marketplace load, if any.
    #[must_use]
    pub fn marketplace_error(&self) -> Option<&str> {
        self.marketplace_refresh_error
            .as_deref()
            .or(self.marketplace_error.as_deref())
    }

    /// Loads Marketplace entries from shown repositories using the 15-minute cache.
    pub fn load_marketplace(&mut self, cx: &mut Context<'_, Self>) {
        self.marketplace_requested = true;
        self.refresh(cx);
    }

    /// Refreshes every shown repository index now and reloads Marketplace entries.
    pub fn refresh_marketplace(&mut self, cx: &mut Context<'_, Self>) {
        if self.marketplace_refresh.is_some() {
            return;
        }
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        self.marketplace_requested = true;
        self.marketplace_refresh = Some(cx.spawn(async move |store, cx| {
            let mut failures = Vec::new();
            match call(cx, services.repositories()).await {
                Ok(repositories) => {
                    for repo in repositories.into_iter().filter(|repo| !repo.hidden) {
                        if let Err(message) = call(cx, services.refresh_repository(repo.url)).await
                        {
                            failures.push(message);
                        }
                    }
                }
                Err(message) => failures.push(message),
            }
            let _ = store.update(cx, |store, cx| {
                store.marketplace_refresh = None;
                store.marketplace_refresh_error =
                    (!failures.is_empty()).then(|| failures.join("\n"));
                store.refresh(cx);
            });
        }));
        cx.notify();
    }

    /// Adds an HTTPS repository URL, fetches its index and reloads the
    /// store's repositories and Marketplace listings on success.
    pub fn add_repository(
        &mut self,
        url: String,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<RepositoryInfo, String>> {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return Task::ready(Err("repository service is unavailable".to_owned()));
        };
        cx.spawn(async move |store, cx| {
            let repo = call(cx, services.add_repository(url)).await?;
            let info = RepositoryInfo::from_engine(repo);
            let _ = store.update(cx, |store, cx| {
                store.load_marketplace(cx);
            });
            Ok(info)
        })
    }

    /// Removes a repository and its cached listings; installed extensions stay.
    pub fn remove_repository(&mut self, url: &str, cx: &mut Context<'_, Self>) {
        self.run_repo_command(url, cx, |services, url| services.remove_repository(url));
    }

    /// Shows or hides a repository's listings in the Marketplace.
    pub fn set_repository_visibility(
        &mut self,
        url: &str,
        visibility: RepositoryVisibility,
        cx: &mut Context<'_, Self>,
    ) {
        let visibility = match visibility {
            RepositoryVisibility::Shown => db::Visibility::Shown,
            RepositoryVisibility::Hidden => db::Visibility::Hidden,
        };
        self.run_repo_command(url, cx, move |services, url| {
            services.set_repository_visibility(url, visibility)
        });
    }

    /// Refreshes one repository's index now.
    pub fn refresh_repository(&mut self, url: &str, cx: &mut Context<'_, Self>) {
        self.run_repo_command(url, cx, |services, url| {
            async_unit(services.refresh_repository(url))
        });
    }

    /// Fetches, validates and load-checks a package before showing the
    /// install summary dialog.
    pub fn prepare_install(
        &self,
        source: InstallOrigin,
        cx: &mut App,
    ) -> Task<Result<InstallPreparation, String>> {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return Task::ready(Err("extension install service is unavailable".to_owned()));
        };
        let repo_names: HashMap<String, String> = self
            .repositories
            .iter()
            .filter_map(|repo| {
                repo.name
                    .as_ref()
                    .map(|name| (repo.url.clone(), name.clone()))
            })
            .collect();
        cx.spawn(async move |cx| {
            let outcome =
                call(cx, services.prepare_extension_install(source.into_engine())).await?;
            Ok(match outcome {
                InstallOutcome::Ready(prepared) => {
                    let repo_name = repo_names.get(&prepared.summary.origin_url).cloned();
                    InstallPreparation::Ready(PreparedPackage {
                        preview: InstallPreview::from_engine(&prepared.summary, repo_name),
                        inner: prepared,
                    })
                }
                InstallOutcome::NeedsReplace {
                    prepared,
                    installed_origin,
                } => {
                    let repo_name = repo_names.get(&prepared.summary.origin_url).cloned();
                    InstallPreparation::NeedsReplace {
                        package: PreparedPackage {
                            preview: InstallPreview::from_engine(&prepared.summary, repo_name),
                            inner: prepared,
                        },
                        installed_origin,
                    }
                }
                _ => {
                    return Err("unsupported install preparation outcome".to_owned());
                }
            })
        })
    }

    /// Starts a confirmed install and returns its result to the dialog.
    /// The store owns the write, so closing the dialog leaves it running.
    pub fn install_package(
        &mut self,
        package: PreparedPackage,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<(ExtensionId, bool), String>> {
        let id = package.preview.id.clone();
        let fallback_needs_config = package.preview.needs_configuration;
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return Task::ready(Err("extension service is unavailable".to_owned()));
        };
        if self.confirmed.contains_key(&id) || self.commands.contains_key(&id) {
            return Task::ready(Err(
                "An action for this extension is already running.".to_owned()
            ));
        }
        self.error = None;
        let (result_tx, result_rx) = oneshot::channel();
        let target = id.clone();
        let map_id = id.clone();
        let task = cx.spawn(async move |store, cx| {
            let result: Result<(ExtensionId, bool), String> = async {
                call(cx, services.install_extension(package.inner)).await?;
                let pending = store
                    .update(cx, Self::refresh_after_mutation)
                    .map_err(|error| error.to_string())?;
                let _ = pending.await;
                let needs_configuration = store
                    .update(cx, |store, _| {
                        store
                            .extension(&id)
                            .map_or(fallback_needs_config, |row| row.needs_configuration)
                    })
                    .unwrap_or(fallback_needs_config);
                Ok((id, needs_configuration))
            }
            .await;
            let _ = store.update(cx, |store, cx| {
                store.confirmed.remove(&target);
                if let Err(message) = &result {
                    store.error = Some(message.clone());
                    cx.notify();
                }
            });
            let _ = result_tx.send(result);
        });
        self.confirmed.insert(map_id, task);
        cx.background_executor().spawn(async move {
            result_rx
                .await
                .map_err(|_| "The install ended without a result.".to_owned())?
        })
    }

    fn run_repo_command(
        &mut self,
        url: &str,
        cx: &mut Context<'_, Self>,
        command: impl FnOnce(&dyn EngineServices, String) -> BoxFuture<Result<(), EngineError>>
        + 'static,
    ) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        let target = url.to_owned();
        let key = target.clone();
        let task = cx.spawn(async move |store, cx| {
            let result = call(cx, command(services.as_ref(), target)).await;
            let _ = store.update(cx, |store, cx| {
                store.repo_commands.remove(&key);
                match result {
                    Ok(()) => {
                        store.load_marketplace(cx);
                    }
                    Err(message) => {
                        store.error = Some(message);
                        cx.notify();
                    }
                }
            });
        });
        self.repo_commands.insert(url.to_owned(), task);
    }

    /// Turns an installed extension on; its provider joins the next search.
    pub fn enable(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        self.run_command(id, cx, |services, id| services.enable_extension(id));
    }

    /// Turns an installed extension off, keeping its row.
    pub fn disable(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        self.run_command(id, cx, |services, id| services.disable_extension(id));
    }

    /// Re-enable after an auto-disable: clears strikes and health (#306).
    pub fn reenable(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        self.run_command(id, cx, |services, id| services.reenable_extension(id));
    }

    /// Forgets the last error and traceback; an auto-disable stays off.
    pub fn clear_error(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        self.run_command(id, cx, |services, id| services.clear_extension_error(id));
    }

    /// Removes an extension; its settings and saved secrets are deleted.
    pub fn remove(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        self.run_command(id, cx, |services, id| services.uninstall_extension(id));
    }

    /// Rolls back an extension to its previous snapshot (#316). The confirmed
    /// write belongs to the store and survives the dialog closing.
    pub fn rollback(
        &mut self,
        id: &ExtensionId,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<(), String>> {
        let target = id.clone();
        self.run_confirmed(target.clone(), cx, move |services| {
            services.rollback_extension(target)
        })
    }

    /// Checks every installed extension's origin for updates now (#316).
    pub fn check_updates(&mut self, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        self.checking_updates = true;
        cx.notify();
        self.update_check_task = Some(cx.spawn(async move |store, cx| {
            let checks = call(cx, services.check_extension_updates()).await;
            let installed = call(cx, services.installed_extensions()).await;
            let offers = call(cx, services.extension_update_offers()).await;
            let repositories = call(cx, services.repositories()).await;
            let _ = store.update(cx, |store, cx| {
                store.checking_updates = false;
                match checks {
                    Ok(checks) => {
                        store.last_update_check = Some(SystemTime::now());
                        store.apply_update_checks(&checks);
                    }
                    Err(message) => {
                        store.error = Some(message);
                    }
                }
                if let Ok(installed) = installed {
                    store.installed = installed
                        .into_iter()
                        .map(ExtensionSummary::from_engine)
                        .collect();
                }
                if let Ok(offers) = offers {
                    store.offers = offers.into_iter().collect();
                }
                if let Ok(repositories) = repositories {
                    store.repositories = repositories
                        .into_iter()
                        .map(RepositoryInfo::from_engine)
                        .collect();
                }
                cx.notify();
            });
        }));
    }

    fn apply_update_checks(&mut self, checks: &[UpdateCheck]) {
        self.incompatible_offers.clear();
        for check in checks {
            if let UpdateState::Incompatible { reason, .. } = &check.state {
                self.incompatible_offers
                    .insert(check.id.clone(), reason.clone());
            }
        }
    }

    /// Fetches the diff, host changes and settings migration details for an
    /// update offer (#316).
    pub fn review_update(
        &self,
        id: &ExtensionId,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<UpdateReviewView, String>> {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return Task::ready(Err("update review service is unavailable".to_owned()));
        };
        let target = id.clone();
        cx.spawn(async move |_, cx| {
            let review = call(cx, services.review_extension_update(target)).await?;
            Ok(UpdateReviewView::from_engine(review))
        })
    }

    /// Stages a cross-origin replacement package for review (#316).
    pub fn prepare_replace(
        &self,
        package: PreparedPackage,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<UpdateReviewView, String>> {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return Task::ready(Err("extension replace service is unavailable".to_owned()));
        };
        cx.spawn(async move |_, cx| {
            let review = call(cx, services.replace_extension(package.inner)).await?;
            Ok(UpdateReviewView::from_engine(review))
        })
    }

    /// Applies the reviewed update or staged replacement (#316). The store
    /// owns the write once confirmed, so closing the sheet cannot cancel it.
    pub fn apply_update(
        &mut self,
        candidate: ReviewedUpdateCandidate,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<(), String>> {
        let engine = candidate.into_engine();
        let id = engine.id.clone();
        self.run_confirmed(id, cx, move |services| {
            services.apply_extension_update(engine.id.clone(), engine)
        })
    }

    /// Records the reviewed version as skipped and clears its offer (#316).
    pub fn skip_update(
        &mut self,
        candidate: ReviewedUpdateCandidate,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<(), String>> {
        let engine = candidate.into_engine();
        let id = engine.id.clone();
        self.run_confirmed(id, cx, move |services| {
            services.skip_extension_update(engine.id.clone(), engine)
        })
    }

    /// Drops a staged replacement when its review is cancelled (#316).
    pub fn cancel_replace(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        let target = id.clone();
        cx.spawn(async move |_, cx| {
            let _ = call(cx, services.cancel_replace_extension(target)).await;
        })
        .detach();
    }

    /// Keeps a confirmed mutation alive independently of its result listener.
    fn run_confirmed(
        &mut self,
        id: ExtensionId,
        cx: &mut Context<'_, Self>,
        command: impl FnOnce(Arc<dyn EngineServices>) -> BoxFuture<Result<(), EngineError>> + 'static,
    ) -> Task<Result<(), String>> {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return Task::ready(Err("extension service is unavailable".to_owned()));
        };
        if self.confirmed.contains_key(&id) || self.commands.contains_key(&id) {
            return Task::ready(Err(
                "An action for this extension is already running.".to_owned()
            ));
        }
        self.error = None;
        let (result_tx, result_rx) = oneshot::channel();
        let target = id.clone();
        let task = cx.spawn(async move |store, cx| {
            let result = call(cx, command(Arc::clone(&services))).await;
            let _ = store.update(cx, |store, cx| {
                store.confirmed.remove(&target);
                if let Err(message) = &result {
                    store.error = Some(message.clone());
                }
                store.refresh(cx);
                cx.notify();
            });
            let _ = result_tx.send(result);
        });
        self.confirmed.insert(id, task);
        cx.background_executor().spawn(async move {
            result_rx
                .await
                .map_err(|_| "The extension action ended without a result.".to_owned())?
        })
    }

    /// Runs the mutation through the bridge. Only a command for the same
    /// extension can replace it. The store reloads when it finishes.
    fn run_command(
        &mut self,
        id: &ExtensionId,
        cx: &mut Context<'_, Self>,
        command: impl FnOnce(&dyn EngineServices, ExtensionId) -> BoxFuture<Result<(), EngineError>>
        + 'static,
    ) {
        if self.confirmed.contains_key(id) {
            return;
        }
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        let target = id.clone();
        let task = cx.spawn(async move |store, cx| {
            let result = call(cx, command(services.as_ref(), target.clone())).await;
            let _ = store.update(cx, |store, cx| {
                store.commands.remove(&target);
                store.finish_command(result, cx);
            });
        });
        self.commands.insert(id.clone(), task);
    }

    /// Applies a command's outcome: reload on success, surface an error.
    fn finish_command(&mut self, result: Result<(), String>, cx: &mut Context<'_, Self>) {
        match result {
            Ok(()) => self.refresh(cx),
            Err(message) => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    /// Applies an engine event from the foreground pump: a health change
    /// updates that row at once, and an update-count change reloads the
    /// offers.
    pub fn apply(&mut self, event: &AppEvent, cx: &mut Context<'_, Self>) {
        match event {
            AppEvent::ExtensionHealthChanged {
                id,
                health,
                traceback,
            } => {
                if let Some(summary) = self.installed.iter_mut().find(|row| &row.id == id) {
                    if &summary.health != health || &summary.traceback != traceback {
                        summary.health.clone_from(health);
                        summary.traceback.clone_from(traceback);
                        cx.notify();
                    }
                } else {
                    // The snapshot underway may predate this extension.
                    self.refresh(cx);
                }
                if let Some(events) = &mut self.health_during_load {
                    events.insert(id.clone(), (health.clone(), traceback.clone()));
                }
            }
            AppEvent::ExtensionUpdateChecks { at, incompatible } => {
                self.last_update_check = Some(*at);
                self.incompatible_offers = incompatible.iter().cloned().collect();
                cx.notify();
            }
            AppEvent::ExtensionUpdatesChanged { .. } => self.refresh(cx),
            AppEvent::ExtensionAutoDisabled { id, failure } => {
                // The health itself arrives in `ExtensionHealthChanged`; this
                // is the one-time 3-strike notice for the toast.
                let name = self
                    .installed
                    .iter()
                    .find(|summary| &summary.id == id)
                    .map_or_else(|| id.as_str().to_owned(), |summary| summary.name.clone());
                cx.emit(ExtensionNotice::AutoDisabled {
                    id: id.clone(),
                    name,
                    kind: failure.kind,
                });
            }
            _ => {}
        }
    }
}

/// An extension's settings form (#307): each declared field with its saved
/// state, the LAN host exceptions, and whether configuration is incomplete.
/// Secrets are never carried; a secret field only reports whether it is set.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ExtensionSettingsView {
    /// The manifest's fields, in order, with current state.
    pub fields: Vec<SettingFieldView>,
    /// LAN host exceptions, sorted.
    pub lan_hosts: Vec<String>,
    /// Whether a `required` field has no value and no default.
    pub needs_configuration: bool,
}

/// One settings field as the form renders it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SettingFieldView {
    /// `a-z`, `0-9`, `_`; unique in the manifest.
    pub key: String,
    /// The label shown in the form.
    pub label: String,
    /// Help text under the field.
    pub description: Option<String>,
    /// Whether the extension can't run until it is set.
    pub required: bool,
    /// The field type and its rules.
    pub kind: SettingKindView,
    /// The effective current value, or [`SettingValueView::Unset`].
    pub value: SettingValueView,
    /// For a `secret`, whether a value is stored in the keychain. The
    /// stored value is never shown.
    pub secret_set: bool,
}

/// A setting's type (#265).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SettingKindView {
    /// A free string with an optional default.
    Text {
        /// The value when unset.
        default: Option<String>,
    },
    /// A number with optional bounds and an optional default.
    Number {
        /// Smallest allowed value.
        min: Option<f64>,
        /// Largest allowed value.
        max: Option<f64>,
        /// Whether the value must be a whole number.
        integer: bool,
        /// The value when unset.
        default: Option<f64>,
    },
    /// A boolean with an optional default.
    Toggle {
        /// The value when unset.
        default: Option<bool>,
    },
    /// One of a fixed list of strings.
    Select {
        /// `(value, label)` choices.
        options: Vec<(String, String)>,
        /// The value when unset; one of `options`.
        default: Option<String>,
    },
    /// A string kept only in the OS keychain; has no default.
    Secret,
}

/// A setting's current value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SettingValueView {
    /// No value; the default, if any, applies.
    Unset,
    /// A `toggle` value.
    Bool(bool),
    /// A `number` value.
    Number(f64),
    /// A `text`, `select`, or (typed, never read back) `secret` value.
    Text(String),
}

impl SettingFieldView {
    /// Builds a field view.
    #[must_use]
    pub fn new(
        key: impl Into<String>,
        label: impl Into<String>,
        kind: SettingKindView,
        value: SettingValueView,
    ) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            description: None,
            required: false,
            kind,
            value,
            secret_set: false,
        }
    }

    /// The value the field currently reads as: saved value, else default.
    #[must_use]
    pub fn effective_value(&self) -> SettingValueView {
        if self.value != SettingValueView::Unset {
            return self.value.clone();
        }
        match &self.kind {
            SettingKindView::Text { default } | SettingKindView::Select { default, .. } => default
                .clone()
                .map_or(SettingValueView::Unset, SettingValueView::Text),
            SettingKindView::Number { default, .. } => {
                default.map_or(SettingValueView::Unset, SettingValueView::Number)
            }
            SettingKindView::Toggle { default } => {
                default.map_or(SettingValueView::Unset, SettingValueView::Bool)
            }
            SettingKindView::Secret => SettingValueView::Unset,
        }
    }

    /// Whether a `Set` of `value` would pass validation. Secrets accept any
    /// non-empty string; a `Clear` is handled separately.
    #[must_use]
    pub fn accepts(&self, value: &SettingValueView) -> bool {
        match (&self.kind, value) {
            (SettingKindView::Secret, SettingValueView::Text(secret)) => !secret.is_empty(),
            (SettingKindView::Text { .. }, SettingValueView::Text(_))
            | (SettingKindView::Toggle { .. }, SettingValueView::Bool(_)) => true,
            (
                SettingKindView::Number {
                    min, max, integer, ..
                },
                SettingValueView::Number(n),
            ) => {
                n.is_finite()
                    && (!integer || n.fract() == 0.0)
                    && min.is_none_or(|min| n >= &min)
                    && max.is_none_or(|max| n <= &max)
            }
            (SettingKindView::Select { options, .. }, SettingValueView::Text(choice)) => {
                options.iter().any(|(value, _)| value == choice)
            }
            _ => false,
        }
    }
}

impl ExtensionSettingsView {
    /// Builds a form view (for tests and rendering).
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "a single needs-configuration flag"
    )]
    pub fn new(
        fields: Vec<SettingFieldView>,
        lan_hosts: Vec<String>,
        needs_configuration: bool,
    ) -> Self {
        Self {
            fields,
            lan_hosts,
            needs_configuration,
        }
    }

    /// Converts settings returned by the engine to a secret-free view.
    pub(crate) fn from_engine(view: extensions::SettingsView) -> Self {
        let fields = view
            .fields
            .into_iter()
            .map(|(field, state)| {
                let secret = matches!(field.kind, extensions::SettingKind::Secret);
                let (value, secret_set) = match state {
                    extensions::SettingState::SecretSet => (SettingValueView::Unset, true),
                    extensions::SettingState::Value(extensions::SettingValue::Bool(b)) => {
                        (SettingValueView::Bool(b), false)
                    }
                    extensions::SettingState::Value(extensions::SettingValue::Number(n)) => {
                        (SettingValueView::Number(n), false)
                    }
                    extensions::SettingState::Value(extensions::SettingValue::Text(t)) => {
                        (SettingValueView::Text(t), false)
                    }
                    _ => (SettingValueView::Unset, false),
                };
                SettingFieldView {
                    key: field.key,
                    label: field.label,
                    description: field.description,
                    required: field.required,
                    kind: kind_view(field.kind),
                    value,
                    secret_set: secret && secret_set,
                }
            })
            .collect();
        Self {
            fields,
            lan_hosts: view.lan_hosts,
            needs_configuration: view.needs_configuration,
        }
    }
}

/// Maps the engine schema into a settings form field.
pub(crate) fn kind_view(kind: extensions::SettingKind) -> SettingKindView {
    match kind {
        extensions::SettingKind::Text { default } => SettingKindView::Text { default },
        extensions::SettingKind::Number {
            min,
            max,
            integer,
            default,
        } => SettingKindView::Number {
            min,
            max,
            integer,
            default,
        },
        extensions::SettingKind::Toggle { default } => SettingKindView::Toggle { default },
        extensions::SettingKind::Select { options, default } => SettingKindView::Select {
            options: options.into_iter().map(|o| (o.value, o.label)).collect(),
            default,
        },
        extensions::SettingKind::Secret => SettingKindView::Secret,
        _ => SettingKindView::Text { default: None },
    }
}

/// Converts a supplied UI value into a typed setting override.
pub(crate) fn setting_value_engine(value: SettingValueView) -> Option<extensions::SettingValue> {
    match value {
        SettingValueView::Unset => None,
        SettingValueView::Bool(b) => Some(extensions::SettingValue::Bool(b)),
        SettingValueView::Number(n) => Some(extensions::SettingValue::Number(n)),
        SettingValueView::Text(t) => Some(extensions::SettingValue::Text(t)),
    }
}

impl ExtensionsStore {
    /// The loaded settings form for `id`, or `None` while unknown.
    #[must_use]
    pub fn settings(&self, id: &ExtensionId) -> Option<&ExtensionSettingsView> {
        self.settings.get(id)
    }

    /// The last settings failure for this extension.
    #[must_use]
    pub fn settings_error(&self, id: &ExtensionId) -> Option<&str> {
        self.settings_errors.get(id).map(String::as_str)
    }

    /// Loads an extension's settings through the bridge.
    pub fn load_settings(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        if !self.settings_commands.contains_key(id) {
            self.settings_errors.remove(id);
            self.refresh_settings(id, cx);
        }
    }

    fn refresh_settings(&mut self, id: &ExtensionId, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        let target = id.clone();
        let task = cx.spawn(async move |store, cx| {
            let loaded = call(cx, services.extension_settings(target.clone())).await;
            let _ = store.update(cx, |store, cx| {
                store.settings_tasks.remove(&target);
                match loaded {
                    Ok(Some(view)) => {
                        store
                            .settings
                            .insert(target, ExtensionSettingsView::from_engine(view));
                    }
                    Ok(None) => {
                        store.settings.remove(&target);
                        store
                            .settings_errors
                            .insert(target, "Settings are unavailable.".to_owned());
                    }
                    Err(message) => {
                        store.settings.remove(&target);
                        store.settings_errors.insert(target, message);
                    }
                }
                cx.notify();
            });
        });
        self.settings_tasks.insert(id.clone(), task);
    }

    /// Validates and queues a settings edit. Secret values stay out of the form.
    pub fn set_setting(
        &mut self,
        id: &ExtensionId,
        key: &str,
        value: SettingValueView,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(field) = self
            .settings
            .get_mut(id)
            .and_then(|view| view.fields.iter_mut().find(|field| field.key == key))
        else {
            return;
        };
        let change = if field.accepts(&value) {
            let Some(engine_value) = setting_value_engine(value.clone()) else {
                return;
            };
            if !matches!(field.kind, SettingKindView::Secret) {
                field.value = value;
            }
            extensions::SettingChange::Set(engine_value)
        } else if value == SettingValueView::Unset && !field.required {
            field.value = SettingValueView::Unset;
            extensions::SettingChange::Clear
        } else {
            return;
        };
        self.queue_settings_write(id, SettingsWrite::Setting(key.to_owned(), change), cx);
    }

    /// Adds a LAN host exception (#270); validation happens in the engine.
    pub fn add_lan_host(&mut self, id: &ExtensionId, host: &str, cx: &mut Context<'_, Self>) {
        let host = host.trim();
        if !host.is_empty() {
            self.queue_settings_write(id, SettingsWrite::AddHost(host.to_owned()), cx);
        }
    }

    /// Removes a LAN host exception (#270).
    pub fn remove_lan_host(&mut self, id: &ExtensionId, host: &str, cx: &mut Context<'_, Self>) {
        self.queue_settings_write(id, SettingsWrite::RemoveHost(host.to_owned()), cx);
    }

    fn queue_settings_write(
        &mut self,
        id: &ExtensionId,
        write: SettingsWrite,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(commands) = self.settings_commands.get_mut(id) {
            commands.pending.push_back(write);
            cx.notify();
            return;
        }
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };

        // Reload after the queue drains so an older read cannot replace newer edits.
        self.settings_tasks.remove(id);
        self.settings_errors.remove(id);
        let target = id.clone();
        let task = cx.spawn(async move |store, cx| {
            let mut next = Some(write);
            while let Some(write) = next {
                let result = call(cx, write.run(services.as_ref(), target.clone())).await;
                next = store
                    .update(cx, |store, cx| {
                        if let Err(error) = result {
                            store.settings_errors.insert(target.clone(), error);
                        }
                        let pending = store
                            .settings_commands
                            .get_mut(&target)
                            .and_then(|commands| commands.pending.pop_front());
                        if pending.is_none() {
                            store.settings_commands.remove(&target);
                            store.refresh_settings(&target, cx);
                        }
                        cx.notify();
                        pending
                    })
                    .ok()
                    .flatten();
            }
        });
        self.settings_commands.insert(
            id.clone(),
            SettingsWrites {
                pending: VecDeque::new(),
                _task: task,
            },
        );
        cx.notify();
    }
}

/// Converts a ui-state settings view back to `extensions::SettingsView`
/// (used by test fakes; screens never construct engine types).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn to_engine_settings(view: ExtensionSettingsView) -> extensions::SettingsView {
    let fields = view
        .fields
        .into_iter()
        .map(|field| {
            let state = match &field.kind {
                SettingKindView::Secret => {
                    if field.secret_set {
                        extensions::SettingState::SecretSet
                    } else {
                        extensions::SettingState::Unset
                    }
                }
                _ => match field.value.clone() {
                    SettingValueView::Unset => extensions::SettingState::Unset,
                    SettingValueView::Bool(b) => {
                        extensions::SettingState::Value(extensions::SettingValue::Bool(b))
                    }
                    SettingValueView::Number(n) => {
                        extensions::SettingState::Value(extensions::SettingValue::Number(n))
                    }
                    SettingValueView::Text(t) => {
                        extensions::SettingState::Value(extensions::SettingValue::Text(t))
                    }
                },
            };
            let kind = match field.kind {
                SettingKindView::Text { default } => extensions::SettingKind::Text { default },
                SettingKindView::Number {
                    min,
                    max,
                    integer,
                    default,
                } => extensions::SettingKind::Number {
                    min,
                    max,
                    integer,
                    default,
                },
                SettingKindView::Toggle { default } => extensions::SettingKind::Toggle { default },
                SettingKindView::Select { options, default } => extensions::SettingKind::Select {
                    options: options
                        .into_iter()
                        .map(|(value, label)| extensions::SelectOption { value, label })
                        .collect(),
                    default,
                },
                SettingKindView::Secret => extensions::SettingKind::Secret,
            };
            (
                extensions::SettingField {
                    key: field.key,
                    label: field.label,
                    description: field.description,
                    required: field.required,
                    kind,
                },
                state,
            )
        })
        .collect();
    extensions::SettingsView::new(fields, view.lan_hosts, view.needs_configuration)
}

fn async_unit<T: Send + 'static>(
    fut: BoxFuture<Result<T, EngineError>>,
) -> BoxFuture<Result<(), EngineError>> {
    Box::pin(async move {
        fut.await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration, time::SystemTime};

    use domain::{AppEvent, ExtensionFailure, ExtensionHealth, ExtensionId, FailureKind};
    use gpui_kit::{AppContext, TestAppContext};

    use super::{ExtensionNotice, ExtensionSummary, ExtensionsStore};
    use crate::{BadgeTone, bridge, events, test_support::ExtensionServices};

    /// Opens a store on `services` with the bridge running and waits for
    /// its first load. The runtime must outlive the test's bridge calls.
    fn loaded(
        cx: &mut TestAppContext,
        services: &ExtensionServices,
    ) -> (gpui_kit::Entity<ExtensionsStore>, tokio::runtime::Runtime) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .expect("a test runtime");
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));
        let store = cx.new(|_| ExtensionsStore::new(Arc::new(services.clone())));
        cx.update(|cx| store.update(cx, ExtensionsStore::refresh));
        settle(cx, &store, |store| !store.installed().is_empty());
        (store, runtime)
    }

    /// Runs the foreground until `done` holds, or gives up after 500 ms.
    fn settle(
        cx: &mut TestAppContext,
        store: &gpui_kit::Entity<ExtensionsStore>,
        done: impl Fn(&ExtensionsStore) -> bool,
    ) {
        for _ in 0..50 {
            cx.run_until_parked();
            if store.read_with(cx, |store, _| done(store)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Drives the foreground until `done` holds, with no wall-clock waits.
    fn wait_for(
        cx: &mut TestAppContext,
        store: &gpui_kit::Entity<ExtensionsStore>,
        done: impl Fn(&ExtensionsStore) -> bool,
    ) -> bool {
        for _ in 0..64 {
            cx.run_until_parked();
            if store.read_with(cx, |store, _| done(store)) {
                return true;
            }
        }
        false
    }

    /// A stand-in for a provider whose Luau loop never returns control: the
    /// call stays on Tokio until the bridge drops it. The drop signal makes
    /// cancellation observable without guessing at timeouts.
    async fn looping_extension(started: flume::Sender<()>, cancelled: flume::Sender<()>) {
        struct OnCancel(flume::Sender<()>);
        impl Drop for OnCancel {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let _on_cancel = OnCancel(cancelled);
        let _ = started.send(());
        loop {
            tokio::task::yield_now().await;
        }
    }

    /// Schedules unrelated foreground work on the executor's virtual clock.
    fn foreground_tick(cx: &mut TestAppContext, ticks: &Rc<Cell<usize>>) {
        let for_task = Rc::clone(ticks);
        cx.update(|cx| {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                cx.update(|_| for_task.set(for_task.get() + 1));
            })
            .detach();
        });
    }

    /// Sends the failure events through the pump and checks what the store
    /// and the badge show after each one.
    fn assert_failure_routing(
        cx: &mut TestAppContext,
        store: &gpui_kit::Entity<ExtensionsStore>,
        notices: &Rc<std::cell::RefCell<Vec<ExtensionNotice>>>,
        sender: &flume::Sender<AppEvent>,
        id: &ExtensionId,
    ) {
        let failing = ExtensionHealth::Failing(failure(FailureKind::CpuLimit));
        sender
            .send(AppEvent::ExtensionHealthChanged {
                id: id.clone(),
                health: failing.clone(),
                traceback: Some("broken-loop:1".to_owned()),
            })
            .expect("the pump is alive");
        assert!(wait_for(cx, store, |store| store
            .extension(id)
            .is_some_and(|row| row.health == failing)));
        let (health, traceback, badge) = store.read_with(cx, |store, _| {
            let row = store.extension(id);
            (
                row.map(|row| row.health.clone()),
                row.and_then(|row| row.traceback.clone()),
                store.badge(),
            )
        });
        assert_eq!(health, Some(failing));
        assert_eq!(traceback.as_deref(), Some("broken-loop:1"));
        assert_eq!(badge, (1, BadgeTone::Danger));

        // The third CPU kill disables the lane and raises the one-time toast.
        let strike = failure(FailureKind::CpuLimit);
        sender
            .send(AppEvent::ExtensionAutoDisabled {
                id: id.clone(),
                failure: strike.clone(),
            })
            .expect("the pump is alive");
        sender
            .send(AppEvent::ExtensionHealthChanged {
                id: id.clone(),
                health: ExtensionHealth::AutoDisabled(Some(strike.clone())),
                traceback: None,
            })
            .expect("the pump is alive");
        let disabled = ExtensionHealth::AutoDisabled(Some(strike));
        assert!(wait_for(cx, store, |store| store
            .extension(id)
            .is_some_and(|row| row.health == disabled)));
        assert_eq!(
            store.read_with(cx, |store, _| store.badge()),
            (1, BadgeTone::Danger)
        );
        assert!(notices.borrow().contains(&ExtensionNotice::AutoDisabled {
            id: id.clone(),
            name: "broken-loop".to_owned(),
            kind: FailureKind::CpuLimit,
        }));
    }

    fn summary(id: &str) -> ExtensionSummary {
        ExtensionSummary::new(ExtensionId::new(id), id, "1.0.0", "luau")
    }

    fn failure(kind: FailureKind) -> ExtensionFailure {
        ExtensionFailure::new(kind, "boom", SystemTime::UNIX_EPOCH)
    }

    fn badge(installed: Vec<ExtensionSummary>, offers: &[&str]) -> (u32, BadgeTone) {
        let mut store = ExtensionsStore::inert();
        store.installed = installed;
        store.offers = offers
            .iter()
            .map(|id| (ExtensionId::new(*id), "2.0.0".to_owned()))
            .collect();
        store.badge()
    }

    #[test]
    fn the_badge_counts_each_extension_needing_action_once() {
        let healthy = summary("healthy");
        let mut user_disabled = summary("user-disabled");
        user_disabled.enabled = false;
        let mut orphan = summary("orphan");
        orphan.removed_origin = Some("https://repo.test/index.json".to_owned());
        let mut configure = summary("configure");
        configure.needs_configuration = true;
        let mut failing = summary("failing");
        failing.health = ExtensionHealth::Failing(failure(FailureKind::WallTimeout));
        let mut auto_disabled = summary("auto-disabled");
        auto_disabled.health = ExtensionHealth::AutoDisabled(Some(failure(FailureKind::CpuLimit)));
        let mut both = summary("both");
        both.needs_configuration = true;
        both.health = ExtensionHealth::Failing(failure(FailureKind::RuntimeError));

        // A skipped or incompatible version is never in the engine's offer
        // list (#311), so it reaches the store as "no offer": the healthy
        // and orphan cases below.
        // (installed, offered ids, expected badge, case)
        let cases = [
            (
                vec![healthy.clone()],
                vec![],
                (0, BadgeTone::Accent),
                "healthy",
            ),
            (
                vec![user_disabled.clone()],
                vec![],
                (0, BadgeTone::Accent),
                "user-disabled alone",
            ),
            (
                vec![orphan.clone()],
                vec![],
                (0, BadgeTone::Accent),
                "orphan alone",
            ),
            (
                vec![healthy.clone()],
                vec!["healthy"],
                (1, BadgeTone::Accent),
                "pending offer",
            ),
            (
                vec![orphan],
                vec!["orphan"],
                (1, BadgeTone::Accent),
                "orphan with offer",
            ),
            (
                vec![configure.clone()],
                vec![],
                (1, BadgeTone::Accent),
                "needs configuration",
            ),
            (
                vec![failing.clone()],
                vec![],
                (1, BadgeTone::Danger),
                "failing",
            ),
            (
                vec![auto_disabled],
                vec![],
                (1, BadgeTone::Danger),
                "auto-disabled",
            ),
            (
                vec![both],
                vec!["both"],
                (1, BadgeTone::Danger),
                "several causes count once",
            ),
            (
                vec![healthy.clone()],
                vec!["gone"],
                (0, BadgeTone::Accent),
                "offer for a removed id",
            ),
            (
                vec![configure, failing, healthy, user_disabled],
                vec!["healthy"],
                (3, BadgeTone::Danger),
                "red when any counted one is failing",
            ),
        ];
        for (installed, offers, expected, case) in cases {
            assert_eq!(badge(installed, &offers), expected, "{case}");
        }
    }

    #[test]
    fn user_disabled_rows_are_excluded_from_the_badge() {
        for (health, offer, missing) in [
            (
                ExtensionHealth::Failing(failure(FailureKind::WallTimeout)),
                false,
                false,
            ),
            (ExtensionHealth::Healthy, true, false),
            (ExtensionHealth::Healthy, false, true),
            (
                ExtensionHealth::Failing(failure(FailureKind::WallTimeout)),
                true,
                true,
            ),
        ] {
            let mut row = summary("off");
            row.enabled = false;
            row.health = health;
            row.needs_configuration = missing;
            let offers = if offer { &["off"][..] } else { &[][..] };
            assert_eq!(badge(vec![row], offers), (0, BadgeTone::Accent));
        }
    }

    #[gpui_kit::test]
    fn a_health_event_updates_the_store_and_the_badge(cx: &mut TestAppContext) {
        let services = ExtensionServices::new(vec![summary("nyaa")]);
        let (store, _runtime) = loaded(cx, &services);
        assert_eq!(store.read_with(cx, |store, _| store.installed().len()), 1);
        assert_eq!(
            store.read_with(cx, |store, _| store.badge()),
            (0, BadgeTone::Accent)
        );

        let health = ExtensionHealth::Failing(failure(FailureKind::WallTimeout));
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.apply(
                    &AppEvent::ExtensionHealthChanged {
                        id: ExtensionId::new("nyaa"),
                        health: health.clone(),
                        traceback: None,
                    },
                    cx,
                );
            });
        });
        let (row, badge) = store.read_with(cx, |store, _| {
            (
                store.extension(&ExtensionId::new("nyaa")).cloned(),
                store.badge(),
            )
        });
        assert_eq!(row.map(|row| row.health), Some(health));
        assert_eq!(badge, (1, BadgeTone::Danger));
    }

    #[gpui_kit::test]
    fn an_update_count_event_reloads_the_offers(cx: &mut TestAppContext) {
        let services = ExtensionServices::new(vec![summary("nyaa")]);
        let (store, _runtime) = loaded(cx, &services);

        services.set_offers(vec![(ExtensionId::new("nyaa"), "1.1.0".to_owned())]);
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.apply(&AppEvent::ExtensionUpdatesChanged { pending: 1 }, cx);
            });
        });
        let nyaa = ExtensionId::new("nyaa");
        settle(cx, &store, |store| store.offer(&nyaa).is_some());
        let (offer, badge) = store.read_with(cx, |store, _| {
            (
                store.offer(&ExtensionId::new("nyaa")).map(str::to_owned),
                store.badge(),
            )
        });
        assert_eq!(offer.as_deref(), Some("1.1.0"));
        assert_eq!(badge, (1, BadgeTone::Accent));
    }

    #[test]
    fn an_unknown_id_resolves_to_no_extension() {
        let mut store = ExtensionsStore::inert();
        store.installed = vec![summary("nyaa")];
        assert!(store.extension(&ExtensionId::new("nyaa")).is_some());
        assert!(store.extension(&ExtensionId::new("gone")).is_none());
    }

    #[gpui_kit::test]
    fn a_health_event_mid_refresh_is_not_overwritten(cx: &mut gpui_kit::TestAppContext) {
        let services = ExtensionServices::new(vec![summary("nyaa")]);
        let (store, _runtime) = loaded(cx, &services);

        let mut updated = summary("nyaa");
        updated.version = "2.0.0".to_owned();
        services.set_installed(vec![updated]);
        let release = services.pause_next_installed();
        cx.update(|cx| store.update(cx, ExtensionsStore::refresh));
        cx.run_until_parked();
        let health = ExtensionHealth::Failing(failure(FailureKind::WallTimeout));
        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.apply(
                    &AppEvent::ExtensionHealthChanged {
                        id: ExtensionId::new("nyaa"),
                        health: health.clone(),
                        traceback: Some("boom".to_owned()),
                    },
                    cx,
                );
            });
        });
        release.send(()).expect("the refresh is waiting");
        settle(cx, &store, |store| store.health_during_load.is_none());

        let (h, tb, version) = store.read_with(cx, |store, _| {
            let row = store.extension(&ExtensionId::new("nyaa"));
            (
                row.map(|r| r.health.clone()),
                row.and_then(|r| r.traceback.clone()),
                row.map(|r| r.version.clone()),
            )
        });
        assert_eq!(
            version.as_deref(),
            Some("2.0.0"),
            "the snapshot still lands"
        );
        assert_eq!(h, Some(health), "the newer health wins");
        assert_eq!(
            tb,
            Some("boom".to_owned()),
            "traceback refreshes with health"
        );
    }

    #[gpui_kit::test]
    fn commanding_another_extension_keeps_the_first_mutation_alive(cx: &mut TestAppContext) {
        use crate::test_support::ExtensionCommand;

        let alpha = ExtensionId::new("alpha");
        let beta = ExtensionId::new("beta");
        let mut off = summary("beta");
        off.enabled = false;
        let services = ExtensionServices::new(vec![summary("alpha"), off]);
        let (store, _runtime) = loaded(cx, &services);
        let release = services.pause_next_disable();

        cx.update(|cx| store.update(cx, |store, cx| store.disable(&alpha, cx)));
        settle(cx, &store, |_| {
            services.calls() == [(ExtensionCommand::Disable, alpha.clone())]
        });
        assert_eq!(
            services.calls(),
            [(ExtensionCommand::Disable, alpha.clone())]
        );

        cx.update(|cx| store.update(cx, |store, cx| store.enable(&beta, cx)));
        settle(cx, &store, |store| {
            store.extension(&beta).is_some_and(|row| row.enabled)
        });
        assert!(
            store.read_with(cx, |store, _| {
                store.extension(&alpha).is_some_and(|row| row.enabled)
                    && store.extension(&beta).is_some_and(|row| row.enabled)
            }),
            "beta completed while alpha was paused"
        );

        release
            .send(())
            .expect("alpha's mutation was not cancelled");
        settle(cx, &store, |store| {
            store.extension(&alpha).is_some_and(|row| !row.enabled)
        });
        assert!(
            store.read_with(cx, |store, _| {
                store.extension(&alpha).is_some_and(|row| !row.enabled)
                    && store.extension(&beta).is_some_and(|row| row.enabled)
            }),
            "both lifecycle mutations committed"
        );
    }

    #[test]
    fn sorted_installed_puts_action_first_then_name() {
        let mut store = ExtensionsStore::inert();
        let zeta = summary("zeta");
        let alpha = summary("alpha");
        let mut failing = summary("failing");
        failing.health = ExtensionHealth::Failing(failure(FailureKind::RuntimeError));
        let mut configure = summary("configure");
        configure.needs_configuration = true;
        // update pending counts as action.
        let mut rest = summary("zzz");
        rest.enabled = true;
        store.installed = vec![zeta, rest, alpha, configure, failing];
        store
            .offers
            .insert(ExtensionId::new("offered"), "9".to_owned());
        store.installed.push(summary("offered"));

        let order: Vec<String> = store
            .sorted_installed()
            .iter()
            .map(|s| s.name.clone())
            .collect();
        // action rows first (alphabetical), then plain rows alphabetical.
        let first_plain = order.iter().position(|n| n == "alpha").unwrap();
        assert!(order.iter().position(|n| n == "failing").unwrap() < first_plain);
        assert!(order.iter().position(|n| n == "configure").unwrap() < first_plain);
        assert!(order.iter().position(|n| n == "offered").unwrap() < first_plain);
        // no-action rows sorted by name.
        let tail: Vec<String> = order.get(first_plain..).unwrap_or(&[]).to_vec();
        let mut sorted_tail = tail.clone();
        sorted_tail.sort_by_key(|s| s.to_lowercase());
        assert_eq!(tail, sorted_tail);
    }

    #[gpui_kit::test]
    fn disabling_an_extension_calls_disable_and_reloads(cx: &mut gpui_kit::TestAppContext) {
        let services = ExtensionServices::new(vec![summary("nyaa")]);
        let (store, _runtime) = loaded(cx, &services);

        cx.update(|cx| {
            store.update(cx, |store, cx| store.disable(&ExtensionId::new("nyaa"), cx));
        });
        settle(cx, &store, |store| {
            store.installed().first().is_some_and(|s| !s.enabled)
        });

        assert_eq!(
            services.calls(),
            vec![(
                crate::test_support::ExtensionCommand::Disable,
                ExtensionId::new("nyaa")
            )]
        );
        assert!(!store.read_with(cx, |store, _| {
            store.installed().first().is_none_or(|s| s.enabled)
        }));
    }

    #[gpui_kit::test]
    fn reenable_and_clear_error_and_remove_call_the_engine(cx: &mut gpui_kit::TestAppContext) {
        let services = ExtensionServices::new(vec![summary("nyaa")]);
        let (store, _runtime) = loaded(cx, &services);
        let id = ExtensionId::new("nyaa");

        cx.update(|cx| store.update(cx, |store, cx| store.reenable(&id, cx)));
        for _ in 0..50 {
            cx.run_until_parked();
            if services
                .calls()
                .contains(&(crate::test_support::ExtensionCommand::Reenable, id.clone()))
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            services
                .calls()
                .contains(&(crate::test_support::ExtensionCommand::Reenable, id.clone()))
        );

        cx.update(|cx| store.update(cx, |store, cx| store.clear_error(&id, cx)));
        for _ in 0..50 {
            cx.run_until_parked();
            if services.calls().contains(&(
                crate::test_support::ExtensionCommand::ClearError,
                id.clone(),
            )) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(services.calls().contains(&(
            crate::test_support::ExtensionCommand::ClearError,
            id.clone()
        )));

        cx.update(|cx| store.update(cx, |store, cx| store.remove(&id, cx)));
        settle(cx, &store, |store| store.installed().is_empty());
        assert!(
            services
                .calls()
                .contains(&(crate::test_support::ExtensionCommand::Uninstall, id))
        );
        assert!(store.read_with(cx, |store, _| store.installed().is_empty()));
    }

    #[gpui_kit::test]
    fn an_auto_disable_event_emits_a_notice(cx: &mut gpui_kit::TestAppContext) {
        let services = ExtensionServices::new(vec![summary("nyaa")]);
        let (store, _runtime) = loaded(cx, &services);

        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen2 = std::rc::Rc::clone(&seen);
        cx.update(|cx| {
            cx.subscribe(&store, move |_, notice: &ExtensionNotice, _| {
                seen2.borrow_mut().push(notice.clone());
            })
            .detach();
        });

        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.apply(
                    &AppEvent::ExtensionAutoDisabled {
                        id: ExtensionId::new("nyaa"),
                        failure: failure(FailureKind::CpuLimit),
                    },
                    cx,
                );
            });
        });
        cx.run_until_parked();
        let seen = seen.borrow();
        assert!(seen.contains(&ExtensionNotice::AutoDisabled {
            id: ExtensionId::new("nyaa"),
            name: "nyaa".to_owned(),
            kind: FailureKind::CpuLimit,
        }));
    }

    #[gpui_kit::test]
    fn a_looping_extension_keeps_the_foreground_running_and_cancels(cx: &mut TestAppContext) {
        // Two workers so the call's loop cannot starve another engine task;
        // the foreground executor is separate from both.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .build()
            .expect("a test runtime");
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let id = ExtensionId::new("broken-loop");
        let services = ExtensionServices::new(vec![summary("broken-loop")]);
        let store = cx.new(|_| ExtensionsStore::new(Arc::new(services)));
        // The row is seeded rather than loaded: this test covers event
        // routing, not `refresh()`, and needs no wall-clock waits on Tokio.
        cx.update(|cx| {
            store.update(cx, |store, _| {
                store.installed = vec![summary("broken-loop")];
            });
        });
        assert_eq!(
            store.read_with(cx, |store, _| store.badge()),
            (0, BadgeTone::Accent)
        );

        let notices = Rc::new(std::cell::RefCell::new(Vec::new()));
        let notices_for_store = Rc::clone(&notices);
        cx.update(|cx| {
            cx.subscribe(&store, move |_, notice: &ExtensionNotice, _| {
                notices_for_store.borrow_mut().push(notice.clone());
            })
            .detach();
        });

        let (sender, receiver) = events::channel();
        let pump_store = store.clone();
        let _pump = cx.update(|cx| {
            events::start_pump(cx, receiver, move |event, cx| {
                pump_store.update(cx, |store, cx| store.apply(&event, cx));
            })
        });

        // Unrelated foreground work, driven by the executor's virtual clock.
        let ticks = Rc::new(Cell::new(0_usize));
        foreground_tick(cx, &ticks);

        let (started_tx, started_rx) = flume::bounded(1);
        let (cancelled_tx, cancelled_rx) = flume::bounded(1);
        let call = cx.update(|cx| bridge::run(cx, looping_extension(started_tx, cancelled_tx)));
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the looping call reached Tokio");
        cx.run_until_parked();
        assert_eq!(ticks.get(), 0, "the virtual timer has not fired yet");

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(
            ticks.get(),
            1,
            "the foreground ran unrelated work while the call looped"
        );

        // The failure reaches the store through the foreground event pump.
        assert_failure_routing(cx, &store, &notices, &sender, &id);
        drop(sender);
        cx.run_until_parked();

        drop(call);
        cx.run_until_parked();
        cancelled_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("dropping the task cancelled the looping call");
    }
}
