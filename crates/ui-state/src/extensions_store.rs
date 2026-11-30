//! The Extensions screen's mirror of the installed extensions (#312).
//!
//! The store loads the installed list and the pending update offers through
//! the bridge, and keeps them current from the engine's health and update
//! [`AppEvent`]s, so the rail badge and the screen read one copy. `render()`
//! never calls the engine (ARCHITECTURE §4).

use std::{collections::HashMap, sync::Arc};

use domain::{AppEvent, ExtensionHealth, ExtensionId};
use engine::EngineServices;
use gpui_kit::{Context, Task};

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
        }
    }
}

type HealthUpdates = HashMap<ExtensionId, (ExtensionHealth, Option<String>)>;

/// The installed extensions, their health and their pending update offers.
pub struct ExtensionsStore {
    services: Option<Arc<dyn EngineServices>>,
    installed: Vec<ExtensionSummary>,
    /// The offered version per extension with a compatible, unskipped
    /// update or replace waiting for review.
    offers: HashMap<ExtensionId, String>,
    load: Option<Task<()>>,
    error: Option<String>,
    /// Health events received since the current refresh started.
    health_during_load: Option<HealthUpdates>,
}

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

    /// A store with no engine behind it, used until the composition root
    /// supplies one. It lists nothing and ignores refreshes.
    #[must_use]
    pub fn inert() -> Self {
        Self {
            services: None,
            installed: Vec::new(),
            offers: HashMap::new(),
            load: None,
            error: None,
            health_during_load: None,
        }
    }

    /// Every installed extension, enabled or not, in the engine's order.
    #[must_use]
    pub fn installed(&self) -> &[ExtensionSummary] {
        &self.installed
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

    /// Loads the installed list and the update offers. A newer load cancels
    /// an older one.
    pub fn refresh(&mut self, cx: &mut Context<'_, Self>) {
        let Some(services) = self.services.as_ref().map(Arc::clone) else {
            return;
        };
        self.health_during_load = Some(HashMap::new());
        self.load = Some(cx.spawn(async move |store, cx| {
            let installed = call(cx, services.installed_extensions()).await;
            let offers = call(cx, services.extension_update_offers()).await;
            let _ = store.update(cx, |store, cx| {
                let mut health = store.health_during_load.take().unwrap_or_default();
                match installed.and_then(|installed| Ok((installed, offers?))) {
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
                    }
                    Err(message) => store.error = Some(message),
                }
                cx.notify();
            });
        }));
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
            AppEvent::ExtensionUpdatesChanged { .. } => self.refresh(cx),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::SystemTime};

    use domain::{AppEvent, ExtensionFailure, ExtensionHealth, ExtensionId, FailureKind};
    use gpui_kit::{AppContext, TestAppContext};

    use super::{ExtensionSummary, ExtensionsStore};
    use crate::{BadgeTone, bridge, test_support::ExtensionServices};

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
}
