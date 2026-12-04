//! Extension repositories, the Marketplace and installing from a URL
//! (#310, ADR 0013, #266 §1–3 and §5).
//!
//! What an extension author can expect:
//!
//! - A **repository** is one HTTPS URL serving a JSON index of at most 2 MiB:
//!
//!   ```json
//!   { "schema_version": 1, "name": "My repo", "website": "https://…",
//!     "description": "…", "extensions": [ { …manifest… }, … ] }
//!   ```
//!
//!   `schema_version` must be `1`; `name` is required; unknown fields are
//!   ignored. Each entry is a full manifest, with its payload inline or as an
//!   HTTPS `payload_url`.
//! - The index is cached for 15 minutes; the user can refresh it sooner. A
//!   failed refresh keeps the cached entries, shown as stale with the reason.
//! - One bad entry (a bad `id`, a missing field) is listed as invalid, and one
//!   this version can't run (an unsupported `api_version` or `type`, an unmet
//!   `min_app_version`) as incompatible. The rest of the repository still
//!   lists.
//! - Installing fetches a `payload_url` (HTTPS, at most 512 KiB) and inlines
//!   it. When the manifest has a `sha256`, the fetched payload must match it,
//!   or the install is refused. The manifest is then validated in full, and a
//!   Luau payload is loaded once (a chunk that raises, doesn't compile, or
//!   returns no `search` function is refused) or a declarative definition
//!   compiled once, so a broken package never reaches `autumn.db`.
//! - An extension with the same `id` from another origin is not installed;
//!   the user is asked to confirm a replace instead.
//! - Removing a repository keeps the extensions installed from it. They keep
//!   running and are shown as "Origin repository removed".
//!
//! Every index, manifest and payload URL must be HTTPS.

use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    sync::LazyLock,
    time::{Duration, SystemTime},
};

use db::{Db, RepositoryRow, Visibility};
use domain::ExtensionId;
use net::{DeclaredHost, ExtensionHosts, GuardedClient, Method, Request};
use semver::Version;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::{
    actor::{ExtensionHost, ProviderCode, ProviderSource},
    error::ExtensionError,
    manifest::{MAX_PAYLOAD_BYTES, Manifest, ManifestError, Payload, SettingField},
    package::{PackageError, Packages, Scheme},
    settings::SettingsSnapshot,
};

/// The only index `schema_version` this version reads.
pub const INDEX_SCHEMA_VERSION: u64 = 1;
/// The largest repository index, in bytes.
pub const MAX_INDEX_BYTES: u64 = 2 * 1024 * 1024;
/// The largest manifest fetched from a manifest URL, in bytes.
pub const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
/// How long a fetched index is used before the Marketplace fetches it again.
pub const INDEX_TTL: Duration = Duration::from_mins(15);

// Preserve per-host throttling with opaque, process-local identities.
static REPOSITORY_IDENTITIES: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// Why a repository or install request failed. Each message names the URL,
/// field or cause.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RepositoryError {
    /// The URL doesn't parse, or has a user name, password or no host.
    #[error("{url}: {reason}")]
    InvalidUrl {
        /// The URL as given.
        url: String,
        /// What is wrong with it.
        reason: String,
    },
    /// The URL is not HTTPS.
    #[error("{0}: only https URLs are allowed")]
    NotHttps(String),
    /// The repository is already added.
    #[error("{0} is already added")]
    Duplicate(String),
    /// No repository with this URL is added.
    #[error("no repository {0} is added")]
    UnknownRepository(String),
    /// Fetching failed: unreachable, timed out, over its size cap, or a
    /// non-2xx status.
    #[error("could not fetch {url}: {reason}")]
    Fetch {
        /// The URL fetched.
        url: String,
        /// Why, for example `HTTP 404` or the network error.
        reason: String,
    },
    /// The index is not JSON, not an object, or lacks `name` or `extensions`.
    #[error("the repository index is invalid: {0}")]
    BadIndex(String),
    /// The index uses another `schema_version`.
    #[error("schema_version {0} is not supported; this version of Autumn reads schema_version 1")]
    UnsupportedSchema(String),
    /// The repository's index has no entry with this id.
    #[error("{repository} has no extension with id {id}")]
    UnknownEntry {
        /// The repository URL.
        repository: String,
        /// The id asked for.
        id: String,
    },
    /// The manifest breaks a rule.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// The payload doesn't match the manifest's `sha256`.
    #[error("payload: sha256 is {found}, but the manifest says {expected}")]
    Sha256Mismatch {
        /// The manifest's `sha256`.
        expected: String,
        /// The actual payload's SHA-256.
        found: String,
    },
    /// The fetched payload is not UTF-8 Luau source or a JSON object.
    #[error("payload: {0}")]
    BadPayload(String),
    /// The Luau chunk failed to load, so the install was refused.
    #[error("the provider failed to load: {0}")]
    LoadFailed(ExtensionError),
    /// This exact extension is already installed from this origin; updates
    /// go through the update flow.
    #[error("{0} is already installed from this origin")]
    AlreadyInstalled(ExtensionId),
    /// The database or the stored package failed.
    #[error("{0}")]
    Package(String),
}

impl From<PackageError> for RepositoryError {
    fn from(error: PackageError) -> Self {
        Self::Package(error.to_string())
    }
}

impl From<db::DbError> for RepositoryError {
    fn from(error: db::DbError) -> Self {
        PackageError::from(error).into()
    }
}

/// One added repository, as the Repositories list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepositorySummary {
    /// The normalized index URL.
    pub url: String,
    /// The index's `name`, once a fetch succeeded.
    pub name: Option<String>,
    /// Whether its entries are hidden from the Marketplace.
    pub hidden: bool,
    /// When its most recent successful refresh completed, if known.
    pub refreshed_at: Option<SystemTime>,
    /// Why the last refresh failed; the cached entries are then stale.
    pub error: Option<String>,
    /// How many entries the cached index lists.
    pub entries: usize,
}

/// Why an index entry can't be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntryProblem {
    /// The manifest breaks a rule; the reason names the field.
    Invalid(String),
    /// This version of Autumn can't run it: an unsupported `api_version` or
    /// `type`, or an unmet `min_app_version`.
    Incompatible(String),
}

/// One Marketplace entry's state against what is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntryState {
    /// Not installed; it can be installed.
    Installable,
    /// Installed from this repository at `version`, the newest it lists.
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
        /// Where the installed one came from.
        origin: String,
    },
    /// It can't be installed.
    Unavailable(EntryProblem),
}

/// One extension a repository lists.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MarketplaceEntry {
    /// The repository's URL.
    pub repository: String,
    /// The repository's name.
    pub repository_name: Option<String>,
    /// The entry's `id`, when it has a readable one.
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
    /// Whether it can be installed.
    pub state: EntryState,
    /// Why the repository's last refresh failed, when the listing is stale.
    pub stale: Option<String>,
}

/// Where to install from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstallSource {
    /// An entry of an added repository.
    Entry {
        /// The repository's URL.
        repository: String,
        /// The entry's `id`.
        id: String,
    },
    /// A direct HTTPS manifest URL.
    ManifestUrl(String),
}

/// What the install confirmation shows.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct InstallSummary {
    /// The manifest slug.
    pub id: ExtensionId,
    /// The display name.
    pub name: String,
    /// The version.
    pub version: String,
    /// The author.
    pub author: String,
    /// Where it is installed from: the repository or manifest URL.
    pub origin_url: String,
    /// What the extension provides, such as `torrent-provider`.
    pub kind: String,
    /// `luau` or `declarative`.
    pub runtime: String,
    /// The hosts it may contact.
    pub hosts: Vec<String>,
    /// Its settings; `secret` fields have [`crate::SettingKind::Secret`].
    pub settings: Vec<SettingField>,
}

/// A validated, loaded package waiting for the user's confirmation.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedInstall {
    /// What to show before installing.
    pub summary: InstallSummary,
    pub(crate) manifest_json: String,
    pub(crate) repository: Option<String>,
    pub(crate) fetched_payload_digest: Option<[u8; 32]>,
}

#[cfg(any(test, feature = "test-util"))]
impl PreparedInstall {
    /// Builds a prepared install for UI and state test fakes.
    #[must_use]
    pub fn for_test(
        summary: InstallSummary,
        manifest_json: String,
        repository: Option<String>,
    ) -> Self {
        Self {
            summary,
            manifest_json,
            repository,
            fetched_payload_digest: None,
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl RepositorySummary {
    /// Builds a repository summary for UI and state test fakes.
    #[must_use]
    pub fn for_test(
        url: String,
        name: Option<String>,
        visibility: Visibility,
        refreshed_at: Option<SystemTime>,
        error: Option<String>,
        entries: usize,
    ) -> Self {
        Self {
            url,
            name,
            hidden: matches!(visibility, Visibility::Hidden),
            refreshed_at,
            error,
            entries,
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl MarketplaceEntry {
    /// Builds a Marketplace entry for UI and state test fakes.
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "test constructor mirrors all public fields"
    )]
    pub fn for_test(
        repository: String,
        repository_name: Option<String>,
        id: Option<String>,
        name: Option<String>,
        version: Option<String>,
        author: Option<String>,
        description: Option<String>,
        runtime: Option<String>,
        state: EntryState,
        stale_reason: Option<String>,
    ) -> Self {
        Self {
            repository,
            repository_name,
            id,
            name,
            version,
            author,
            description,
            runtime,
            state,
            stale: stale_reason,
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl InstallSummary {
    /// Builds an install summary for UI and state test fakes.
    #[must_use]
    #[expect(
        clippy::too_many_arguments,
        reason = "test constructor mirrors all public fields"
    )]
    pub fn for_test(
        id: ExtensionId,
        name: String,
        version: String,
        author: String,
        origin_url: String,
        kind: String,
        runtime: String,
        hosts: Vec<String>,
        settings: Vec<SettingField>,
    ) -> Self {
        Self {
            id,
            name,
            version,
            author,
            origin_url,
            kind,
            runtime,
            hosts,
            settings,
        }
    }
}

/// Normalizes an HTTPS repository or manifest URL for test fakes.
///
/// # Errors
///
/// Returns [`RepositoryError::InvalidUrl`] or [`RepositoryError::NotHttps`].
#[cfg(any(test, feature = "test-util"))]
pub fn normalize_https_url(input: &str) -> Result<String, RepositoryError> {
    normalize_url(input.trim(), Scheme::HttpsOnly).map(String::from)
}

/// What preparing an install found.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum InstallOutcome {
    /// Ready to install once confirmed.
    Ready(PreparedInstall),
    /// An extension with this id is installed from another origin; the
    /// update flow replaces it once the user confirms.
    NeedsReplace {
        /// The package that would replace it.
        prepared: PreparedInstall,
        /// The installed one's origin.
        installed_origin: String,
    },
}

/// Where an installed extension came from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Origin {
    /// A direct manifest URL, or a repository still added.
    Current,
    /// A repository the user removed. It still runs, and skips update checks
    /// until the URL is added again.
    RepositoryRemoved(String),
}

/// One readable index.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Index {
    pub(crate) name: String,
    pub(crate) entries: Vec<Value>,
}

/// The repositories in `autumn.db`, fetched through the guarded client.
#[derive(Debug, Clone)]
pub struct Repositories {
    db: Db,
    http: GuardedClient,
    scheme: Scheme,
}

impl Repositories {
    /// Repositories stored in `db`, fetched through `http`.
    #[must_use]
    pub fn new(db: Db, http: GuardedClient) -> Self {
        Self {
            db,
            http,
            scheme: Scheme::HttpsOnly,
        }
    }

    /// Accepts `http://` URLs too, for loopback test fixtures only.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn allow_http(mut self) -> Self {
        self.scheme = Scheme::AllowHttp;
        self
    }

    /// Adds the repository at `url` and fetches its index. A failed fetch is
    /// recorded on the repository, not returned.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::InvalidUrl`], [`RepositoryError::NotHttps`],
    /// [`RepositoryError::Duplicate`] when its normalized URL is already
    /// added, or [`RepositoryError::Package`] when the database fails.
    pub async fn add(
        &self,
        url: &str,
        now: SystemTime,
    ) -> Result<RepositorySummary, RepositoryError> {
        let url = self.normalize(url)?;
        if !self.db.repositories().add(url.as_str(), now).await? {
            return Err(RepositoryError::Duplicate(url.into()));
        }
        self.refresh(url.as_str(), now).await
    }

    /// Fetches the index again now. A failure keeps the cached entries and
    /// is recorded as the repository's error.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::UnknownRepository`], a URL error, or
    /// [`RepositoryError::Package`].
    pub async fn refresh(
        &self,
        url: &str,
        now: SystemTime,
    ) -> Result<RepositorySummary, RepositoryError> {
        let url = self.known(url).await?;
        let fetched = self.fetch(&url, MAX_INDEX_BYTES).await.and_then(|body| {
            let text = String::from_utf8(body)
                .map_err(|_| RepositoryError::BadIndex("not UTF-8 text".to_owned()))?;
            let index = parse_index(&text)?;
            Ok((index, text))
        });
        let repositories = self.db.repositories();
        match fetched {
            Ok((index, text)) => {
                repositories
                    .store_index(url.as_str(), &index.name, &text, now)
                    .await?;
            }
            Err(error) => {
                let category = match error {
                    RepositoryError::BadIndex(_) => "invalid_index",
                    RepositoryError::UnsupportedSchema(_) => "unsupported_schema",
                    _ => "fetch",
                };
                tracing::warn!(category, "the repository refresh failed");
                repositories
                    .store_error(url.as_str(), &error.to_string(), now)
                    .await?;
            }
        }
        let row = repositories
            .get(url.as_str())
            .await?
            .ok_or_else(|| RepositoryError::UnknownRepository(url.to_string()))?;
        Ok(summary(&row))
    }

    /// Removes the repository and its cached entries. Extensions installed
    /// from it stay installed and runnable.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::UnknownRepository`], a URL error, or
    /// [`RepositoryError::Package`].
    pub async fn remove(&self, url: &str) -> Result<(), RepositoryError> {
        let url = self.known(url).await?;
        self.db.repositories().remove(url.as_str()).await?;
        Ok(())
    }

    /// Shows or hides the repository's entries in the Marketplace.
    ///
    /// # Errors
    ///
    /// As [`Self::remove`].
    pub async fn set_visibility(
        &self,
        url: &str,
        visibility: Visibility,
    ) -> Result<(), RepositoryError> {
        let url = self.known(url).await?;
        self.db
            .repositories()
            .set_hidden(url.as_str(), visibility)
            .await?;
        Ok(())
    }

    /// Every added repository, by URL.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Package`] when the database fails.
    pub async fn list(&self) -> Result<Vec<RepositorySummary>, RepositoryError> {
        Ok(self
            .db
            .repositories()
            .list()
            .await?
            .iter()
            .map(summary)
            .collect())
    }

    /// Every entry of the shown repositories, with its state. A repository
    /// last refreshed over 15 minutes ago is refreshed first.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Package`] when the database fails.
    pub async fn marketplace(
        &self,
        now: SystemTime,
    ) -> Result<Vec<MarketplaceEntry>, RepositoryError> {
        let installed: HashMap<ExtensionId, (Version, String)> = Packages::new(&self.db)
            .installed()
            .await?
            .into_iter()
            .map(|package| {
                (
                    package.manifest.id,
                    (package.manifest.version, package.origin_url),
                )
            })
            .collect();
        let mut entries = Vec::new();
        for row in self.db.repositories().list().await? {
            if row.hidden {
                continue;
            }
            let expired = row
                .last_attempted_at
                .is_none_or(|at| now.duration_since(at).unwrap_or_default() >= INDEX_TTL);
            let row = if expired {
                self.refresh(&row.url, now).await?;
                self.db.repositories().get(&row.url).await?.unwrap_or(row)
            } else {
                row
            };
            let Some(index) = row
                .index_json
                .as_deref()
                .and_then(|text| parse_index(text).ok())
            else {
                continue;
            };
            for raw in &index.entries {
                entries.push(entry(&row, raw, &installed));
            }
        }
        Ok(entries)
    }

    /// Fetches and checks a package without installing it: inlines a
    /// `payload_url`, checks `sha256`, validates the manifest and loads a
    /// Luau chunk once with provider networking disabled.
    ///
    /// # Errors
    ///
    /// - A URL or fetch error for the manifest or payload URL.
    /// - [`RepositoryError::UnknownRepository`] or
    ///   [`RepositoryError::UnknownEntry`] for a repository entry.
    /// - [`RepositoryError::Sha256Mismatch`] or
    ///   [`RepositoryError::BadPayload`] for the payload.
    /// - [`RepositoryError::Manifest`] when the manifest breaks a rule.
    /// - [`RepositoryError::LoadFailed`] when the chunk doesn't load.
    /// - [`RepositoryError::AlreadyInstalled`] when this id is installed from
    ///   this origin.
    pub async fn prepare(&self, source: InstallSource) -> Result<InstallOutcome, RepositoryError> {
        let (raw, origin, repository) = match source {
            InstallSource::Entry { repository, id } => {
                let url = self.known(&repository).await?;
                let row = self
                    .db
                    .repositories()
                    .get(url.as_str())
                    .await?
                    .ok_or_else(|| RepositoryError::UnknownRepository(url.to_string()))?;
                let index = row
                    .index_json
                    .as_deref()
                    .map(parse_index)
                    .transpose()?
                    .ok_or_else(|| {
                        RepositoryError::BadIndex("the index has not been fetched yet".to_owned())
                    })?;
                let raw = index
                    .entries
                    .into_iter()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
                    .ok_or_else(|| RepositoryError::UnknownEntry {
                        repository: url.to_string(),
                        id,
                    })?;
                (raw, url.to_string(), Some(url.to_string()))
            }
            InstallSource::ManifestUrl(url) => {
                let url = self.normalize(&url)?;
                let body = self.fetch(&url, MAX_MANIFEST_BYTES).await?;
                let raw = serde_json::from_slice(&body)
                    .map_err(|error| ManifestError::Json(error.to_string()))?;
                (raw, url.to_string(), None)
            }
        };
        let Value::Object(object) = raw else {
            return Err(ManifestError::Json("expected an object".to_owned()).into());
        };
        let (object, fetched_payload_digest) = self.inline_payload(object).await?;
        let manifest_json = Value::Object(object).to_string();
        let manifest = Manifest::parse(&manifest_json)?;
        let code = match &manifest.payload {
            Payload::Luau(source) => ProviderCode::Luau(source.clone()),
            Payload::Declarative(definition) => ProviderCode::Declarative {
                definition: definition.clone(),
                settings: manifest.setting_keys(),
            },
        };
        let provider = ProviderSource {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.to_string(),
            source: code,
            hosts: manifest.hosts.clone(),
        };
        ExtensionHost::check_load(
            provider,
            &self.http,
            SettingsSnapshot::defaults(&manifest.settings),
        )
        .await
        .map_err(RepositoryError::LoadFailed)?;
        let prepared = PreparedInstall {
            summary: InstallSummary {
                id: manifest.id.clone(),
                name: manifest.name.clone(),
                version: manifest.version.to_string(),
                author: manifest.author.clone(),
                origin_url: origin.clone(),
                kind: manifest.kind.as_str().to_owned(),
                runtime: manifest.payload.runtime().to_owned(),
                hosts: manifest.hosts.iter().map(ToString::to_string).collect(),
                settings: manifest.settings.clone(),
            },
            manifest_json,
            repository,
            fetched_payload_digest,
        };
        match self.db.extensions().get(&manifest.id).await? {
            None => Ok(InstallOutcome::Ready(prepared)),
            Some(row) if row.package.origin_url == origin => {
                Err(RepositoryError::AlreadyInstalled(manifest.id))
            }
            Some(row) => Ok(InstallOutcome::NeedsReplace {
                prepared,
                installed_origin: row.package.origin_url,
            }),
        }
    }

    /// Installs a prepared package, enabled, with its `origin_url`.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Package`] when the id was taken meanwhile or the
    /// database fails.
    pub async fn commit(
        &self,
        prepared: &PreparedInstall,
        now: SystemTime,
    ) -> Result<Manifest, RepositoryError> {
        let manifest = Packages::new(&self.db)
            .install_from(
                &prepared.manifest_json,
                &prepared.summary.origin_url,
                now,
                self.scheme,
            )
            .await?;
        if let Some(repository) = &prepared.repository {
            self.db
                .repositories()
                .record_install(&manifest.id, repository)
                .await?;
        } else {
            self.db.repositories().forget_install(&manifest.id).await?;
        }
        Ok(manifest)
    }

    /// Where each installed extension came from, for those whose repository
    /// was removed.
    ///
    /// # Errors
    ///
    /// [`RepositoryError::Package`] when the database fails.
    pub async fn origins(&self) -> Result<HashMap<ExtensionId, Origin>, RepositoryError> {
        let added: Vec<String> = self
            .db
            .repositories()
            .list()
            .await?
            .into_iter()
            .map(|row| row.url)
            .collect();
        Ok(self
            .db
            .repositories()
            .installs()
            .await?
            .into_iter()
            .map(|(id, url)| {
                let origin = if added.contains(&url) {
                    Origin::Current
                } else {
                    Origin::RepositoryRemoved(url)
                };
                (id, origin)
            })
            .collect())
    }

    /// Fills in `payload` or `declarative` from `payload_url`, checking
    /// `sha256` when present and returning the digest of the fetched bytes.
    pub(crate) async fn inline_payload(
        &self,
        mut object: Map<String, Value>,
    ) -> Result<(Map<String, Value>, Option<[u8; 32]>), RepositoryError> {
        if let Some(Value::String(source)) = object.get("payload") {
            verify_digest(&object, source.as_bytes())?;
            return Ok((object, None));
        }
        if let Some(definition) = object.get("declarative") {
            if object.contains_key("sha256") {
                let mut definition = definition.clone();
                definition.sort_all_objects();
                verify_digest(&object, definition.to_string().as_bytes())?;
            }
            return Ok((object, None));
        }
        if object.contains_key("payload") {
            return Ok((object, None)); // The manifest parser reports the invalid type.
        }
        let Some(url) = object.get("payload_url").and_then(Value::as_str) else {
            return Ok((object, None));
        };
        let url = self.normalize(url)?;
        let max = u64::try_from(MAX_PAYLOAD_BYTES).unwrap_or(u64::MAX);
        let body = self.fetch(&url, max).await?;
        verify_digest(&object, &body)?;
        let digest = Sha256::digest(&body);
        let declarative = object.get("runtime").and_then(Value::as_str) == Some("declarative");
        let (key, payload) = if declarative {
            let definition: Value = serde_json::from_slice(&body)
                .map_err(|error| RepositoryError::BadPayload(error.to_string()))?;
            ("declarative", definition)
        } else {
            let source = String::from_utf8(body)
                .map_err(|_| RepositoryError::BadPayload("not UTF-8 text".to_owned()))?;
            ("payload", Value::String(source))
        };
        object.insert(key.to_owned(), payload);
        if self.scheme == Scheme::AllowHttp {
            // Manifests require an https payload_url; a loopback fixture's
            // is http, and it has done its job once inlined.
            object.remove("payload_url");
        }
        Ok((object, Some(digest.into())))
    }

    /// Normalizes `url`: lowercase scheme and host, no default port, no
    /// fragment, no trailing slash. A user name or password is refused.
    pub(crate) fn normalize(&self, url: &str) -> Result<Url, RepositoryError> {
        normalize_url(url.trim(), self.scheme)
    }

    /// The normalized URL of an added repository.
    async fn known(&self, url: &str) -> Result<Url, RepositoryError> {
        let url = self.normalize(url)?;
        if self.db.repositories().get(url.as_str()).await?.is_none() {
            return Err(RepositoryError::UnknownRepository(url.into()));
        }
        Ok(url)
    }

    /// One GET through the guarded client, held to `url`'s own host.
    pub(crate) async fn fetch(
        &self,
        url: &Url,
        max_bytes: u64,
    ) -> Result<Vec<u8>, RepositoryError> {
        let fail = |reason: String| RepositoryError::Fetch {
            url: url.to_string(),
            reason,
        };
        let host = url
            .host_str()
            .ok_or_else(|| fail("the URL has no host".to_owned()))?;
        let declared = DeclaredHost::parse(host).map_err(|error| fail(error.to_string()))?;
        let identity = REPOSITORY_IDENTITIES.hash_one(host);
        let hosts = ExtensionHosts::new(format!("repository:{identity:016x}"), vec![declared]);
        let request = Request::new(Method::Get, url.as_str()).max_response_bytes(max_bytes);
        let response = self
            .http
            .send(&hosts, request)
            .await
            .map_err(|error| fail(error.to_string()))?;
        if !response.is_success() {
            return Err(fail(format!("HTTP {}", response.status())));
        }
        response
            .bytes()
            .await
            .map_err(|error| fail(error.to_string()))
    }
}

/// Checks a digest against the bytes used by the package. Inline Luau uses the
/// decoded string's UTF-8 bytes. Inline declarative definitions use compact
/// UTF-8 JSON with object keys sorted by name and `serde_json` number encoding.
/// External payloads use the response body bytes before decoding.
fn verify_digest(object: &Map<String, Value>, bytes: &[u8]) -> Result<(), RepositoryError> {
    if let Some(expected) = object.get("sha256").and_then(Value::as_str) {
        let found = hex(&Sha256::digest(bytes));
        if !found.eq_ignore_ascii_case(expected) {
            return Err(RepositoryError::Sha256Mismatch {
                expected: expected.to_owned(),
                found,
            });
        }
    }
    Ok(())
}

/// Normalizes a repository, manifest or payload URL.
fn normalize_url(input: &str, scheme: Scheme) -> Result<Url, RepositoryError> {
    let invalid = |reason: &str| RepositoryError::InvalidUrl {
        url: input.to_owned(),
        reason: reason.to_owned(),
    };
    let mut url = Url::parse(input).map_err(|error| invalid(&error.to_string()))?;
    let allowed =
        url.scheme() == "https" || (scheme == Scheme::AllowHttp && url.scheme() == "http");
    if !allowed {
        return Err(RepositoryError::NotHttps(input.to_owned()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("must not contain a user name or password"));
    }
    if url.host_str().is_none() {
        return Err(invalid("has no host"));
    }
    url.set_fragment(None);
    let path = url.path().to_owned();
    if path.len() > 1 && path.ends_with('/') {
        url.set_path(path.trim_end_matches('/'));
    }
    Ok(url)
}

/// Parses an index envelope; entries are checked one by one later.
pub(crate) fn parse_index(text: &str) -> Result<Index, RepositoryError> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| RepositoryError::BadIndex(error.to_string()))?;
    let Value::Object(mut object) = value else {
        return Err(RepositoryError::BadIndex(
            "expected a JSON object".to_owned(),
        ));
    };
    match object.get("schema_version") {
        Some(Value::Number(version)) if version.as_u64() == Some(INDEX_SCHEMA_VERSION) => {}
        Some(other) => return Err(RepositoryError::UnsupportedSchema(other.to_string())),
        None => {
            return Err(RepositoryError::BadIndex(
                "schema_version: missing; use 1".to_owned(),
            ));
        }
    }
    let name = match object.get("name") {
        Some(Value::String(name)) if !name.trim().is_empty() => name.trim().to_owned(),
        _ => {
            return Err(RepositoryError::BadIndex(
                "name: expected a non-empty string".to_owned(),
            ));
        }
    };
    let Some(Value::Array(entries)) = object.remove("extensions") else {
        return Err(RepositoryError::BadIndex(
            "extensions: expected an array of manifests".to_owned(),
        ));
    };
    Ok(Index { name, entries })
}

/// One entry's Marketplace row.
fn entry(
    row: &RepositoryRow,
    raw: &Value,
    installed: &HashMap<ExtensionId, (Version, String)>,
) -> MarketplaceEntry {
    let text = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
    let state = match check_entry(raw) {
        Err(problem) => EntryState::Unavailable(problem),
        Ok(manifest) => match installed.get(&manifest.id) {
            None => EntryState::Installable,
            Some((version, origin)) if *origin == row.url => {
                if manifest.version.cmp_precedence(version).is_gt() {
                    EntryState::UpdateAvailable {
                        installed: version.to_string(),
                    }
                } else {
                    EntryState::Installed {
                        version: version.to_string(),
                    }
                }
            }
            Some((_, origin)) => EntryState::OtherOrigin {
                origin: origin.clone(),
            },
        },
    };
    MarketplaceEntry {
        repository: row.url.clone(),
        repository_name: row.name.clone(),
        id: text("id"),
        name: text("name"),
        version: text("version"),
        author: text("author"),
        description: text("description"),
        runtime: text("runtime"),
        state,
        stale: row.last_error.clone(),
    }
}

/// Validates an index entry. A `payload_url`-only entry is checked with a
/// stand-in payload, since its payload is fetched only on install.
pub(crate) fn check_entry(raw: &Value) -> Result<Manifest, EntryProblem> {
    let mut raw = raw.clone();
    if let Value::Object(object) = &mut raw
        && object.contains_key("payload_url")
        && !object.contains_key("payload")
        && !object.contains_key("declarative")
    {
        match object.get("runtime").and_then(Value::as_str) {
            Some("declarative") => {
                object.insert("declarative".to_owned(), Value::Object(Map::new()));
            }
            _ => {
                object.insert("payload".to_owned(), Value::String("return {}".to_owned()));
            }
        }
    }
    Manifest::parse(&raw.to_string()).map_err(|error| match &error {
        ManifestError::UnsupportedApiVersion { .. } | ManifestError::AppTooOld { .. } => {
            EntryProblem::Incompatible(error.to_string())
        }
        ManifestError::Invalid { field, .. } if field == "type" => {
            EntryProblem::Incompatible(error.to_string())
        }
        _ => EntryProblem::Invalid(error.to_string()),
    })
}

fn summary(row: &RepositoryRow) -> RepositorySummary {
    let entries = row
        .index_json
        .as_deref()
        .and_then(|text| parse_index(text).ok())
        .map_or(0, |index| index.entries.len());
    RepositorySummary {
        url: row.url.clone(),
        name: row.name.clone(),
        hidden: row.hidden,
        refreshed_at: row.refreshed_at,
        error: row.last_error.clone(),
        entries,
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

#[cfg(test)]
mod tests;
