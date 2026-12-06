//! Installed torrent-provider extensions as release-search lanes, their
//! lifecycle and their health (#304, #306, ADR 0011, ADR 0012, ADR 0014).
//!
//! The engine builds an [`ExtensionHost`] from the runnable rows in
//! `autumn.db` when it starts, and [`ExtensionLanes`] hands it to `search` as
//! the provider set. Enabling, disabling, re-enabling or uninstalling an
//! extension rebuilds the host from the database, stops the changed
//! extension's actor and purges its cached search rows, so a disabled
//! extension's rows never come back within the 60 s cache window.
//!
//! Every finished provider call is recorded in the extension's health. A
//! health change is published as [`AppEvent::ExtensionHealthChanged`]; the
//! third CPU or memory kill in a row also publishes
//! [`AppEvent::ExtensionAutoDisabled`] once and drops the lane.

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, PoisonError, RwLock},
    time::SystemTime,
};

use db::Db;
use domain::{AppEvent, ExtensionHealth, ExtensionId};
use extensions::{
    ExtensionError, ExtensionHost, ExtensionSettings, HealthChange, HealthMonitor, Origin,
    PackageError, Packages, PreparedInstall, ProviderRequest, ProviderTorrent, Repositories,
    RepositoryError, ReviewedCandidate, SecretStore, SettingChange, SettingsError, SettingsView,
    UpdateCheck, UpdateError, UpdateReview, UpdateState, Updates,
};
use flume::Sender;
use net::GuardedClient;
use search::{ExtensionProviders, ProviderMeta, ProviderSet};

/// One installed extension, as the Extensions screen lists it.
///
/// Every installed row is listed, including disabled ones. A row this
/// version of Autumn can no longer load (its stored manifest fails today's
/// rules) is left out, with a warning in the log.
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
    /// a known origin; set the public fields for any other state. Built by
    /// UI fakes, since the struct is `#[non_exhaustive]`.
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
}

/// The extension lanes `search` runs: the current host, swapped whole when an
/// extension's lifecycle changes.
///
/// A search reads the lanes once when it starts, so one already running
/// finishes on the host it began with. Cloning shares everything.
#[derive(Debug, Clone)]
pub(crate) struct ExtensionLanes {
    current: Arc<RwLock<Lanes>>,
    /// Serializes rebuilds so two never swap out of order.
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    db: Db,
    health: HealthMonitor,
    events: Sender<AppEvent>,
    /// The engine's one client for extension traffic, shared by every host.
    http: GuardedClient,
    #[cfg(test)]
    test_time_limits: Option<(std::time::Duration, std::time::Duration)>,
    settings: ExtensionSettings,
    repositories: Repositories,
    updates: Updates,
    /// The last offer set (id + version) sent; a change re-emits even when
    /// the count is unchanged (#312).
    offers_sent: Arc<tokio::sync::Mutex<Vec<(ExtensionId, String)>>>,
}

#[derive(Debug, Clone)]
struct Lanes {
    host: ExtensionHost,
    providers: ExtensionProviders,
}

impl Lanes {
    fn new(host: ExtensionHost, hosts: HashMap<ExtensionId, Vec<String>>) -> Self {
        Self {
            providers: ExtensionProviders::new(host.clone(), hosts),
            host,
        }
    }
}

/// Which update step [`ExtensionLanes::update`] runs.
#[derive(Debug, Clone)]
pub(crate) enum UpdateStep {
    /// Apply the reviewed update or replace.
    Apply(ReviewedCandidate),
    /// Restore the version the last update replaced.
    Rollback(String),
}

/// Runs `job` once after `first`, then every `interval`, until the runtime
/// shuts down. Engine update checks use [`extensions::FIRST_CHECK_DELAY`] and
/// [`extensions::CHECK_INTERVAL`].
pub(crate) async fn every<F, Fut>(
    first: std::time::Duration,
    interval: std::time::Duration,
    mut job: F,
) where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    tokio::time::sleep(first).await;
    let mut tick = tokio::time::interval(interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        job().await;
    }
}

/// What a lifecycle change does to the extension's row.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Change {
    Enable,
    Disable,
    /// Clears `auto_disabled`, the last error and the strikes.
    Reenable,
    Uninstall,
}

impl ExtensionLanes {
    /// Lanes for the runnable Luau providers in `db`, whose requests go
    /// through `http`, with secret settings in `secrets`, publishing health on
    /// `events`. A database failure is logged and leaves no extension lanes,
    /// so search behaves as with nothing installed.
    ///
    /// Must run inside a Tokio runtime: the host spawns one actor per
    /// provider.
    pub(crate) async fn load(
        db: &Db,
        http: GuardedClient,
        events: Sender<AppEvent>,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        let settings = ExtensionSettings::new(db.clone(), secrets);
        let lanes = match runnable(
            db,
            &http,
            &settings,
            #[cfg(test)]
            None,
        )
        .await
        {
            Ok(lanes) => lanes,
            Err(error) => {
                tracing::warn!(%error, "starting without extension lanes");
                Lanes::new(ExtensionHost::start(Vec::new(), &http), HashMap::new())
            }
        };
        Self {
            current: Arc::new(RwLock::new(lanes)),
            lifecycle: Arc::new(tokio::sync::Mutex::new(())),
            db: db.clone(),
            health: HealthMonitor::new(db.clone()),
            events,
            repositories: Repositories::new(db.clone(), http.clone()),
            updates: Updates::new(
                db.clone(),
                Repositories::new(db.clone(), http.clone()),
                settings.clone(),
            ),
            offers_sent: Arc::default(),
            http,
            #[cfg(test)]
            test_time_limits: None,
            settings,
        }
    }

    /// Shortens the VM time caps for hosts built on the next lane rebuild.
    #[cfg(test)]
    pub(crate) fn set_test_time_limits(
        &mut self,
        cpu: std::time::Duration,
        wall: std::time::Duration,
    ) {
        self.test_time_limits = Some((cpu, wall));
    }

    /// Lets repositories fetch `http://` loopback fixtures, for engine tests.
    #[cfg(test)]
    pub(crate) fn allow_http_repositories(mut self) -> Self {
        self.repositories = self.repositories.allow_http();
        self.updates = Updates::new(
            self.db.clone(),
            self.repositories.clone(),
            self.settings.clone(),
        );
        self
    }

    /// Checks every installed extension's origin and publishes offer changes,
    /// the check time and incompatible results for both automatic and manual
    /// checks (#311/#316).
    pub(crate) async fn check_updates(&self) -> Result<Vec<UpdateCheck>, UpdateError> {
        let at = SystemTime::now();
        let checks = self.updates.check(at).await?;
        let incompatible = checks
            .iter()
            .filter_map(|check| match &check.state {
                UpdateState::Incompatible { reason, .. } => {
                    Some((check.id.clone(), reason.clone()))
                }
                _ => None,
            })
            .collect();
        let _ = self
            .events
            .send_async(AppEvent::ExtensionUpdateChecks { at, incompatible })
            .await;
        self.publish_pending().await;
        Ok(checks)
    }

    /// The extensions with a pending update or replace, with the version.
    pub(crate) fn pending_updates(&self) -> Vec<(ExtensionId, String)> {
        self.updates.pending()
    }

    /// The review of `id`'s pending update or replace.
    pub(crate) async fn review_update(
        &self,
        id: &ExtensionId,
    ) -> Result<UpdateReview, UpdateError> {
        self.updates.review(id).await
    }

    /// Opens a replace review for an install's "needs replace" outcome.
    pub(crate) async fn offer_replace(
        &self,
        prepared: &PreparedInstall,
    ) -> Result<UpdateReview, UpdateError> {
        let review = self.updates.offer_replace(prepared).await?;
        self.publish_pending().await;
        Ok(review)
    }

    /// Skips `id`'s offered version until a newer one.
    pub(crate) async fn skip_update(
        &self,
        id: &ExtensionId,
        candidate: &ReviewedCandidate,
    ) -> Result<(), UpdateError> {
        self.updates.skip(id, candidate).await?;
        self.publish_pending().await;
        Ok(())
    }

    /// Commits a reviewed update, replacement or rollback before replacing its actor.
    /// A refused action leaves the current lanes and in-flight calls alone.
    pub(crate) async fn update(
        &self,
        id: &ExtensionId,
        step: UpdateStep,
    ) -> Result<(), UpdateError> {
        let _serial = self.lifecycle.lock().await;
        let was = self
            .health
            .all()
            .await
            .ok()
            .and_then(|mut all| all.remove(id));
        match step {
            UpdateStep::Apply(candidate) => {
                self.updates
                    .apply(id, &candidate, SystemTime::now())
                    .await?;
            }
            UpdateStep::Rollback(expected_version) => {
                self.updates
                    .rollback(id, &expected_version, SystemTime::now())
                    .await?;
            }
        }
        let rebuilt = self.rebuild(id).await;
        self.health.forget(id);
        if was.is_some_and(|health| health != ExtensionHealth::Healthy) {
            let _ = self
                .events
                .send_async(AppEvent::ExtensionHealthChanged {
                    id: id.clone(),
                    health: ExtensionHealth::Healthy,
                    traceback: None,
                })
                .await;
        }
        self.publish_pending().await;
        Ok(rebuilt?)
    }

    /// Sends the pending-update count whenever the offered ids or versions change.
    async fn publish_pending(&self) {
        let mut sent = self.offers_sent.lock().await;
        let mut offers = self.updates.pending();
        offers.sort();
        if *sent != offers {
            let pending = offers.len();
            let _ = self
                .events
                .send_async(AppEvent::ExtensionUpdatesChanged { pending })
                .await;
            *sent = offers;
        }
    }

    /// The repository and Marketplace service.
    pub(crate) fn repositories(&self) -> &Repositories {
        &self.repositories
    }

    /// Removes a repository and invalidates offers that came from it (#316).
    pub(crate) async fn remove_repository(&self, url: &str) -> Result<(), RepositoryError> {
        self.updates.remove_repository(url).await?;
        self.publish_pending().await;
        Ok(())
    }

    /// Changes repository visibility and publishes any resulting offer changes.
    pub(crate) async fn set_repository_visibility(
        &self,
        url: &str,
        visibility: db::Visibility,
    ) -> Result<(), RepositoryError> {
        self.updates
            .set_repository_visibility(url, visibility)
            .await?;
        self.publish_pending().await;
        Ok(())
    }

    /// Installs a prepared package and starts its lane (unless it needs
    /// configuration). The caller then purges its cached rows.
    pub(crate) async fn install(
        &self,
        prepared: &PreparedInstall,
    ) -> Result<ExtensionId, RepositoryError> {
        let _serial = self.lifecycle.lock().await;
        let manifest = self
            .repositories
            .commit(prepared, SystemTime::now())
            .await?;
        self.rebuild(&manifest.id).await?;
        Ok(manifest.id)
    }

    /// Runs a scratch copy on the guarded client, with read-only access to explicitly selected secrets.
    pub(crate) async fn run_scratch(
        &self,
        input: crate::ScratchInput,
        logs: Sender<extensions::LogLine>,
        report: tokio::sync::oneshot::Sender<crate::ScratchReport>,
    ) -> Result<(), crate::ScratchError> {
        crate::playground::run(input, self.http.clone(), &self.settings, logs, report).await
    }

    /// Sets or clears the global outbound proxy for extension requests
    /// (ADR 0010), from the next request on.
    pub(crate) fn set_proxy(&self, proxy: Option<&str>) -> Result<(), net::Error> {
        self.http.set_proxy(proxy)
    }

    /// Applies `change` to `id`'s row, rebuilds the host from the database
    /// and stops `id`'s old actor, killing a call in flight. The caller then
    /// purges `id`'s cached search rows.
    pub(crate) async fn apply(&self, id: &ExtensionId, change: Change) -> Result<(), PackageError> {
        let _serial = self.lifecycle.lock().await;
        let packages = Packages::new(&self.db);
        let now = SystemTime::now();
        match change {
            Change::Enable => packages.enable(id, now).await?,
            Change::Disable => packages.disable(id, now).await?,
            Change::Reenable => {
                let change = self.health.re_enable(id, now).await?;
                self.publish(id, change).await;
            }
            Change::Uninstall => {
                if let Err(error) = self.settings.forget(id).await {
                    tracing::warn!(extension = %id, %error, "secret settings were not deleted");
                }
                packages.uninstall(id).await?;
                self.health.forget(id);
            }
        }
        self.rebuild(id).await
    }

    /// `id`'s settings form: fields, saved values (secrets as set or unset
    /// only) and LAN host exceptions.
    pub(crate) async fn settings(&self, id: &ExtensionId) -> Result<SettingsView, SettingsError> {
        self.settings.view(id).await
    }

    /// Saves `id`'s settings, then rebuilds the lanes, since a required field
    /// may have been filled in. The caller then purges `id`'s cached rows.
    pub(crate) async fn save_settings(
        &self,
        id: &ExtensionId,
        changes: Vec<(String, SettingChange)>,
    ) -> Result<(), SettingsError> {
        let _serial = self.lifecycle.lock().await;
        self.settings.save(id, changes).await?;
        Ok(self.rebuild(id).await?)
    }

    /// Adds a LAN host exception for `id`, used from its next call.
    pub(crate) async fn add_lan_host(
        &self,
        id: &ExtensionId,
        host: &str,
    ) -> Result<(), SettingsError> {
        self.settings.add_lan_host(id, host).await
    }

    /// Removes a LAN host exception for `id`, from its next call.
    pub(crate) async fn remove_lan_host(
        &self,
        id: &ExtensionId,
        host: &str,
    ) -> Result<(), SettingsError> {
        self.settings.remove_lan_host(id, host).await
    }

    /// Clear error: forgets `id`'s last error and traceback. An
    /// auto-disabled extension stays off.
    pub(crate) async fn clear_error(&self, id: &ExtensionId) -> Result<(), PackageError> {
        let change = self.health.clear_error(id, SystemTime::now()).await?;
        self.publish(id, change).await;
        Ok(())
    }

    /// Every installed extension `db` can still load, by id, with its health.
    pub(crate) async fn installed(&self) -> Result<Vec<ExtensionSummary>, PackageError> {
        let mut health = self.health.all().await?;
        let mut origins = self.repositories.origins().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "extension origins could not be read");
            HashMap::new()
        });
        let mut listed = Vec::new();
        for package in Packages::new(&self.db).installed().await? {
            let id = package.manifest.id;
            let (needs_configuration, missing_settings) = configuration(&self.settings, &id).await;
            listed.push(ExtensionSummary {
                runtime: package.manifest.payload.runtime().to_owned(),
                version: package.manifest.version.to_string(),
                health: health.remove(&id).unwrap_or_default(),
                traceback: self.health.traceback(&id),
                needs_configuration,
                removed_origin: match origins.remove(&id) {
                    Some(Origin::RepositoryRemoved(url)) => Some(url),
                    _ => None,
                },
                id: id.clone(),
                name: package.manifest.name,
                enabled: package.enabled,
                origin_url: package.origin_url,
                missing_settings,
                author: package.manifest.author,
                license: package.manifest.license,
                extension_type: package.manifest.kind.as_str().to_owned(),
                declared_hosts: package
                    .manifest
                    .hosts
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                rollback_version: package.rollback_version,
            });
        }
        Ok(listed)
    }

    /// Records a finished call's outcome; an auto-disable drops the lane.
    async fn observe(
        &self,
        id: &ExtensionId,
        outcome: &Result<Vec<ProviderTorrent>, ExtensionError>,
        query: Option<String>,
    ) {
        let change = match self
            .health
            .record(id, outcome, SystemTime::now(), query)
            .await
        {
            Ok(change) => change,
            Err(error) => {
                tracing::warn!(extension = %id, %error, "extension health was not recorded");
                return;
            }
        };
        let tripped = change
            .as_ref()
            .is_some_and(|change| change.auto_disabled.is_some());
        self.publish(id, change).await;
        if tripped {
            let _serial = self.lifecycle.lock().await;
            if let Err(error) = self.rebuild(id).await {
                tracing::warn!(extension = %id, %error, "the auto-disabled lane was not dropped");
            }
        }
    }

    /// Sends `change` to the UI: the health, then the one-shot auto-disable.
    async fn publish(&self, id: &ExtensionId, change: Option<HealthChange>) {
        let Some(change) = change else {
            return;
        };
        let mut events = vec![AppEvent::ExtensionHealthChanged {
            id: id.clone(),
            health: change.health,
            traceback: self.health.traceback(id),
        }];
        if let Some(failure) = change.auto_disabled {
            events.push(AppEvent::ExtensionAutoDisabled {
                id: id.clone(),
                failure,
            });
        }
        for event in events {
            // No receiver means the UI has gone; nothing is left to tell.
            let _ = self.events.send_async(event).await;
        }
    }

    /// Swaps in a host built from the database and stops `id`'s old actor.
    /// Callers hold `lifecycle`.
    async fn rebuild(&self, id: &ExtensionId) -> Result<(), PackageError> {
        let lanes = runnable(
            &self.db,
            &self.http,
            &self.settings,
            #[cfg(test)]
            self.test_time_limits,
        )
        .await?;
        let old = std::mem::replace(&mut *self.write(), lanes);
        if old.host.providers().any(|info| &info.id == id)
            && let Err(error) = old.host.stop(id).await
        {
            tracing::debug!(extension = %id, %error, "the old extension actor was already gone");
        }
        Ok(())
    }

    fn read(&self) -> Lanes {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Lanes> {
        self.current.write().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ProviderSet for ExtensionLanes {
    fn providers(&self) -> Vec<ProviderMeta> {
        self.read().providers.providers()
    }

    /// Runs the call and records its outcome. When search drops this future
    /// at its deadline, nothing is recorded.
    fn search(
        &self,
        id: ExtensionId,
        request: ProviderRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<ProviderTorrent>, ExtensionError>> + Send + 'static>>
    {
        let query = Some(request.keyword.clone());
        let call = self.read().providers.search(id.clone(), request);
        let lanes = self.clone();
        Box::pin(async move {
            let outcome = call.await;
            lanes.observe(&id, &outcome, query).await;
            outcome
        })
    }
}

/// A host over `db`'s runnable providers, with each one's declared hosts.
/// Extensions that need configuration are left out.
async fn runnable(
    db: &Db,
    http: &GuardedClient,
    settings: &ExtensionSettings,
    #[cfg(test)] test_time_limits: Option<(std::time::Duration, std::time::Duration)>,
) -> Result<Lanes, PackageError> {
    let mut sources = Vec::new();
    for source in Packages::new(db).runnable().await? {
        if !needs_configuration(settings, &source.id).await {
            sources.push(source);
        }
    }
    let hosts = sources
        .iter()
        .map(|source| {
            let hosts = source.hosts.iter().map(ToString::to_string).collect();
            (source.id.clone(), hosts)
        })
        .collect();
    let shared: Arc<dyn extensions::SettingsSource> = Arc::new(settings.clone());
    #[cfg(test)]
    if let Some((cpu, wall)) = test_time_limits {
        let host = ExtensionHost::start_with_test_time_limits(sources, http, &shared, cpu, wall);
        return Ok(Lanes::new(host, hosts));
    }
    let host = ExtensionHost::start_with_settings(sources, http, &shared);
    Ok(Lanes::new(host, hosts))
}

/// Reads the configuration status and labels from the same settings snapshot.
async fn configuration(settings: &ExtensionSettings, id: &ExtensionId) -> (bool, Vec<String>) {
    match settings.view(id).await {
        Ok(view) => (
            view.needs_configuration,
            view.missing_required_labels().map(str::to_owned).collect(),
        ),
        Err(error) => {
            tracing::warn!(extension = %id, %error, "extension settings could not be checked");
            (true, Vec::new())
        }
    }
}

async fn needs_configuration(settings: &ExtensionSettings, id: &ExtensionId) -> bool {
    settings
        .needs_configuration(id)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(extension = %id, %error, "extension settings could not be checked");
            true
        })
}

#[cfg(test)]
pub(super) mod tests {
    use std::{future::Future, sync::Arc, time::SystemTime};

    use db::Db;
    use domain::{AppEvent, ExtensionHealth, ExtensionId, FailureKind};
    use extensions::{Packages, UpdateError, UpdateState};
    use search::{Indexer, Query, SearchOutcome, Searcher, Torrent, Transport};
    use settings::AppPaths;
    use tempfile::TempDir;
    use tokio::runtime::{Builder, Runtime};
    use torrent::TorrentFile;

    use super::ExtensionLanes;
    use crate::{
        AutoSelector, BoxFuture, Engine, EngineServices, EpisodeIds, ExtensionSummary,
        FileListError, FileLister,
    };

    const ORIGIN: &str = "https://example.org/index.json";
    const NYAA_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const FIXED_HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A Luau provider that makes no request and returns one magnet row
    /// named `release`.
    fn fixed_provider(id: &str, release: &str) -> String {
        manifest(
            id,
            &format!(
                r#"return {{ search = function(request)
                    return {{ {{
                        name = "{release}",
                        infohash = "{FIXED_HASH}",
                        magnet_url = "magnet:?xt=urn:btih:{FIXED_HASH}",
                        seeders = 12,
                    }} }}
                end }}"#
            ),
        )
    }

    /// A Luau provider that runs out of its 32 MiB memory cap on every call.
    fn memory_hog(id: &str) -> String {
        manifest(
            id,
            r#"return { search = function(request)
                local big = string.rep("x", 64 * 1024 * 1024)
                return { { name = big } }
            end }"#,
        )
    }

    /// A Luau provider whose `search` raises.
    fn broken_provider(id: &str) -> String {
        manifest(
            id,
            r#"return { search = function(request) error("the site changed") end }"#,
        )
    }

    fn manifest(id: &str, payload: &str) -> String {
        manifest_with(id, payload, &serde_json::json!([]))
    }

    fn manifest_with(id: &str, payload: &str, settings: &serde_json::Value) -> String {
        serde_json::json!({
            "id": id,
            "name": format!("{id} name"),
            "author": "someone",
            "version": "1.0.0",
            "api_version": 1,
            "type": "torrent-provider",
            "runtime": "luau",
            "permissions": { "hosts": ["example.org"] },
            "payload": payload,
            "settings": settings,
        })
        .to_string()
    }

    /// Nyaa answers with one release; `AnimeTosho` with none.
    #[derive(Clone)]
    struct FixtureNyaa;

    impl Transport for FixtureNyaa {
        fn fetch(
            &self,
            query: &Query,
        ) -> impl Future<Output = Result<Vec<u8>, search::Error>> + Send {
            let body = if matches!(query, Query::Nyaa { .. }) {
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                     <rss version=\"2.0\" xmlns:nyaa=\"https://nyaa.si/xmlns/nyaa\"><channel>\
                     <title>Nyaa.si</title><item>\
                     <title>[SubsPlease] Sousou no Frieren - 05 (1080p) [5E1A0C05]</title>\
                     <link>https://nyaa.si/download/1.torrent</link>\
                     <guid>https://nyaa.si/view/1</guid>\
                     <pubDate>Fri, 27 Nov 2026 16:00:00 +0000</pubDate>\
                     <nyaa:seeders>150</nyaa:seeders><nyaa:leechers>4</nyaa:leechers>\
                     <nyaa:downloads>900</nyaa:downloads><nyaa:infoHash>{NYAA_HASH}</nyaa:infoHash>\
                     <nyaa:categoryId>1_2</nyaa:categoryId>\
                     <nyaa:category>Anime - English-translated</nyaa:category>\
                     <nyaa:size>96.0 MiB</nyaa:size><nyaa:comments>0</nyaa:comments>\
                     <nyaa:trusted>Yes</nyaa:trusted><nyaa:remake>No</nyaa:remake></item>\
                     </channel></rss>"
                )
            } else {
                "[]".to_owned()
            };
            std::future::ready(Ok(body.into_bytes()))
        }
    }

    struct NoFiles;

    impl FileLister for NoFiles {
        fn files(&self, _torrent: Torrent) -> BoxFuture<Result<Vec<TorrentFile>, FileListError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    struct NoIds;

    impl EpisodeIds for NoIds {
        fn anidb_eid(&self, _anilist_id: u32, _episode_key: String) -> BoxFuture<Option<u32>> {
            Box::pin(async { None })
        }
    }

    struct Fixture {
        _dir: TempDir,
        paths: AppPaths,
        runtime: Runtime,
        engine: Engine,
        db: Db,
        events: flume::Receiver<AppEvent>,
    }

    impl Fixture {
        /// Installs `manifests` into a fresh `autumn.db`, starts the engine
        /// on it and points its searcher at fixture Nyaa.
        fn start(manifests: &[String]) -> Self {
            let dir = tempfile::tempdir().expect("a temp directory");
            let paths = AppPaths::new(
                dir.path().join("config"),
                dir.path().join("data"),
                dir.path().join("cache"),
            );
            paths.create_dirs().expect("the test directories");
            let runtime = Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("a test runtime");
            let db = runtime
                .block_on(Db::open(&paths.database_file()))
                .expect("the database");
            for manifest in manifests {
                runtime
                    .block_on(Packages::new(&db).install(
                        manifest,
                        ORIGIN,
                        std::time::SystemTime::now(),
                    ))
                    .expect("the package installs");
            }
            let (engine, events) = fixture_engine(&runtime, &paths);
            Self {
                _dir: dir,
                paths,
                runtime,
                engine,
                db,
                events,
            }
        }

        /// Drops the engine and starts a new one on the same `autumn.db`.
        fn restart(&mut self) {
            let (engine, events) = fixture_engine(&self.runtime, &self.paths);
            self.engine = engine;
            self.events = events;
        }

        /// The health events sent so far, in order.
        fn health_events(&self) -> Vec<AppEvent> {
            self.events.drain().collect()
        }

        fn search(&self) -> SearchOutcome {
            self.runtime
                .block_on(self.engine.search_releases("frieren".to_owned(), false))
                .expect("the search answers")
        }

        fn installed(&self) -> Vec<ExtensionSummary> {
            self.runtime
                .block_on(self.engine.installed_extensions())
                .expect("the extensions list")
        }
    }

    fn fixture_engine(runtime: &Runtime, paths: &AppPaths) -> (Engine, flume::Receiver<AppEvent>) {
        let (system_events, _system_receiver) = flume::unbounded();
        let mut engine = Engine::new(runtime, paths, system_events).expect("the engine");
        // Read the lanes' events directly, without torrent samples or a forwarding thread.
        let (events, receiver) = flume::unbounded();
        let http = net::GuardedClient::builder()
            .allow_loopback()
            .static_dns([(
                "repo.test",
                vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)],
            )])
            .build()
            .expect("the guarded client");
        install_fixture_extensions(&mut engine, runtime, http, events);
        let lanes: Arc<dyn search::ProviderSet> = Arc::<ExtensionLanes>::clone(&engine.extensions);
        install_searcher(&engine, Searcher::new(FixtureNyaa).with_providers(lanes));
        (engine, receiver)
    }

    /// Builds the engine with loopback repositories and a memory keychain.
    pub(crate) fn engine_with_fixture_extensions(
        runtime: &Runtime,
        paths: &AppPaths,
        http: net::GuardedClient,
        events: flume::Sender<AppEvent>,
    ) -> Engine {
        let mut engine = Engine::new(runtime, paths, events.clone()).expect("the engine");
        install_fixture_extensions(&mut engine, runtime, http, events);
        engine
    }

    fn install_fixture_extensions(
        engine: &mut Engine,
        runtime: &Runtime,
        http: net::GuardedClient,
        events: flume::Sender<AppEvent>,
    ) {
        let lanes = runtime.block_on(ExtensionLanes::load(
            &engine.db,
            http,
            events,
            Arc::new(extensions::MemoryKeychain::default()),
        ));
        engine.extensions = Arc::new(lanes.allow_http_repositories());
    }

    /// Sets the manual searcher without starting torrent or metadata work.
    pub(crate) fn install_searcher(engine: &Engine, searcher: Searcher<impl Transport + 'static>) {
        let selector = AutoSelector::new(
            Arc::new(Arc::new(searcher)),
            Arc::new(NoFiles),
            Arc::new(NoIds),
        );
        *engine
            .auto_select
            .write()
            .expect("the selector lock is not poisoned") = selector;
    }

    fn summary<'a>(summaries: &'a [ExtensionSummary], id: &str) -> &'a ExtensionSummary {
        summaries
            .iter()
            .find(|summary| summary.id.as_str() == id)
            .expect("the extension is listed")
    }

    fn names(outcome: &SearchOutcome) -> Vec<(String, String)> {
        outcome
            .torrents
            .iter()
            .map(|torrent| (format!("{:?}", torrent.indexer), torrent.name.clone()))
            .collect()
    }

    fn extension_rows(outcome: &SearchOutcome) -> Vec<&Torrent> {
        outcome
            .torrents
            .iter()
            .filter(|torrent| matches!(torrent.indexer, Indexer::Extension { .. }))
            .collect()
    }

    #[test]
    fn an_installed_provider_answers_next_to_nyaa() {
        let fixture = Fixture::start(&[fixed_provider("fixed-ext", "[Ext] Frieren - 05")]);

        let outcome = fixture.search();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(outcome.torrents.len(), 2, "{:?}", names(&outcome));
        assert!(
            outcome
                .torrents
                .iter()
                .any(|torrent| torrent.indexer == Indexer::Nyaa && torrent.infohash == NYAA_HASH),
            "{:?}",
            names(&outcome)
        );
        let rows = extension_rows(&outcome);
        assert_eq!(rows.len(), 1, "{:?}", names(&outcome));
        let row = rows.first().expect("one provider row");
        assert!(
            matches!(&row.indexer, Indexer::Extension { id, name }
                if id.as_str() == "fixed-ext" && name.as_ref() == "fixed-ext name"),
            "{:?}",
            row.indexer
        );
        assert_eq!(row.infohash, FIXED_HASH);
        assert_eq!(
            fixture.installed(),
            [ExtensionSummary {
                id: ExtensionId::new("fixed-ext"),
                name: "fixed-ext name".to_owned(),
                version: "1.0.0".to_owned(),
                runtime: "luau".to_owned(),
                enabled: true,
                health: ExtensionHealth::Healthy,
                traceback: None,
                needs_configuration: false,
                removed_origin: None,
                origin_url: ORIGIN.to_owned(),
                missing_settings: Vec::new(),
                author: "someone".to_owned(),
                license: None,
                extension_type: "torrent-provider".to_owned(),
                declared_hosts: vec!["example.org".to_owned()],
                rollback_version: None,
            }]
        );
    }

    #[test]
    fn disable_enable_and_uninstall_change_the_next_search() {
        let fixture = Fixture::start(&[fixed_provider("fixed-ext", "[Ext] Frieren - 05")]);
        let id = ExtensionId::new("fixed-ext");
        assert_eq!(extension_rows(&fixture.search()).len(), 1);

        fixture
            .runtime
            .block_on(fixture.engine.disable_extension(id.clone()))
            .expect("disable");
        let outcome = fixture.search();
        assert!(extension_rows(&outcome).is_empty(), "{:?}", names(&outcome));
        assert_eq!(outcome.torrents.len(), 1, "Nyaa still answers");
        assert!(
            fixture.installed().iter().all(|summary| !summary.enabled),
            "the row is kept, disabled"
        );

        fixture
            .runtime
            .block_on(fixture.engine.enable_extension(id.clone()))
            .expect("enable");
        assert_eq!(extension_rows(&fixture.search()).len(), 1);

        fixture
            .runtime
            .block_on(fixture.engine.uninstall_extension(id.clone()))
            .expect("uninstall");
        let outcome = fixture.search();
        assert!(extension_rows(&outcome).is_empty(), "{:?}", names(&outcome));
        assert!(fixture.installed().is_empty(), "the row is deleted");

        // Reinstalled under the same id and version, the provider must run
        // again: the cached rows of the uninstalled one are gone.
        fixture
            .runtime
            .block_on(Packages::new(&fixture.db).install(
                &fixed_provider("fixed-ext", "[Ext] Frieren - 05 v2"),
                ORIGIN,
                std::time::SystemTime::now(),
            ))
            .expect("reinstall");
        fixture
            .runtime
            .block_on(fixture.engine.enable_extension(id))
            .expect("enable reloads the lanes");
        let outcome = fixture.search();
        assert_eq!(
            extension_rows(&outcome)
                .iter()
                .map(|torrent| torrent.name.as_str())
                .collect::<Vec<_>>(),
            ["[Ext] Frieren - 05 v2"],
            "no stale cache hit"
        );
    }

    #[test]
    fn a_raising_provider_is_one_failure_while_the_rest_answer() {
        let fixture = Fixture::start(&[
            fixed_provider("fixed-ext", "[Ext] Frieren - 05"),
            broken_provider("broken-ext"),
        ]);

        let outcome = fixture.search();
        let failed: Vec<_> = outcome
            .failures
            .iter()
            .map(|failure| failure.indexer.clone())
            .collect();
        assert!(
            matches!(failed.as_slice(), [Indexer::Extension { id, .. }] if id.as_str() == "broken-ext"),
            "{:?}",
            outcome.failures
        );
        assert_eq!(outcome.torrents.len(), 2, "{:?}", names(&outcome));
    }

    #[test]
    fn with_nothing_installed_only_the_built_ins_answer() {
        let fixture = Fixture::start(&[]);

        let outcome = fixture.search();
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert_eq!(names(&outcome).len(), 1);
        assert_eq!(fixture.installed(), Vec::<ExtensionSummary>::new());
    }

    #[test]
    fn changing_an_unknown_extension_names_the_id() {
        let fixture = Fixture::start(&[]);

        let error = fixture
            .runtime
            .block_on(
                fixture
                    .engine
                    .disable_extension(ExtensionId::new("missing-ext")),
            )
            .expect_err("nothing is installed");
        assert_eq!(
            error.to_string(),
            "the extension change failed: no installed extension has id missing-ext"
        );
    }

    #[test]
    fn three_memory_kills_auto_disable_the_lane_once_and_survive_a_restart() {
        let mut fixture = Fixture::start(&[
            fixed_provider("fixed-ext", "[Ext] Frieren - 05"),
            memory_hog("hog-ext"),
        ]);
        let hog = ExtensionId::new("hog-ext");
        let failed = |outcome: &SearchOutcome| {
            outcome.failures.iter().any(
                |failure| matches!(&failure.indexer, Indexer::Extension { id, .. } if *id == hog),
            )
        };

        for _ in 0..3 {
            let outcome = fixture.search();
            assert!(failed(&outcome), "{:?}", outcome.failures);
            assert_eq!(outcome.torrents.len(), 2, "Nyaa and fixed-ext still answer");
        }
        let outcome = fixture.search();
        assert!(
            !failed(&outcome),
            "the lane is dropped: {:?}",
            outcome.failures
        );
        assert_eq!(outcome.torrents.len(), 2);

        // Sent before each search returns, but they pass the filter thread.
        let mut events = Vec::new();
        while events.len() < 4 {
            events.push(
                fixture
                    .events
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .expect("a health event"),
            );
        }
        events.extend(fixture.health_events());
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| match event {
                AppEvent::ExtensionHealthChanged {
                    health: ExtensionHealth::Failing(_),
                    ..
                } => "failing",
                AppEvent::ExtensionHealthChanged {
                    health: ExtensionHealth::AutoDisabled(_),
                    ..
                } => "auto-disabled",
                AppEvent::ExtensionAutoDisabled { .. } => "toast",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["failing", "failing", "auto-disabled", "toast"]);

        let listed = fixture.installed();
        let health = summary(&listed, "hog-ext").health.clone();
        assert!(
            matches!(&health, ExtensionHealth::AutoDisabled(Some(failure))
                if failure.kind == FailureKind::MemoryLimit),
            "{health:?}"
        );
        assert!(
            summary(&listed, "hog-ext").enabled,
            "the user's toggle is untouched"
        );

        fixture.restart();
        assert_eq!(summary(&fixture.installed(), "hog-ext").health, health);
        assert!(!failed(&fixture.search()), "still off after a restart");

        fixture
            .runtime
            .block_on(fixture.engine.reenable_extension(hog.clone()))
            .expect("re-enable");
        assert_eq!(
            summary(&fixture.installed(), "hog-ext").health,
            ExtensionHealth::Healthy
        );
        assert!(failed(&fixture.search()), "the lane is back");
    }

    #[test]
    fn a_script_error_keeps_its_traceback_until_cleared() {
        let fixture = Fixture::start(&[broken_provider("broken-ext")]);
        fixture.search();

        let listed = fixture.installed();
        let broken = summary(&listed, "broken-ext");
        assert!(
            matches!(&broken.health, ExtensionHealth::Failing(failure)
                if failure.kind == FailureKind::RuntimeError
                    && failure.message.contains("the site changed")),
            "{:?}",
            broken.health
        );
        assert!(
            broken.traceback.is_some(),
            "the traceback is kept in memory"
        );

        fixture
            .runtime
            .block_on(
                fixture
                    .engine
                    .clear_extension_error(ExtensionId::new("broken-ext")),
            )
            .expect("clear error");
        let listed = fixture.installed();
        let broken = summary(&listed, "broken-ext");
        assert_eq!(broken.health, ExtensionHealth::Healthy);
        assert_eq!(broken.traceback, None);
    }

    #[test]
    fn a_provider_needing_configuration_joins_once_its_settings_are_saved() {
        let settings = serde_json::json!([
            { "key": "group", "label": "Group", "type": "text", "required": true },
            { "key": "region", "label": "Region", "type": "text", "required": true, "default": "Default" },
        ]);
        let fixture = Fixture::start(&[manifest_with(
            "conf-ext",
            &format!(
                r#"return {{ search = function(request)
                    return {{ {{
                        name = "[" .. autumn.settings.get("group") .. "] Frieren - 05",
                        infohash = "{FIXED_HASH}",
                    }} }}
                end }}"#
            ),
            &settings,
        )]);
        let id = ExtensionId::new("conf-ext");
        let installed = fixture.installed();
        let row = summary(&installed, "conf-ext");
        assert!(row.needs_configuration);
        assert_eq!(row.missing_settings, ["Group"]);
        let outcome = fixture.search();
        assert!(
            extension_rows(&outcome).is_empty() && outcome.failures.is_empty(),
            "no lane until configured: {outcome:?}"
        );

        let error = fixture
            .runtime
            .block_on(fixture.engine.save_extension_settings(
                id.clone(),
                vec![(
                    "group".to_owned(),
                    extensions::SettingChange::Set(extensions::SettingValue::Bool(true)),
                )],
            ))
            .expect_err("a toggle value for a text field");
        assert_eq!(
            error.to_string(),
            "the extension settings failed: group: expected a string"
        );

        fixture
            .runtime
            .block_on(fixture.engine.save_extension_settings(
                id.clone(),
                vec![(
                    "group".to_owned(),
                    extensions::SettingChange::Set(extensions::SettingValue::Text(
                        "Ext".to_owned(),
                    )),
                )],
            ))
            .expect("saved");
        assert!(!summary(&fixture.installed(), "conf-ext").needs_configuration);
        let names: Vec<_> = extension_rows(&fixture.search())
            .iter()
            .map(|torrent| torrent.name.clone())
            .collect();
        assert_eq!(names, ["[Ext] Frieren - 05"]);

        fixture
            .runtime
            .block_on(
                fixture
                    .engine
                    .add_extension_lan_host(id.clone(), "nas.local:8080".to_owned()),
            )
            .expect("added");
        let view = fixture
            .runtime
            .block_on(fixture.engine.extension_settings(id))
            .expect("the form")
            .expect("a view");
        assert_eq!(view.lan_hosts, ["nas.local:8080"]);
    }

    /// Serves a one-entry index and returns its URL.
    fn serve_index(runtime: &Runtime, entry: &serde_json::Value) -> String {
        serve_changing_index(runtime, std::slice::from_ref(entry)).0
    }

    /// An index the test can change, and its URL.
    fn serve_changing_index(
        runtime: &Runtime,
        entries: &[serde_json::Value],
    ) -> (String, Arc<std::sync::Mutex<String>>) {
        let index = Arc::new(std::sync::Mutex::new(repository_index(entries)));
        let served = Arc::clone(&index);
        let url = runtime.block_on(async move {
            let app = axum::Router::new().route(
                "/index.json",
                axum::routing::get(move || {
                    std::future::ready(served.lock().expect("the index lock").clone())
                }),
            );
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .expect("a port");
            let port = listener.local_addr().expect("an address").port();
            tokio::spawn(async move { axum::serve(listener, app).await.expect("the server") });
            format!("http://repo.test:{port}/index.json")
        });
        (url, index)
    }

    fn repository_index(entries: &[serde_json::Value]) -> String {
        serde_json::json!({
            "schema_version": 1, "name": "Fixture repo", "extensions": entries,
        })
        .to_string()
    }

    fn versioned(release: &str, version: &str) -> serde_json::Value {
        let mut entry: serde_json::Value =
            serde_json::from_str(&fixed_provider("up-ext", release)).expect("a manifest");
        if let Some(object) = entry.as_object_mut() {
            object.insert("version".to_owned(), version.into());
        }
        entry
    }

    #[test]
    fn an_extension_installed_from_a_repository_answers_the_next_search() {
        let fixture = Fixture::start(&[]);
        let entry: serde_json::Value =
            serde_json::from_str(&fixed_provider("repo-ext", "[Repo] Frieren - 05"))
                .expect("a manifest");
        let url = serve_index(&fixture.runtime, &entry);
        let rt = &fixture.runtime;

        let added = rt
            .block_on(fixture.engine.add_repository(url.clone()))
            .expect("added");
        assert_eq!((added.entries, added.error), (1, None));
        let listed = rt.block_on(fixture.engine.marketplace()).expect("listed");
        assert!(
            matches!(&listed[..], [entry] if entry.state == extensions::EntryState::Installable),
            "{listed:?}"
        );

        let outcome =
            rt.block_on(fixture.engine.prepare_extension_install(
                extensions::InstallSource::Entry {
                    repository: url.clone(),
                    id: "repo-ext".to_owned(),
                },
            ))
            .expect("prepared");
        let prepared = match outcome {
            extensions::InstallOutcome::Ready(prepared) => Some(prepared),
            _ => None,
        }
        .expect("nothing is installed yet, so it is ready");
        rt.block_on(fixture.engine.install_extension(prepared))
            .expect("installed");

        let rows = rt
            .block_on(Packages::new(&fixture.db).installed())
            .expect("rows");
        assert_eq!(
            rows.iter()
                .map(|package| (package.manifest.id.as_str(), package.origin_url.as_str()))
                .collect::<Vec<_>>(),
            [("repo-ext", url.as_str())]
        );
        let names: Vec<_> = extension_rows(&fixture.search())
            .iter()
            .map(|torrent| torrent.name.clone())
            .collect();
        assert_eq!(names, ["[Repo] Frieren - 05"]);

        rt.block_on(fixture.engine.remove_repository(url.clone()))
            .expect("removed");
        assert_eq!(
            summary(&fixture.installed(), "repo-ext")
                .removed_origin
                .as_deref(),
            Some(url.as_str())
        );
        assert_eq!(extension_rows(&fixture.search()).len(), 1, "it still runs");
    }

    fn prepare_fixture_entry(fixture: &Fixture, url: &str) -> extensions::InstallOutcome {
        fixture
            .runtime
            .block_on(
                fixture
                    .engine
                    .prepare_extension_install(extensions::InstallSource::Entry {
                        repository: url.to_owned(),
                        id: "up-ext".to_owned(),
                    }),
            )
            .expect("prepared")
    }

    fn install_fixture_origin(fixture: &Fixture, url: &str) {
        let rt = &fixture.runtime;
        rt.block_on(fixture.engine.add_repository(url.to_owned()))
            .expect("added");
        let prepared = match prepare_fixture_entry(fixture, url) {
            extensions::InstallOutcome::Ready(prepared) => Some(prepared),
            _ => None,
        }
        .expect("expected a fresh install");
        rt.block_on(fixture.engine.install_extension(prepared))
            .expect("installed");
    }

    #[test]
    fn replace_reviews_and_applies_its_own_candidate_beside_an_ordinary_offer() {
        let fixture = Fixture::start(&[]);
        let rt = &fixture.runtime;
        let id = ExtensionId::new("up-ext");
        let (original, index) = serve_changing_index(rt, &[versioned("[Original] v1", "1.0.0")]);
        install_fixture_origin(&fixture, &original);
        *index.lock().expect("index") = repository_index(&[versioned("[Original] v2", "2.0.0")]);
        rt.block_on(fixture.engine.check_extension_updates())
            .expect("checked");

        let other = serve_index(rt, &versioned("[Replacement] v2", "2.0.0"));
        rt.block_on(fixture.engine.add_repository(other.clone()))
            .expect("added");
        let prepared = match prepare_fixture_entry(&fixture, &other) {
            extensions::InstallOutcome::NeedsReplace { prepared, .. } => Some(prepared),
            _ => None,
        }
        .expect("expected a cross-origin replacement");
        let cancelled = rt
            .block_on(fixture.engine.replace_extension(prepared.clone()))
            .expect("replacement to cancel");
        assert!(cancelled.new_payload.contains("[Replacement] v2"));
        drop(cancelled);
        let ordinary = rt
            .block_on(fixture.engine.review_extension_update(id.clone()))
            .expect("ordinary review survives replacement cancellation");
        assert!(ordinary.new_payload.contains("[Original] v2"));

        let replacement = rt
            .block_on(fixture.engine.replace_extension(prepared.clone()))
            .expect("replacement review");
        assert_eq!(replacement.origin_change, Some((original, other.clone())));
        assert!(replacement.new_payload.contains("[Replacement] v2"));
        let other_review = rt
            .block_on(fixture.engine.replace_extension(prepared))
            .expect("another open review of the same replacement");
        rt.block_on(
            fixture
                .engine
                .apply_extension_update(id.clone(), replacement.candidate.into()),
        )
        .expect("replaced");
        assert_eq!(summary(&fixture.installed(), "up-ext").origin_url, other);
        assert!(matches!(
            rt.block_on(
                fixture
                    .engine
                    .apply_extension_update(id.clone(), other_review.candidate.into())
            ),
            Err(crate::EngineError::Update(UpdateError::OfferChanged(_)))
        ));
        assert!(matches!(
            rt.block_on(
                fixture
                    .engine
                    .apply_extension_update(id, ordinary.candidate.into())
            ),
            Err(crate::EngineError::Update(UpdateError::OfferChanged(_)))
        ));
    }

    #[test]
    fn a_prepared_check_cannot_republish_an_offer_after_skip_or_repository_removal() {
        #[derive(Clone, Copy)]
        enum Mutation {
            Skip,
            Remove,
            RemoveAndReadd,
        }
        for mutation in [Mutation::Skip, Mutation::Remove, Mutation::RemoveAndReadd] {
            let fixture = Fixture::start(&[]);
            let rt = &fixture.runtime;
            let id = ExtensionId::new("up-ext");
            let (url, index) = serve_changing_index(rt, &[versioned("[Up] v1", "1.0.0")]);
            install_fixture_origin(&fixture, &url);
            *index.lock().expect("index") = repository_index(&[versioned("[Up] v2", "2.0.0")]);
            rt.block_on(fixture.engine.check_extension_updates())
                .expect("checked");
            let review = rt
                .block_on(fixture.engine.review_extension_update(id.clone()))
                .expect("initial offer");

            let (ready, release) = fixture.engine.extensions.updates.pause_next_publication();
            let check = rt.spawn(fixture.engine.check_extension_updates());
            rt.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(5), ready)
                    .await
                    .expect("the check reached publication")
                    .expect("candidate prepared");
                match mutation {
                    Mutation::Skip => {
                        fixture
                            .engine
                            .skip_extension_update(id.clone(), review.candidate.clone().into())
                            .await
                            .expect("skipped");
                    }
                    Mutation::Remove | Mutation::RemoveAndReadd => {
                        fixture
                            .engine
                            .remove_repository(format!("{url}/"))
                            .await
                            .expect("removed");
                        if matches!(mutation, Mutation::RemoveAndReadd) {
                            fixture
                                .engine
                                .add_repository(url.clone())
                                .await
                                .expect("re-added");
                        }
                    }
                }
                assert_eq!(
                    fixture
                        .engine
                        .extension_update_offers()
                        .await
                        .expect("offers"),
                    [],
                );
                release.send(()).expect("resume the check");
                let checks = check.await.expect("check joined").expect("check complete");
                let expected = match mutation {
                    Mutation::Skip => UpdateState::Skipped {
                        version: "2.0.0".to_owned(),
                    },
                    Mutation::Remove => UpdateState::OriginRemoved,
                    Mutation::RemoveAndReadd => UpdateState::UpToDate,
                };
                assert!(
                    checks
                        .iter()
                        .any(|check| check.id == id && check.state == expected)
                );
                assert_eq!(
                    fixture
                        .engine
                        .extension_update_offers()
                        .await
                        .expect("offers"),
                    [],
                );
                assert!(matches!(
                    fixture
                        .engine
                        .apply_extension_update(id, review.candidate.into())
                        .await,
                    Err(crate::EngineError::Update(UpdateError::OfferChanged(_)))
                ));
            });
        }
    }

    #[test]
    fn update_events_follow_offer_ids_and_versions_at_the_same_count() {
        let fixture = Fixture::start(&[]);
        let rt = &fixture.runtime;
        let entry = |id: &str, version: &str| {
            let mut entry = versioned("[Up] Frieren - 05", version);
            entry
                .as_object_mut()
                .expect("manifest object")
                .insert("id".to_owned(), id.into());
            entry
        };
        let (url, index) =
            serve_changing_index(rt, &[entry("alpha", "1.0.0"), entry("beta", "1.0.0")]);
        rt.block_on(fixture.engine.add_repository(url.clone()))
            .expect("added");
        for id in ["alpha", "beta"] {
            let outcome = rt
                .block_on(fixture.engine.prepare_extension_install(
                    extensions::InstallSource::Entry {
                        repository: url.clone(),
                        id: id.to_owned(),
                    },
                ))
                .expect("prepared");
            let prepared = match outcome {
                extensions::InstallOutcome::Ready(prepared) => Some(prepared),
                _ => None,
            }
            .expect("the row has no prior install");
            rt.block_on(fixture.engine.install_extension(prepared))
                .expect("installed");
        }

        for (id, version, counts) in [
            ("alpha", "2.0.0", &[1][..]),
            ("beta", "2.0.0", &[1][..]),
            ("beta", "3.0.0", &[1][..]),
            ("beta", "3.0.0", &[][..]),
        ] {
            let incompatible_id = if id == "alpha" { "beta" } else { "alpha" };
            let mut incompatible = entry(incompatible_id, "9.0.0");
            incompatible
                .as_object_mut()
                .expect("manifest object")
                .insert("api_version".to_owned(), 99.into());
            *index.lock().expect("the index lock") =
                repository_index(&[entry(id, version), incompatible]);
            let started = SystemTime::now();
            rt.block_on(fixture.engine.check_extension_updates())
                .expect("checked");
            let finished = SystemTime::now();
            assert_eq!(
                rt.block_on(fixture.engine.extension_update_offers())
                    .expect("offers"),
                [(ExtensionId::new(id), version.to_owned())],
            );
            let events = fixture.health_events();
            let published: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    AppEvent::ExtensionUpdatesChanged { pending } => Some(*pending),
                    _ => None,
                })
                .collect();
            assert_eq!(published, counts, "offer {id} {version}");
            let check_events: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    AppEvent::ExtensionUpdateChecks { at, incompatible } => {
                        Some((*at, incompatible.as_slice()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(check_events.len(), 1, "{events:?}");
            let (at, incompatible) = check_events.first().expect("the check event");
            assert!((started..=finished).contains(at), "{at:?}");
            assert_eq!(
                *incompatible,
                [(
                    ExtensionId::new(incompatible_id),
                    "9.0.0 needs a newer Autumn".to_owned()
                )]
            );
        }
    }

    #[test]
    fn a_refused_apply_keeps_the_current_actor_running() {
        let fixture = Fixture::start(&[]);
        let rt = &fixture.runtime;
        let id = ExtensionId::new("up-ext");
        let mut entry = versioned("counter", "1.0.0");
        entry.as_object_mut().expect("manifest object").insert("payload".to_owned(), r#"
            local calls = 0
            return { search = function()
                calls += 1
                return {{ name = tostring(calls), magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567" }}
            end }
        "#.into());
        let (url, index) = serve_changing_index(rt, &[entry]);
        install_fixture_origin(&fixture, &url);
        let counter = || {
            let host = fixture.engine.extensions.read().host;
            let rows = rt
                .block_on(host.search(&id, extensions::ProviderRequest::keyword("test")))
                .expect("the actor answers");
            rows.first()
                .and_then(|row| row.name.clone())
                .expect("the counter name")
        };
        assert_eq!(counter(), "1");

        *index.lock().expect("index") = repository_index(&[versioned("two", "2.0.0")]);
        rt.block_on(fixture.engine.check_extension_updates())
            .expect("checked");
        let review = rt
            .block_on(fixture.engine.review_extension_update(id.clone()))
            .expect("reviewed");
        rt.block_on(
            fixture
                .engine
                .skip_extension_update(id.clone(), review.candidate.clone().into()),
        )
        .expect("remove the offer");
        assert!(matches!(
            rt.block_on(
                fixture
                    .engine
                    .apply_extension_update(id.clone(), review.candidate.into())
            ),
            Err(crate::EngineError::Update(UpdateError::OfferChanged(_)))
        ));
        assert_eq!(counter(), "2");
    }

    #[test]
    fn an_update_applies_after_review_and_rolls_back() {
        let fixture = Fixture::start(&[]);
        let rt = &fixture.runtime;
        let id = ExtensionId::new("up-ext");
        let (url, index) = serve_changing_index(rt, &[versioned("[Up] v1", "1.0.0")]);
        install_fixture_origin(&fixture, &url);
        let names = |fixture: &Fixture| -> Vec<String> {
            extension_rows(&fixture.search())
                .iter()
                .map(|torrent| torrent.name.clone())
                .collect()
        };
        assert_eq!(names(&fixture), ["[Up] v1"]);
        fixture.health_events();

        *index.lock().expect("the index lock") = repository_index(&[versioned("[Up] v2", "2.0.0")]);
        let checks = rt
            .block_on(fixture.engine.check_extension_updates())
            .expect("checked");
        assert!(
            checks.iter().any(|check| check.state
                == extensions::UpdateState::Offered {
                    version: "2.0.0".to_owned()
                }),
            "{checks:?}"
        );
        assert_eq!(
            rt.block_on(fixture.engine.extension_update_offers())
                .expect("offers"),
            [(id.clone(), "2.0.0".to_owned())]
        );
        let review = rt
            .block_on(fixture.engine.review_extension_update(id.clone()))
            .expect("the review");
        assert!(review.new_payload.contains("[Up] v2"), "{review:?}");

        let pending = |fixture: &Fixture| -> Vec<usize> {
            std::iter::from_fn(|| {
                fixture
                    .events
                    .recv_timeout(std::time::Duration::from_millis(200))
                    .ok()
            })
            .filter_map(|event| match event {
                AppEvent::ExtensionUpdatesChanged { pending } => Some(pending),
                _ => None,
            })
            .collect()
        };
        assert_eq!(pending(&fixture), [1], "the badge count, once");

        rt.block_on(
            fixture
                .engine
                .apply_extension_update(id.clone(), review.candidate.into()),
        )
        .expect("applied");
        assert_eq!(
            names(&fixture),
            ["[Up] v2"],
            "the new version answers, uncached"
        );
        assert_eq!(pending(&fixture), [0]);
        assert!(matches!(
            rt.block_on(
                fixture
                    .engine
                    .rollback_extension(id.clone(), "0.9.0".to_owned())
            ),
            Err(crate::EngineError::Update(UpdateError::RollbackChanged(_)))
        ));
        assert_eq!(
            summary(&fixture.installed(), "up-ext")
                .rollback_version
                .as_deref(),
            Some("1.0.0")
        );
        assert_eq!(names(&fixture), ["[Up] v2"]);

        rt.block_on(
            fixture
                .engine
                .rollback_extension(id.clone(), "1.0.0".to_owned()),
        )
        .expect("rolled back");
        assert_eq!(names(&fixture), ["[Up] v1"]);
        let error = rt
            .block_on(fixture.engine.rollback_extension(id, "1.0.0".to_owned()))
            .expect_err("one slot");
        assert_eq!(
            error.to_string(),
            "the extension update failed: up-ext has no earlier version to roll back to"
        );
    }

    #[test]
    fn scratch_export_load_preserves_the_inline_package() {
        let fixture = Fixture::start(&[]);
        let input = manifest("scratch", "return { search = function() return {} end }");
        let loaded = fixture.engine.validate_scratch(&input).unwrap();
        let exported = fixture.engine.export_scratch(&loaded).unwrap();
        assert_eq!(fixture.engine.validate_scratch(&exported).unwrap(), loaded);
        assert!(exported.contains("return { search"));
        assert!(fixture.engine.validate_scratch("{}").is_err());
        assert_eq!(fixture.installed(), []);
    }

    fn serve_scratch_redirect(runtime: &Runtime) -> u16 {
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = axum::Router::new()
                .route(
                    "/start/{key}",
                    axum::routing::get(|| async { axum::response::Redirect::temporary("/body") }),
                )
                .route("/body", axum::routing::get(|| async { "release" }));
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            port
        })
    }

    #[test]
    fn scratch_fixture_reports_http_logs_and_invalid_fields() {
        use crate::{ScratchInput, ScratchSetting, ScratchSettings};

        let fixture = Fixture::start(&[]);
        let port = serve_scratch_redirect(&fixture.runtime);
        let script = format!(
            r#"
            local key = autumn.settings.get("token")
            autumn.log.debug("load", key)
            local path = "/start/%6B" .. string.sub(key, 2)
            autumn.log.info("path", path)
            local response = autumn.http.fetch({{url = "http://127.0.0.1:{port}" .. path .. "?token=" .. key}})
            return {{ search = function(request)
                local ok = pcall(function()
                    autumn.http.fetch({{url = "https://undeclared.invalid/" .. key}})
                end)
                assert(not ok)
                autumn.log.warn("search", request.keyword)
                return {{
                    {{ name = response.body, infohash = "a94a8fe5ccb19ba61c4c0873d391e987982fbbd3", size = -1, seeders = "nine",
                       torrent_url = "https://example.org/folder%2Fname" .. path }},
                    {{ name = "bad" }},
                }}
            end }}
        "#
        );
        let manifest = fixture
            .engine
            .validate_scratch(&manifest_with(
                "scratch",
                &script,
                &serde_json::json!([{"key": "token", "label": "Token", "type": "secret"}]),
            ))
            .unwrap();
        let (logs, events) = flume::unbounded();
        let input = ScratchInput {
            manifest,
            request: extensions::ProviderRequest::keyword("fixture"),
            settings: ScratchSettings {
                values: [(
                    "token".into(),
                    ScratchSetting::Value(extensions::SettingValue::Text("key-secret".into())),
                )]
                .into(),
                lan_host: Some(format!("127.0.0.1:{port}")),
            },
        };
        let report = fixture
            .runtime
            .block_on(fixture.engine.run_scratch(input.clone(), logs))
            .unwrap();
        let row = report.outcome.as_ref().unwrap().first().unwrap();
        assert_eq!(row.name, "release");
        let redacted = Some("https://example.org/folder%2Fname/start/<redacted>");
        assert_eq!(row.torrent_url.as_deref(), redacted);
        assert_eq!(
            report.raw_rows.first().unwrap().torrent_url.as_deref(),
            redacted
        );
        assert_eq!(
            report.logs.get(1).unwrap().message,
            "path /start/<redacted>"
        );
        assert_eq!(report.http_count, 2);
        assert!(report.peak_memory_bytes.unwrap() > 0);
        assert!(!report.would_time_out_in_search);
        let first = report.http.first().unwrap();
        assert_eq!(first.status, Some(200));
        assert_eq!(first.response_bytes, 7);
        assert_eq!(first.redirect_hops, 1);
        assert_eq!(first.path, "/start/<redacted>");
        assert_eq!(
            report.http.get(1).unwrap().block_reason,
            Some(net::BlockReason::Undeclared)
        );
        assert_eq!(report.issues.len(), 3);
        assert!(report.issues.iter().any(|issue| issue.row == 2
            && issue.field.is_none()
            && issue.reason.contains("infohash")));
        let fields: Vec<_> = report
            .issues
            .iter()
            .filter_map(|issue| issue.field.as_deref())
            .collect();
        assert_eq!(fields, ["seeders", "size"]);
        assert_eq!(report.logs, events.try_iter().collect::<Vec<_>>());
        assert_eq!(report.logs.first().unwrap().message, "load <redacted>");
        assert_eq!(report.logs.last().unwrap().message, "search fixture");
        let mut next = input;
        next.settings.lan_host = None;
        let (logs, _events) = flume::unbounded();
        let next = fixture
            .runtime
            .block_on(fixture.engine.run_scratch(next, logs))
            .unwrap();
        assert!(matches!(
            next.outcome,
            Err(extensions::ExtensionError::NetworkBlocked(_))
        ));
        assert_eq!(next.http.len(), 1);
    }

    #[test]
    fn scratch_cpu_kill_preserves_installed_health_and_strikes() {
        let fixture = Fixture::start(&[memory_hog("same-id")]);
        for _ in 0..2 {
            assert_eq!(fixture.search().failures.len(), 1);
        }
        let before = summary(&fixture.installed(), "same-id").health.clone();
        assert!(matches!(before, ExtensionHealth::Failing(_)));

        let input = crate::ScratchInput {
            manifest: fixture
                .engine
                .validate_scratch(&manifest(
                    "same-id",
                    "return { search = function() while true do end end }",
                ))
                .unwrap(),
            request: extensions::ProviderRequest::keyword("test"),
            settings: crate::ScratchSettings::default(),
        };
        let (logs, _events) = flume::unbounded();
        let report = fixture
            .runtime
            .block_on(fixture.engine.run_scratch(input, logs))
            .unwrap();
        assert_eq!(
            report.outcome.unwrap_err(),
            extensions::ExtensionError::CpuLimit
        );
        assert!(report.cpu_ms >= 1000);
        assert!(report.wall_ms >= report.cpu_ms);
        assert!(report.peak_memory_bytes.unwrap() > 0);
        assert_eq!(summary(&fixture.installed(), "same-id").health, before);

        assert_eq!(fixture.search().failures.len(), 1);
        assert!(matches!(
            summary(&fixture.installed(), "same-id").health,
            ExtensionHealth::AutoDisabled(Some(ref failure)) if failure.kind == FailureKind::MemoryLimit
        ));
    }

    #[test]
    fn a_live_scratch_log_arrives_before_cancelling_a_loop() {
        use std::time::Duration;

        let fixture = Fixture::start(&[]);
        let input = crate::ScratchInput {
            manifest: fixture
                .engine
                .validate_scratch(&manifest(
                    "loop-ext",
                    "return { search = function() print('started'); while true do end end }",
                ))
                .unwrap(),
            request: extensions::ProviderRequest::keyword("test"),
            settings: crate::ScratchSettings::default(),
        };
        let (logs, events) = flume::unbounded();
        fixture.runtime.block_on(async {
            let task = tokio::spawn(fixture.engine.run_scratch(input, logs));
            let line = tokio::time::timeout(Duration::from_secs(2), events.recv_async())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(line.message, "started");
            assert!(!task.is_finished());
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            // Closing the log stream means the actor has unwound. CPU limit alone
            // would take a full second to end the loop.
            assert!(
                tokio::time::timeout(Duration::from_millis(750), events.recv_async())
                    .await
                    .unwrap()
                    .is_err()
            );
        });
    }

    fn scratch_declarative_fixture(
        runtime: &Runtime,
        fields: &serde_json::Value,
    ) -> serde_json::Value {
        let entry =
            serde_json::json!({"name": "fixture", "hash": FIXED_HASH, "count": "wrong type"});
        let (url, body) = serve_changing_index(runtime, std::slice::from_ref(&entry));
        let url = url.replace("index.json", "{{ settings.path }}");
        let mut rows = vec![
            serde_json::json!({
                "name": "without link", "hash": FIXED_HASH, "count": "wrong type", "link": "no match"
            }),
            serde_json::json!({
                "name": "fallback link", "hash": FIXED_HASH, "count": "wrong type",
                "link": "no match", "fallback": "https://repo.test/fallback"
            }),
        ];
        rows.resize(1002, entry);
        *body.lock().unwrap() = serde_json::json!({ "extensions": rows }).to_string();
        serde_json::json!({
            "id": "scratch",
            "name": "Scratch",
            "author": "someone",
            "version": "1.0.0",
            "api_version": 1,
            "type": "torrent-provider",
            "runtime": "declarative",
            "permissions": { "hosts": ["repo.test"] },
            "settings": fields,
            "declarative": {
                "request": { "url": url },
                "response": { "type": "json", "rows": "$.extensions[*]" },
                "fields": {
                    "name": "name", "infohash": "hash",
                    "seeders": { "selector": "count", "filters": ["parse_int"] },
                    "torrent_url": [
                        { "selector": "link", "filters": [{ "name": "regex_extract", "args": ["(https://.*)"] }] },
                        "fallback"
                    ]
                }
            }
        })
    }

    #[test]
    fn scratch_declarative_reads_only_an_explicit_installed_secret() {
        use crate::{ScratchInput, ScratchSetting, ScratchSettings};

        let fields = serde_json::json!([{"key": "path", "label": "Path", "type": "secret"}]);
        let fixture = Fixture::start(&[manifest_with(
            "with-secret",
            "return { search = function() return {} end }",
            &fields,
        )]);
        let id = ExtensionId::new("with-secret");
        fixture
            .runtime
            .block_on(fixture.engine.save_extension_settings(
                id.clone(),
                vec![(
                    "path".to_owned(),
                    extensions::SettingChange::Set(extensions::SettingValue::Text(
                        "index.json".to_owned(),
                    )),
                )],
            ))
            .unwrap();

        let json = scratch_declarative_fixture(&fixture.runtime, &fields);
        let package = fixture.engine.validate_scratch(&json.to_string()).unwrap();
        let exported = fixture.engine.export_scratch(&package).unwrap();
        assert_eq!(fixture.engine.validate_scratch(&exported).unwrap(), package);
        let run = |settings| {
            let (logs, _events) = flume::unbounded();
            fixture
                .runtime
                .block_on(fixture.engine.run_scratch(
                    ScratchInput {
                        manifest: package.clone(),
                        request: extensions::ProviderRequest::keyword("fixture"),
                        settings,
                    },
                    logs,
                ))
                .unwrap()
        };
        assert!(run(ScratchSettings::default()).outcome.is_err());
        let report = run(ScratchSettings {
            values: [("path".into(), ScratchSetting::InstalledSecret(id))].into(),
            ..ScratchSettings::default()
        });
        let rows = report.outcome.unwrap();
        assert_eq!(rows.first().unwrap().torrent_url, None);
        assert_eq!(
            rows.get(1).unwrap().torrent_url.as_deref(),
            Some("https://repo.test/fallback")
        );
        assert_eq!(report.peak_memory_bytes, None);
        assert_eq!(report.cpu_ms, 0);
        assert_eq!(report.http_count, 1);
        assert_eq!(report.http.first().unwrap().path, "/<redacted>");
        assert_eq!(
            report.issues.first().unwrap().field.as_deref(),
            Some("seeders")
        );
        assert!(report.issues.first().unwrap().reason.contains("parse_int"));
        let link_issues: Vec<_> = report
            .issues
            .iter()
            .filter(|issue| issue.field.as_deref() == Some("torrent_url"))
            .collect();
        assert_eq!(link_issues.len(), 1);
        assert_eq!(link_issues.first().unwrap().row, 1);
        assert!(
            link_issues
                .first()
                .unwrap()
                .reason
                .contains("regex_extract")
        );
        assert_eq!(report.raw_rows.len(), 1000);
        assert!(report.issues.iter().any(|issue| issue.row == 1001
            && issue.field.is_none()
            && issue.reason.contains("2 dropped")
            && issue.reason.contains("scan limit")));
        assert_eq!(fixture.installed().len(), 1);
    }

    #[test]
    fn scratch_rejected_requests_trace_reasons_without_header_names_or_query_keys() {
        let fixture = Fixture::start(&[]);
        let script = r#"
            return { search = function()
                local url = "https://example.org/feed?hidden-key=hidden-value"
                local ok, err = pcall(autumn.http.fetch, {
                    url = url, headers = { ["invalid header marker"] = "header-value" }
                })
                assert(not ok and string.find(err, "invalid header marker", 1, true))
                ok, err = pcall(autumn.http.fetch, {
                    url = url, query = { ["private-query-key"] = {} }
                })
                assert(not ok and string.find(err, "private-query-key", 1, true))
                return {}
            end }
        "#;
        let input = crate::ScratchInput {
            manifest: fixture
                .engine
                .validate_scratch(&manifest("scratch", script))
                .unwrap(),
            request: extensions::ProviderRequest::keyword("test"),
            settings: crate::ScratchSettings::default(),
        };
        let (logs, _events) = flume::unbounded();
        let report = fixture
            .runtime
            .block_on(fixture.engine.run_scratch(input, logs))
            .unwrap();
        assert_eq!(report.outcome.unwrap().len(), 0);
        assert_eq!(report.http_count, 2);
        assert_eq!(
            report
                .http
                .iter()
                .filter_map(|trace| trace.error.as_deref())
                .collect::<Vec<_>>(),
            ["invalid header name or value", "invalid query parameters"]
        );
        for trace in report.http {
            assert_eq!(trace.path, "/feed");
            assert_eq!(trace.status, None);
        }
    }

    #[test]
    fn scratch_http_budget_spans_load_and_search() {
        let fixture = Fixture::start(&[]);
        let script = r#"
            local function blocked()
                pcall(function() autumn.http.fetch({url = "https://undeclared.invalid/feed"}) end)
            end
            pcall(function() autumn.http.fetch({ method = "invalid" }) end)
            for _ = 1, 4 do blocked() end
            return { search = function()
                for _ = 1, 4 do blocked() end
                return {}
            end }
        "#;
        let input = crate::ScratchInput {
            manifest: fixture
                .engine
                .validate_scratch(&manifest("scratch", script))
                .unwrap(),
            request: extensions::ProviderRequest::keyword("test"),
            settings: crate::ScratchSettings::default(),
        };
        let (logs, _events) = flume::unbounded();
        let report = fixture
            .runtime
            .block_on(fixture.engine.run_scratch(input, logs))
            .unwrap();
        assert_eq!(
            report.outcome.unwrap_err(),
            extensions::ExtensionError::RequestLimit
        );
        assert_eq!(report.http_count, 9);
        assert_eq!(report.http.len(), report.http_count);
        let malformed = report.http.first().unwrap();
        assert!(
            malformed
                .error
                .as_deref()
                .unwrap()
                .contains("invalid_argument")
        );
        assert_eq!(malformed.method, None);
        let rejected = report.http.last().unwrap();
        assert_eq!(rejected.error.as_deref(), Some("killed: request_limit"));
        assert_eq!(rejected.path, "/feed");
    }

    #[test]
    fn scratch_cancellation_reports_pending_http_and_live_logs() {
        use std::time::Duration;
        use tokio::sync::{Notify, oneshot};

        let fixture = Fixture::start(&[]);
        fixture.runtime.block_on(async {
            let requested = Arc::new(Notify::new());
            let handler = Arc::clone(&requested);
            let app = axum::Router::new().route(
                "/pending",
                axum::routing::get(move || async move {
                    handler.notify_one();
                    std::future::pending::<&'static str>().await
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let source = format!(
                r#"
                return {{search = function()
                    print("before HTTP")
                    autumn.http.fetch({{url = "http://{address}/pending"}})
                    return {{}}
                end}}
            "#
            );
            let input = crate::ScratchInput {
                manifest: fixture
                    .engine
                    .validate_scratch(&manifest("scratch", &source))
                    .unwrap(),
                request: extensions::ProviderRequest::keyword("test"),
                settings: crate::ScratchSettings {
                    lan_host: Some(address.to_string()),
                    ..Default::default()
                },
            };
            let (logs, events) = flume::unbounded();
            let (reply, report) = oneshot::channel();
            let task = tokio::spawn(fixture.engine.run_scratch_with_report(input, logs, reply));
            tokio::time::timeout(Duration::from_secs(5), requested.notified())
                .await
                .unwrap();
            let first = events.recv_async().await.unwrap();
            assert_eq!(first.message, "before HTTP");
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            let report = tokio::time::timeout(Duration::from_secs(2), report)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                report.outcome.unwrap_err(),
                extensions::ExtensionError::Cancelled
            );
            assert_eq!(report.logs, [first]);
            assert_eq!(report.http_count, 1);
            assert_eq!(report.http.len(), 1);
            let partial = report.http.first().unwrap();
            assert_eq!(partial.path, "/pending");
            assert_eq!(partial.status, None);
            assert_eq!(partial.error.as_deref(), Some("request interrupted"));
        });
    }

    #[test]
    fn scratch_redacts_encoded_logs_and_decoded_and_mapped_rows() {
        use crate::{ScratchInput, ScratchSetting, ScratchSettings};
        use extensions::SettingValue;

        let fixture = Fixture::start(&[]);
        let source = format!(
            r#"
            return {{search = function()
                local key = autumn.settings.get("token")
                local encoded = autumn.url.encode(key)
                local link = autumn.url.build("https://example.org/file", {{key = key}})
                autumn.log.debug(encoded)
                autumn.log.info(link)
                local lowercase_escape = string.gsub(encoded, "%%2F", function() return "%2f" end)
                autumn.log.warn(lowercase_escape)
                return {{{{
                    name = "release " .. key, files = {{encoded}},
                    infohash = "{FIXED_HASH}", torrent_url = link
                }}}}
            end}}
        "#
        );
        let input = ScratchInput {
            manifest: fixture
                .engine
                .validate_scratch(&manifest_with(
                    "scratch",
                    &source,
                    &serde_json::json!([{"key": "token", "label": "Token", "type": "secret"}]),
                ))
                .unwrap(),
            request: extensions::ProviderRequest::keyword("test"),
            settings: ScratchSettings {
                values: [(
                    "token".to_owned(),
                    ScratchSetting::Value(SettingValue::Text("Case /+".to_owned())),
                )]
                .into(),
                ..Default::default()
            },
        };
        let (logs, live) = flume::unbounded();
        let report = fixture
            .runtime
            .block_on(fixture.engine.run_scratch(input, logs))
            .unwrap();
        let live = live.try_iter().collect::<Vec<_>>();
        let url = "https://example.org/file?key=<redacted>";
        assert_eq!(live, report.logs);
        assert_eq!(live.first().unwrap().message, "<redacted>");
        assert_eq!(live.get(1).unwrap().message, url);
        assert_eq!(live.get(2).unwrap().message, "<redacted>");
        assert_eq!(
            report.raw_rows.first().unwrap().torrent_url.as_deref(),
            Some(url)
        );
        assert_eq!(
            report
                .outcome
                .as_ref()
                .unwrap()
                .first()
                .unwrap()
                .torrent_url
                .as_deref(),
            Some(url)
        );
        let debug = format!("{report:?}");
        for secret in ["Case /+", "Case%20%2F%2B", "Case+%2F%2B"] {
            assert!(
                !debug.contains(secret),
                "the scratch report exposed a secret"
            );
        }
    }

    #[test]
    fn scratch_luau_rejects_the_whole_result_above_the_row_limit() {
        let fixture = Fixture::start(&[]);
        let run = |count| {
            let script = format!(
                r#"
                return {{ search = function()
                    print("returning rows")
                    local row = {{ name = "release", infohash = "{FIXED_HASH}" }}
                    local rows = table.create({count}, row)
                    rows[1] = {{ name = row.name, infohash = row.infohash,
                                 files = {{ "first.mkv", false, "last.mkv" }} }}
                    return rows
                end }}
            "#
            );
            let input = crate::ScratchInput {
                manifest: fixture
                    .engine
                    .validate_scratch(&manifest("scratch", &script))
                    .unwrap(),
                request: extensions::ProviderRequest::keyword("test"),
                settings: crate::ScratchSettings::default(),
            };
            let (logs, _events) = flume::unbounded();
            fixture
                .runtime
                .block_on(fixture.engine.run_scratch(input, logs))
                .unwrap()
        };

        let accepted = run(200);
        assert_eq!(accepted.raw_rows.len(), 200);
        let rows = accepted.outcome.unwrap();
        assert_eq!(rows.len(), 200);
        assert_eq!(rows.first().unwrap().files, ["first.mkv", "last.mkv"]);
        assert_eq!(accepted.issues.len(), 1);
        let issue = accepted.issues.first().unwrap();
        assert_eq!(issue.row, 1);
        assert_eq!(issue.field.as_deref(), Some("files[2]"));
        assert_eq!(issue.reason, "expected a string");

        let rejected = run(201);
        assert_eq!(
            rejected.outcome.unwrap_err(),
            extensions::ExtensionError::InvalidResult(
                "results: exceeds the 200-row limit".to_owned()
            )
        );
        assert_eq!(rejected.raw_rows, []);
        assert_eq!(rejected.issues, []);
        assert_eq!(rejected.logs.first().unwrap().message, "returning rows");
    }

    #[test]
    fn scratch_oom_reports_the_memory_limit() {
        let fixture = Fixture::start(&[]);
        let manifest = fixture
            .engine
            .validate_scratch(&memory_hog("scratch"))
            .unwrap();
        let (logs, _events) = flume::unbounded();
        let report = fixture
            .runtime
            .block_on(fixture.engine.run_scratch(
                crate::ScratchInput {
                    manifest,
                    request: extensions::ProviderRequest::keyword("test"),
                    settings: crate::ScratchSettings::default(),
                },
                logs,
            ))
            .unwrap();
        assert_eq!(
            report.outcome.unwrap_err(),
            extensions::ExtensionError::MemoryLimit
        );
        assert!(report.peak_memory_bytes.is_some());
    }

    async fn scratch_with_virtual_time(
        second_wait: Option<std::time::Duration>,
    ) -> crate::ScratchReport {
        use std::time::Duration;
        use tokio::sync::{Notify, oneshot};

        let folder = tempfile::tempdir().unwrap();
        let db = Db::open(&folder.path().join("autumn.db")).await.unwrap();
        let settings =
            extensions::ExtensionSettings::new(db, Arc::new(extensions::MemoryKeychain::default()));
        let http = net::GuardedClient::new().unwrap();
        let first = Arc::new(Notify::new());
        let second = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (first_handler, second_handler, release_handler) = (
            Arc::clone(&first),
            Arc::clone(&second),
            Arc::clone(&release),
        );
        let app = axum::Router::new()
            .route(
                "/first",
                axum::routing::get(move || async move {
                    first_handler.notify_one();
                    release_handler.notified().await;
                    "ok"
                }),
            )
            .route(
                "/second",
                axum::routing::get(move || async move {
                    second_handler.notify_one();
                    std::future::pending::<&'static str>().await
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let script = format!(
            r#"
            return {{search = function(request)
                autumn.http.fetch({{url = "http://{address}/first"}})
                if request.keyword == "wait" then
                    autumn.http.fetch({{url = "http://{address}/second"}})
                end
                return {{}}
            end}}
        "#
        );
        let input = crate::ScratchInput {
            manifest: extensions::Manifest::parse(&manifest("scratch", &script)).unwrap(),
            request: extensions::ProviderRequest::keyword(if second_wait.is_some() {
                "wait"
            } else {
                "finish"
            }),
            settings: crate::ScratchSettings {
                lan_host: Some(address.to_string()),
                ..Default::default()
            },
        };
        let (logs, _events) = flume::unbounded();
        let (reply, report) = oneshot::channel();
        let task = tokio::spawn(async move {
            crate::playground::run(input, http, &settings, logs, reply).await
        });
        tokio::time::timeout(Duration::from_secs(5), first.notified())
            .await
            .unwrap();
        // The virtual clock makes the overall deadline expire before the
        // second request consumes its own 30-second request budget.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        tokio::time::resume();
        release.notify_one();
        if let Some(delay) = second_wait {
            tokio::time::timeout(Duration::from_secs(5), second.notified())
                .await
                .unwrap();
            tokio::time::pause();
            tokio::time::advance(delay).await;
        }
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        report.await.unwrap()
    }

    #[tokio::test]
    async fn scratch_success_over_eleven_virtual_seconds_warns_about_search_deadline() {
        let report = scratch_with_virtual_time(None).await;
        assert!(report.outcome.is_ok());
        assert!(report.wall_ms >= 11_000);
        assert!(report.would_time_out_in_search);
        assert_eq!(report.http_count, 1);
    }

    #[tokio::test]
    async fn scratch_virtual_wall_timeout_also_warns_about_search_deadline() {
        let report = scratch_with_virtual_time(Some(std::time::Duration::from_secs(20))).await;
        assert_eq!(
            report.outcome.unwrap_err(),
            extensions::ExtensionError::WallTimeout
        );
        assert!(report.wall_ms >= 30_000);
        assert!(report.would_time_out_in_search);
        assert_eq!(report.http_count, 2);
        assert_eq!(
            report.http.last().unwrap().error.as_deref(),
            Some("request interrupted")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_update_schedule_runs_after_start_and_every_12_hours() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let runs = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&runs);
        tokio::spawn(super::every(
            extensions::FIRST_CHECK_DELAY,
            extensions::CHECK_INTERVAL,
            move || {
                counter.fetch_add(1, Ordering::SeqCst);
                std::future::ready(())
            },
        ));
        let at = |seconds: u64| async move {
            tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
            tokio::task::yield_now().await;
        };
        at(29).await;
        assert_eq!(runs.load(Ordering::SeqCst), 0, "deferred past boot");
        at(2).await;
        assert_eq!(runs.load(Ordering::SeqCst), 1, "shortly after start");
        at(12 * 60 * 60 - 2).await;
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        at(2).await;
        assert_eq!(runs.load(Ordering::SeqCst), 2, "12 hours later");
        at(12 * 60 * 60).await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }
}
