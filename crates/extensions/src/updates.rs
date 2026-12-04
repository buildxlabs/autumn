//! Reviewed updates, skip, one-slot rollback and cross-origin replace
//! (#311, ADR 0013, #266 §2 and §4).
//!
//! What an extension author can expect:
//!
//! - Autumn checks each installed extension's own origin shortly after start,
//!   every 12 hours, and when the user asks: the repository it came from
//!   (matched by `id`), or the manifest URL it was installed from. An
//!   extension whose repository was removed is not checked.
//! - A version is offered only when it is strictly higher by `SemVer`
//!   precedence (`+build` metadata is ignored, so `1.0.0+2` is not newer than
//!   `1.0.0`). A higher version this Autumn can't run is shown as
//!   `<version> needs a newer Autumn` and never offered.
//! - Before the user sees an offer, its manifest and payload are fetched and
//!   validated like an install (size caps, schema, `sha256`).
//! - The user reviews the change before it applies: the version and `notes`,
//!   hosts added or widened (shown as a permission change) and removed,
//!   settings changes (new required keys, removed keys, type changes, secrets
//!   that will be cleared), and the old and new payload side by side.
//! - Applying keeps the previous version for one rollback, migrates settings
//!   by `(key, type)`, clears the extension's health, and restarts it. A
//!   failure leaves the old version installed and running.
//! - Skipping a version hides it until a newer one appears.

use std::{
    collections::{BTreeMap, HashSet},
    mem,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::{Duration, SystemTime},
};

use db::{Db, NewExtension, Rollback, Visibility};
use domain::ExtensionId;
use net::DeclaredHost;
use semver::Version;
use serde_json::Value;
use sha2::{Digest, Sha256};
use similar::{Algorithm, ChangeTag, TextDiff};

use crate::{
    manifest::{Manifest, ManifestError, Payload, SettingField, SettingKind},
    package::{PackageError, Packages},
    repository::{
        EntryProblem, MAX_MANIFEST_BYTES, PreparedInstall, Repositories, RepositoryError,
        check_entry, parse_index,
    },
    settings::{ExtensionSettings, SettingsError, needs_input},
};

/// How long after start the first update check runs.
pub const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// How often updates are checked after that.
pub const CHECK_INTERVAL: Duration = Duration::from_hours(12);

/// Why an update request failed. Each message names the extension or cause.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum UpdateError {
    /// No update or replace is pending for this extension.
    #[error("no update is pending for {0}")]
    NoOffer(ExtensionId),
    /// No earlier version is kept for this extension.
    #[error("{0} has no earlier version to roll back to")]
    NoRollback(ExtensionId),
    /// The rollback slot changed after confirmation was opened.
    #[error("the rollback version changed for {0}; review it again")]
    RollbackChanged(ExtensionId),
    /// The reviewed candidate no longer matches the current offer, or its
    /// repository is no longer eligible; the user must review it again.
    #[error("the offer changed for {0}; review it again")]
    OfferChanged(ExtensionId),
    /// Fetching or validating the candidate failed.
    #[error(transparent)]
    Repository(#[from] RepositoryError),
    /// The stored or candidate manifest breaks a rule.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// Migrating settings failed.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// The database failed; nothing was changed.
    #[error("{0}")]
    Package(String),
}

impl From<PackageError> for UpdateError {
    fn from(error: PackageError) -> Self {
        Self::Package(error.to_string())
    }
}

impl From<db::DbError> for UpdateError {
    fn from(error: db::DbError) -> Self {
        PackageError::from(error).into()
    }
}

/// Whether `candidate` is strictly newer than `installed`, ignoring `+build`.
#[must_use]
pub fn is_newer(installed: &Version, candidate: &Version) -> bool {
    candidate.cmp_precedence(installed).is_gt()
}

/// What one extension's update check found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UpdateState {
    /// The origin lists nothing newer.
    UpToDate,
    /// A newer, validated version is ready to review.
    Offered {
        /// The offered version.
        version: String,
    },
    /// A newer version exists, but this Autumn can't run it.
    Incompatible {
        /// That version.
        version: String,
        /// `<version> needs a newer Autumn`, or why it can't run.
        reason: String,
    },
    /// The user skipped this version.
    Skipped {
        /// The skipped version.
        version: String,
    },
    /// Its repository was removed, so it isn't checked.
    OriginRemoved,
    /// Its repository is hidden, so it isn't checked (#266's Shown policy).
    OriginHidden,
    /// The check failed, for example `could not fetch <url>: HTTP 404`.
    Failed(String),
}

/// One extension's update check.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpdateCheck {
    /// The extension.
    pub id: ExtensionId,
    /// Its installed version.
    pub installed: String,
    /// What the check found.
    pub state: UpdateState,
}

#[cfg(any(test, feature = "test-util"))]
impl UpdateCheck {
    /// Builds an [`UpdateCheck`] for UI and store tests.
    #[must_use]
    pub fn for_test(id: ExtensionId, installed: impl Into<String>, state: UpdateState) -> Self {
        Self {
            id,
            installed: installed.into(),
            state,
        }
    }
}

/// How the extension's declared hosts change.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct HostDiff {
    /// New hosts it may contact.
    pub added: Vec<String>,
    /// Hosts widened to a wildcard, as `(old, new)`: a permission change.
    pub widened: Vec<(String, String)>,
    /// Hosts it no longer contacts.
    pub removed: Vec<String>,
}

/// How the extension's settings schema changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SettingsDiff {
    /// New `required` keys with no default that the user must fill in.
    pub added_required: Vec<String>,
    /// Keys that go away, with their values.
    pub removed: Vec<String>,
    /// Keys whose type changes, so their values are cleared.
    pub retyped: Vec<String>,
    /// Secrets that will be deleted from the keychain.
    pub secrets_cleared: Vec<String>,
}

/// The opaque handle a review sheet passes back when the user confirms.
/// Applying or skipping checks it against the live offer, so a background
/// check that replaced the reviewed candidate cannot be applied by accident.
#[derive(Debug, Clone)]
pub struct ReviewedCandidate {
    id: ExtensionId,
    version: String,
    origin: String,
    digest: [u8; 32],
    replacement: Option<Arc<()>>,
}

impl PartialEq for ReviewedCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.version == other.version
            && self.origin == other.origin
            && self.digest == other.digest
            && match (&self.replacement, &other.replacement) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for ReviewedCandidate {}

impl ReviewedCandidate {
    /// The extension this candidate belongs to.
    #[must_use]
    pub fn id(&self) -> &ExtensionId {
        &self.id
    }

    /// The version shown in the review.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Whether this handle owns a staged cross-origin replacement.
    #[must_use]
    pub fn is_replacement(&self) -> bool {
        self.replacement.is_some()
    }

    /// Gives test services a replacement lifetime to observe.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn stage_for_test(&mut self) -> Weak<()> {
        let lease = Arc::new(());
        let observer = Arc::downgrade(&lease);
        self.replacement = Some(lease);
        observer
    }
}

/// A bounded payload diff, computed off the UI thread with the review.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PayloadDiff {
    /// A unified patch, empty when the payload was too large to diff.
    pub patch: String,
    /// Lines added by the candidate.
    pub additions: usize,
    /// Lines removed by the installed version.
    pub deletions: usize,
    /// Whether the payload exceeded the diff budget and the patch was skipped.
    pub too_large: bool,
}

/// What the user reviews before an update or replace applies.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpdateReview {
    /// The extension.
    pub id: ExtensionId,
    /// The new manifest's display name.
    pub name: String,
    /// The installed version.
    pub from_version: String,
    /// The version that would be installed.
    pub to_version: String,
    /// The new manifest's `api_version`.
    pub api_version: u32,
    /// The new manifest's `runtime`: `luau` or `declarative`.
    pub runtime: String,
    /// Where the offer or replacement was fetched from.
    pub origin_url: String,
    /// Display name of the repository carrying this offer, when known.
    pub repository: Option<String>,
    /// The new version's `notes`.
    pub notes: Option<String>,
    /// For a replace, the origin change as `(old, new)`.
    pub origin_change: Option<(String, String)>,
    /// The declared-host changes.
    pub hosts: HostDiff,
    /// The settings-schema changes.
    pub settings: SettingsDiff,
    /// The installed payload: Luau source, or the declarative definition as
    /// pretty JSON.
    pub old_payload: String,
    /// The new payload, in the same form.
    pub new_payload: String,
    /// The handle apply and skip must present at commit time.
    pub candidate: ReviewedCandidate,
    /// The bounded diff of the two payloads.
    pub diff: PayloadDiff,
}

#[cfg(any(test, feature = "test-util"))]
impl UpdateReview {
    /// Builds an [`UpdateReview`] with sensible defaults for tests.
    #[must_use]
    pub fn for_test(
        id: &ExtensionId,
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
            hosts: HostDiff::default(),
            settings: SettingsDiff::default(),
            old_payload: String::new(),
            new_payload: String::new(),
            candidate: ReviewedCandidate {
                id: id.clone(),
                version: to_version,
                origin: String::new(),
                digest: [0; 32],
                replacement: None,
            },
            diff: PayloadDiff::default(),
        }
    }
}

/// A validated candidate waiting for review.
#[derive(Debug, Clone)]
struct Offer {
    manifest: Manifest,
    origin: String,
    repository: Option<String>,
    digest: [u8; 32],
}

impl Offer {
    fn new(
        manifest: Manifest,
        origin: String,
        repository: Option<String>,
        fetched_payload_digest: Option<[u8; 32]>,
    ) -> Self {
        let mut digest = Sha256::new();
        // The complete canonical package includes the stored payload. Also
        // bind the exact download when parsing normalized its representation.
        digest.update(manifest.inline_json().as_bytes());
        if let Some(payload) = fetched_payload_digest {
            digest.update([0]);
            digest.update(payload);
        }
        let digest = digest.finalize().into();
        Self {
            manifest,
            origin,
            repository,
            digest,
        }
    }
}

#[derive(Debug)]
struct StagedReplacement {
    offer: Offer,
    lease: Weak<()>,
}

#[cfg(feature = "test-util")]
type PublicationGate = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// Update checks and the apply, skip and rollback pipeline.
///
/// Cloning is cheap and shares the pending offers.
#[derive(Debug, Clone)]
pub struct Updates {
    db: Db,
    repositories: Repositories,
    settings: ExtensionSettings,
    offers: Arc<Mutex<BTreeMap<ExtensionId, Offer>>>,
    // The review (or a confirmed write) owns the replacement's lease. A
    // dropped review also cancels preparation that finished during dismissal.
    replacements: Arc<Mutex<Vec<StagedReplacement>>>,
    // Guards writes and remembers repository invalidations across payload I/O.
    publication: Arc<tokio::sync::Mutex<BTreeMap<String, u64>>>,
    checking: Arc<tokio::sync::Mutex<()>>,
    #[cfg(feature = "test-util")]
    publication_gate: Arc<Mutex<Option<PublicationGate>>>,
}

impl Updates {
    /// Updates over the packages in `db`, fetched through `repositories`.
    #[must_use]
    pub fn new(db: Db, repositories: Repositories, settings: ExtensionSettings) -> Self {
        Self {
            db,
            repositories,
            settings,
            offers: Arc::default(),
            replacements: Arc::default(),
            publication: Arc::default(),
            checking: Arc::default(),
            #[cfg(feature = "test-util")]
            publication_gate: Arc::default(),
        }
    }

    /// Pauses the next prepared update immediately before its publication lock.
    #[cfg(feature = "test-util")]
    #[must_use]
    pub fn pause_next_publication(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (prepared, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        *self
            .publication_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((prepared, wait));
        (ready, release)
    }

    /// Checks every installed extension's origin now. Offers are kept in
    /// memory until applied, skipped or superseded.
    ///
    /// # Errors
    ///
    /// [`UpdateError::Package`] when the database fails; a failed fetch is
    /// that extension's [`UpdateState::Failed`].
    pub async fn check(&self, now: SystemTime) -> Result<Vec<UpdateCheck>, UpdateError> {
        let _check = self.checking.lock().await;
        let rows = self.db.repositories().list().await?;
        let shown: HashSet<&str> = rows
            .iter()
            .filter(|row| !row.hidden)
            .map(|row| row.url.as_str())
            .collect();
        let hidden: HashSet<&str> = rows
            .iter()
            .filter(|row| row.hidden)
            .map(|row| row.url.as_str())
            .collect();
        let installs = self.db.repositories().installs().await?;
        let mut checks = Vec::new();
        for package in Packages::new(&self.db).installed().await? {
            let id = package.manifest.id.clone();
            let installed = package.manifest.version.clone();
            let origin = package.origin_url.clone();
            let state = if shown.contains(origin.as_str()) {
                self.check_one(&package.manifest, &origin, Some(&origin), now)
                    .await
            } else if hidden.contains(origin.as_str()) {
                UpdateState::OriginHidden
            } else if installs.get(&id) == Some(&origin) {
                UpdateState::OriginRemoved
            } else {
                self.check_one(&package.manifest, &origin, None, now).await
            };
            if !matches!(state, UpdateState::Offered { .. }) {
                let _serial = self.publication.lock().await;
                self.lock().remove(&id);
            }
            checks.push(UpdateCheck {
                id,
                installed: installed.to_string(),
                state,
            });
        }
        Ok(checks)
    }

    /// The extensions with a pending update, with the offered
    /// version.
    #[must_use]
    pub fn pending(&self) -> Vec<(ExtensionId, String)> {
        self.lock()
            .iter()
            .map(|(id, offer)| (id.clone(), offer.manifest.version.to_string()))
            .collect()
    }

    /// The review of `id`'s pending ordinary update.
    ///
    /// # Errors
    ///
    /// [`UpdateError::NoOffer`], or a database or stored-manifest error.
    pub async fn review(&self, id: &ExtensionId) -> Result<UpdateReview, UpdateError> {
        let _serial = self.publication.lock().await;
        let offer = self
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| UpdateError::NoOffer(id.clone()))?;
        let (installed, origin) = self.installed(id).await?;
        Ok(review(&installed, &origin, &offer, None))
    }

    /// Stages a cross-origin replacement for review. It stays out of the
    /// ordinary offer queue until the user confirms it.
    ///
    /// # Errors
    ///
    /// Returns an error if the installed package cannot be read, the
    /// replacement manifest is invalid, or the replacement is no longer eligible.
    pub async fn offer_replace(
        &self,
        prepared: &PreparedInstall,
    ) -> Result<UpdateReview, UpdateError> {
        let _serial = self.publication.lock().await;
        let manifest = Manifest::parse(&prepared.manifest_json)?;
        let id = manifest.id.clone();
        let (installed, origin) = self.installed(&id).await?;
        let offer = Offer::new(
            manifest,
            prepared.summary.origin_url.clone(),
            prepared.repository.clone(),
            prepared.fetched_payload_digest,
        );
        if origin == offer.origin || !self.eligible(&offer).await? {
            return Err(UpdateError::OfferChanged(id));
        }
        let lease = Arc::new(());
        let reviewed = review(&installed, &origin, &offer, Some(Arc::clone(&lease)));
        let mut replacements = self.replace_lock();
        replacements.retain(|stage| stage.lease.strong_count() > 0);
        replacements.push(StagedReplacement {
            offer,
            lease: Arc::downgrade(&lease),
        });
        Ok(reviewed)
    }

    /// Removes a repository and invalidates its staged and ordinary offers.
    ///
    /// # Errors
    ///
    /// Returns the repository error if it could not be removed.
    pub async fn remove_repository(&self, url: &str) -> Result<(), RepositoryError> {
        let mut revisions = self.publication.lock().await;
        let url = self.repositories.normalize(url)?;
        self.repositories.remove(url.as_str()).await?;
        self.invalidate_repository(url.as_str(), &mut revisions);
        Ok(())
    }

    /// Changes repository visibility and invalidates its offers when hidden.
    ///
    /// # Errors
    ///
    /// Returns the repository error if visibility could not be changed.
    pub async fn set_repository_visibility(
        &self,
        url: &str,
        visibility: Visibility,
    ) -> Result<(), RepositoryError> {
        let mut revisions = self.publication.lock().await;
        let url = self.repositories.normalize(url)?;
        self.repositories
            .set_visibility(url.as_str(), visibility)
            .await?;
        if matches!(visibility, Visibility::Hidden) {
            self.invalidate_repository(url.as_str(), &mut revisions);
        }
        Ok(())
    }

    fn invalidate_repository(&self, url: &str, revisions: &mut BTreeMap<String, u64>) {
        let revision = revisions.entry(url.to_owned()).or_default();
        *revision = revision.wrapping_add(1);
        let keep = |offer: &Offer| offer.repository.as_deref() != Some(url) && offer.origin != url;
        self.lock().retain(|_, offer| keep(offer));
        self.replace_lock().retain(|stage| keep(&stage.offer));
    }

    /// Whether an offer's repository is still shown.
    async fn eligible(&self, offer: &Offer) -> Result<bool, UpdateError> {
        let Some(url) = offer.repository.as_deref() else {
            return Ok(true);
        };
        let Some(row) = self.db.repositories().get(url).await? else {
            return Ok(false);
        };
        Ok(!row.hidden)
    }

    fn candidate_matches(offer: &Offer, candidate: &ReviewedCandidate) -> bool {
        candidate.id == offer.manifest.id
            && candidate.version == offer.manifest.version.to_string()
            && candidate.origin == offer.origin
            && candidate.digest == offer.digest
    }

    /// Applies the reviewed offer: snapshots the old package for one rollback,
    /// writes the new one and its migrated settings in one transaction, then
    /// deletes cleared secrets. On failure nothing changes and the offer stays.
    ///
    /// After success the caller replaces the old actor and purges its search cache.
    ///
    /// # Errors
    ///
    /// [`UpdateError::OfferChanged`] when the live
    /// offer differs from `candidate` or its repository is gone, or the error
    /// that stopped the apply.
    pub async fn apply(
        &self,
        id: &ExtensionId,
        candidate: &ReviewedCandidate,
        now: SystemTime,
    ) -> Result<(), UpdateError> {
        let _serial = self.publication.lock().await;
        let offer = if let Some(lease) = &candidate.replacement {
            self.replace_lock()
                .iter()
                .find(|stage| stage.lease.ptr_eq(&Arc::downgrade(lease)))
                .map(|stage| stage.offer.clone())
        } else {
            self.lock().get(id).cloned()
        }
        .ok_or_else(|| UpdateError::OfferChanged(id.clone()))?;
        let (installed, installed_origin) = self.installed(id).await?;
        if !Self::candidate_matches(&offer, candidate)
            || candidate.is_replacement() == (installed_origin == offer.origin)
            || !self.eligible(&offer).await?
        {
            return Err(UpdateError::OfferChanged(id.clone()));
        }
        self.write(
            &installed.settings,
            &offer.manifest,
            &offer.origin,
            Rollback::Snapshot {
                repository: offer.repository.as_deref(),
            },
            now,
        )
        .await?;
        self.lock().remove(id);
        self.replace_lock()
            .retain(|stage| &stage.offer.manifest.id != id);
        Ok(())
    }

    /// Skips `id`'s reviewed version until a newer one appears.
    ///
    /// # Errors
    ///
    /// [`UpdateError::OfferChanged`] when the live
    /// offer differs from `candidate`, or a database error.
    pub async fn skip(
        &self,
        id: &ExtensionId,
        candidate: &ReviewedCandidate,
    ) -> Result<(), UpdateError> {
        let _serial = self.publication.lock().await;
        let offer = self
            .lock()
            .get(id)
            .cloned()
            .ok_or_else(|| UpdateError::OfferChanged(id.clone()))?;
        if candidate.is_replacement()
            || !Self::candidate_matches(&offer, candidate)
            || !self.eligible(&offer).await?
        {
            return Err(UpdateError::OfferChanged(id.clone()));
        }
        self.db
            .extension_updates()
            .skip(id, &offer.manifest.version.to_string())
            .await?;
        self.lock().remove(id);
        Ok(())
    }

    /// Restores the package the last update replaced, with no review, and
    /// migrates settings back. The repository-install marker is restored with
    /// the snapshot so a cross-origin rollback is still checked from there.
    ///
    /// # Errors
    ///
    /// [`UpdateError::NoRollback`] if the slot is empty, [`UpdateError::RollbackChanged`]
    /// if its version differs from the one confirmed, or the error that stopped it.
    pub async fn rollback(
        &self,
        id: &ExtensionId,
        expected_version: &str,
        now: SystemTime,
    ) -> Result<(), UpdateError> {
        let _serial = self.publication.lock().await;
        let slot = self
            .db
            .extension_updates()
            .rollback_slot(id)
            .await?
            .ok_or_else(|| UpdateError::NoRollback(id.clone()))?;
        if slot.version != expected_version {
            return Err(UpdateError::RollbackChanged(id.clone()));
        }
        let previous = Manifest::from_stored(&slot.manifest_json, &slot.payload)?;
        let (installed, _) = self.installed(id).await?;
        self.write(
            &installed.settings,
            &previous,
            &slot.origin_url,
            Rollback::Clear,
            now,
        )
        .await?;
        self.lock().remove(id);
        self.replace_lock()
            .retain(|stage| &stage.offer.manifest.id != id);
        Ok(())
    }

    /// Checks one extension against its origin.
    async fn check_one(
        &self,
        installed: &Manifest,
        origin: &str,
        repository: Option<&str>,
        now: SystemTime,
    ) -> UpdateState {
        match self.candidate(installed, origin, repository, now).await {
            Ok(state) => state,
            Err(error) => UpdateState::Failed(error.to_string()),
        }
    }

    async fn candidate(
        &self,
        installed: &Manifest,
        origin: &str,
        repository: Option<&str>,
        now: SystemTime,
    ) -> Result<UpdateState, UpdateError> {
        let id = &installed.id;
        let revision = self.publication.lock().await.get(origin).copied();
        let raw = if let Some(url) = repository {
            let summary = self.repositories.refresh(url, now).await?;
            let row = self.db.repositories().get(&summary.url).await?;
            let index = row
                .and_then(|row| row.index_json)
                .map(|text| parse_index(&text))
                .transpose()?;
            let Some(raw) = index.and_then(|index| {
                index
                    .entries
                    .into_iter()
                    .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
            }) else {
                return Ok(UpdateState::UpToDate);
            };
            raw
        } else {
            let url = self.repositories.normalize(origin)?;
            let body = self.repositories.fetch(&url, MAX_MANIFEST_BYTES).await?;
            serde_json::from_slice(&body).map_err(|error| ManifestError::Json(error.to_string()))?
        };
        let Some(version) = raw
            .get("version")
            .and_then(Value::as_str)
            .and_then(|version| Version::parse(version).ok())
        else {
            return Ok(UpdateState::Failed(
                "version: the origin lists no valid version".to_owned(),
            ));
        };
        if !is_newer(&installed.version, &version) {
            return Ok(UpdateState::UpToDate);
        }
        match check_entry(&raw) {
            Err(EntryProblem::Incompatible(_)) => {
                return Ok(UpdateState::Incompatible {
                    version: version.to_string(),
                    reason: format!("{version} needs a newer Autumn"),
                });
            }
            Err(EntryProblem::Invalid(reason)) => return Ok(UpdateState::Failed(reason)),
            Ok(_) => {}
        }
        if let Some(state) = self.skipped_state(id, &version).await? {
            return Ok(state);
        }
        let Value::Object(object) = raw else {
            return Ok(UpdateState::Failed("expected a manifest object".to_owned()));
        };
        let (object, fetched_payload_digest) = self.repositories.inline_payload(object).await?;
        let manifest = Manifest::parse(&Value::Object(object).to_string())?;
        let offer = Offer::new(
            manifest,
            origin.to_owned(),
            repository.map(str::to_owned),
            fetched_payload_digest,
        );
        #[cfg(feature = "test-util")]
        {
            let gate = self
                .publication_gate
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some((prepared, wait)) = gate {
                let _ = prepared.send(());
                let _ = wait.await;
            }
        }
        // Payload fetching can overlap Skip, Apply, hiding or removal. Validate
        // the current database state while holding the mutation lock.
        let revisions = self.publication.lock().await;
        if let Some(url) = repository {
            match self.db.repositories().get(url).await? {
                None => return Ok(UpdateState::OriginRemoved),
                Some(row) if row.hidden => return Ok(UpdateState::OriginHidden),
                Some(_) => {}
            }
        }
        if revisions.get(origin).copied() != revision {
            return Ok(UpdateState::UpToDate);
        }
        let Some(row) = self.db.extensions().get(id).await? else {
            return Ok(UpdateState::UpToDate);
        };
        if row.package.origin_url != origin || row.package.version != installed.version.to_string()
        {
            return Ok(UpdateState::UpToDate);
        }
        if let Some(state) = self.skipped_state(id, &version).await? {
            return Ok(state);
        }
        self.lock().insert(id.clone(), offer);
        Ok(UpdateState::Offered {
            version: version.to_string(),
        })
    }

    async fn skipped_state(
        &self,
        id: &ExtensionId,
        version: &Version,
    ) -> Result<Option<UpdateState>, UpdateError> {
        Ok(self
            .db
            .extension_updates()
            .skipped(id)
            .await?
            .and_then(|text| Version::parse(&text).ok())
            .filter(|skipped| !is_newer(skipped, version))
            .map(|skipped| UpdateState::Skipped {
                version: skipped.to_string(),
            }))
    }

    /// Writes `next` over the installed package with migrated settings, then
    /// deletes cleared secrets.
    async fn write(
        &self,
        current: &[SettingField],
        next: &Manifest,
        origin: &str,
        rollback: Rollback<'_>,
        now: SystemTime,
    ) -> Result<(), UpdateError> {
        let id = &next.id;
        let (rows, delete) = self
            .settings
            .migration_rows(id, current, &next.settings)
            .await?;
        let package = NewExtension {
            id: id.clone(),
            origin_url: origin.to_owned(),
            version: next.version.to_string(),
            kind: next.kind.as_str().to_owned(),
            runtime: next.payload.runtime().to_owned(),
            manifest_json: next.descriptor(),
            payload: next.payload.to_stored(),
        };
        self.db
            .extension_updates()
            .apply(&package, &rows, rollback, now)
            .await?;
        for key in delete {
            if let Err(error) = self.settings.delete_secret(id, &key).await {
                tracing::warn!(extension = %id, %error, "a cleared secret was not deleted from the keychain");
            }
        }
        Ok(())
    }

    async fn installed(&self, id: &ExtensionId) -> Result<(Manifest, String), UpdateError> {
        let row = self
            .db
            .extensions()
            .get(id)
            .await?
            .ok_or_else(|| PackageError::NotInstalled(id.clone()))?;
        let manifest = Manifest::from_stored(&row.package.manifest_json, &row.package.payload)?;
        Ok((manifest, row.package.origin_url))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<ExtensionId, Offer>> {
        self.offers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn replace_lock(&self) -> std::sync::MutexGuard<'_, Vec<StagedReplacement>> {
        self.replacements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn review(
    installed: &Manifest,
    origin: &str,
    offer: &Offer,
    replacement: Option<Arc<()>>,
) -> UpdateReview {
    let next = &offer.manifest;
    UpdateReview {
        id: next.id.clone(),
        name: next.name.clone(),
        from_version: installed.version.to_string(),
        to_version: next.version.to_string(),
        api_version: next.api_version,
        runtime: next.payload.runtime().to_owned(),
        origin_url: offer.origin.clone(),
        repository: offer.repository.clone(),
        notes: next.notes.clone(),
        origin_change: (offer.origin != origin).then(|| (origin.to_owned(), offer.origin.clone())),
        hosts: host_diff(
            &installed
                .hosts
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            &next
                .hosts
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
        ),
        settings: settings_diff(&installed.settings, &next.settings),
        old_payload: payload_text(&installed.payload),
        new_payload: payload_text(&next.payload),
        candidate: ReviewedCandidate {
            id: next.id.clone(),
            version: next.version.to_string(),
            origin: offer.origin.clone(),
            digest: offer.digest,
            replacement,
        },
        diff: payload_diff(
            &payload_text(&installed.payload),
            &payload_text(&next.payload),
        ),
    }
}

/// Payload lines beyond this budget get a count-only fallback instead of a
/// diff: even a linear pass over a 512 KiB payload stays bounded.
const MAX_DIFF_LINES: usize = 8_000;
/// Wall-clock budget for the similarity pass.
const DIFF_TIMEOUT: Duration = Duration::from_millis(100);

/// Builds a bounded unified patch. The caller runs this off the UI thread as
/// part of the review; a payload over the line budget reports the changed-line
/// count without allocating a diff matrix.
#[must_use]
pub fn payload_diff(old_text: &str, new_text: &str) -> PayloadDiff {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    if old_lines.len().saturating_add(new_lines.len()) > MAX_DIFF_LINES {
        let changed = old_lines
            .iter()
            .zip(new_lines.iter())
            .filter(|(old, new)| old != new)
            .count()
            .saturating_add(old_lines.len().abs_diff(new_lines.len()));
        return PayloadDiff {
            patch: String::new(),
            additions: changed,
            deletions: 0,
            too_large: true,
        };
    }
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old_text, new_text);
    let mut additions = 0_usize;
    let mut deletions = 0_usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => additions += 1,
            ChangeTag::Delete => deletions += 1,
            ChangeTag::Equal => {}
        }
    }
    let mut bytes = Vec::new();
    let _ = diff
        .unified_diff()
        .header("a/provider", "b/provider")
        .to_writer(&mut bytes);
    let patch = String::from_utf8_lossy(&bytes).into_owned();
    PayloadDiff {
        patch,
        additions,
        deletions,
        too_large: false,
    }
}

/// Whether host pattern `pattern` covers `host` (an exact host or another
/// pattern).
fn covers(pattern: &str, host: &str) -> bool {
    DeclaredHost::parse(pattern).is_ok_and(|declared| declared.covers(host))
}

/// Compares declared hosts: a new wildcard that covers an old host is a
/// widening, any other new host is added, and an old host nothing new covers
/// is removed.
#[must_use]
pub fn host_diff(old: &[String], new: &[String]) -> HostDiff {
    let mut diff = HostDiff::default();
    for host in new
        .iter()
        .filter(|host| !old.iter().any(|old| covers(old, host)))
    {
        let widened: Vec<&String> = old.iter().filter(|old| covers(host, old)).collect();
        if widened.is_empty() {
            diff.added.push(host.clone());
        } else {
            diff.widened
                .extend(widened.into_iter().map(|old| (old.clone(), host.clone())));
        }
    }
    diff.removed = old
        .iter()
        .filter(|old| !new.iter().any(|new| covers(new, old)))
        .cloned()
        .collect();
    diff
}

/// Compares settings schemas by `(key, type)`.
#[must_use]
pub fn settings_diff(old: &[SettingField], new: &[SettingField]) -> SettingsDiff {
    let mut diff = SettingsDiff::default();
    for field in new {
        match old.iter().find(|old| old.key == field.key) {
            None if needs_input(field) => diff.added_required.push(field.key.clone()),
            Some(old) if mem::discriminant(&old.kind) != mem::discriminant(&field.kind) => {
                diff.retyped.push(field.key.clone());
            }
            _ => {}
        }
    }
    for field in old {
        let next = new.iter().find(|new| new.key == field.key);
        if next.is_none() {
            diff.removed.push(field.key.clone());
        }
        let kept_secret = next.is_some_and(|next| matches!(next.kind, SettingKind::Secret));
        if matches!(field.kind, SettingKind::Secret) && !kept_secret {
            diff.secrets_cleared.push(field.key.clone());
        }
    }
    diff
}

fn payload_text(payload: &Payload) -> String {
    match payload {
        Payload::Luau(source) => source.clone(),
        Payload::Declarative(definition) => {
            serde_json::to_string_pretty(definition).unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests;
