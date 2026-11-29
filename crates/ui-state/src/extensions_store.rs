//! The Extensions screen's mirror of the installed extensions (#312).
//!
//! The store loads the installed list and the pending update offers through
//! the bridge, and keeps them current from the engine's health and update
//! [`AppEvent`]s, so the rail badge and the screen read one copy. `render()`
//! never calls the engine (ARCHITECTURE §4).

use std::{collections::HashMap, sync::Arc};

use domain::{AppEvent, ExtensionHealth, ExtensionId};
use engine::{EngineServices, ExtensionSummary};
use gpui_kit::{Context, Task};

use crate::{BadgeTone, entry_store::call};

/// The installed extensions, their health and their pending update offers.
pub struct ExtensionsStore {
    services: Option<Arc<dyn EngineServices>>,
    installed: Vec<ExtensionSummary>,
    /// The offered version per extension with a compatible, unskipped
    /// update or replace waiting for review.
    offers: HashMap<ExtensionId, String>,
    load: Option<Task<()>>,
    error: Option<String>,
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
            let broken = !matches!(summary.health, ExtensionHealth::Healthy);
            // A disabled extension gets no calls, so its missing setting
            // does not need action yet.
            let configure = summary.needs_configuration && summary.enabled;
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
        self.load = Some(cx.spawn(async move |store, cx| {
            let installed = call(cx, services.installed_extensions()).await;
            let offers = call(cx, services.extension_update_offers()).await;
            let _ = store.update(cx, |store, cx| {
                match installed.and_then(|installed| Ok((installed, offers?))) {
                    Ok((installed, offers)) => {
                        store.installed = installed;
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
            AppEvent::ExtensionHealthChanged { id, health } => {
                match self.installed.iter_mut().find(|summary| &summary.id == id) {
                    Some(summary) => {
                        if &summary.health != health {
                            summary.health = health.clone();
                            cx.notify();
                        }
                    }
                    // Installed since the last load.
                    None => self.refresh(cx),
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
    use engine::ExtensionSummary;
    use gpui_kit::{AppContext, TestAppContext};

    use super::ExtensionsStore;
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
        let mut configure_disabled = summary("configure-disabled");
        configure_disabled.needs_configuration = true;
        configure_disabled.enabled = false;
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
                vec![configure_disabled],
                vec![],
                (0, BadgeTone::Accent),
                "needs configuration but user-disabled",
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
}
