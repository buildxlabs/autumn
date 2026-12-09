//! The places the route view can show. See ARCHITECTURE §5.

use domain::{ExtensionId, ListStatus};

use crate::lists::ListTab;
use crate::search::SearchFilters;

/// A page in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the settings screen handles every tab"
)]
pub enum SettingsTab {
    /// First-run setup and the flag that controls it.
    General,
    /// Appearance and rail interaction.
    Appearance,
    /// AniList connection, avatar and token expiry.
    Account,
    /// Player choice and playback options.
    Playback,
    /// Library folders, matching and manual scans.
    Library,
    /// Disk cache usage and controls.
    Storage,
    /// Torrent networking, proxies and indexer mirrors (#210 / ADR-0010).
    Network,
    /// Auto-select profiles (#228); torrent folder and cache stay on Storage.
    Torrents,
    /// Data-source attribution and licences.
    About,
}

/// A tab of the Anime Entry page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the Entry screen renders every tab"
)]
pub enum EntryTab {
    /// The details, relations and list editor, as in Phase 1.
    Overview,
    /// The local files as episode cards (#132).
    Library,
    /// The episode list with torrent streaming and one-click auto-select
    /// (#220, #182 Q1).
    Torrents,
}

impl EntryTab {
    /// The tabs shown, in order (#182 Q1). `Library` only with local files;
    /// `Torrents` whenever torrent streaming is enabled. The tab bar always
    /// renders once `torrents_enabled`.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "two independent tab-bar conditions"
    )]
    pub fn visible(has_files: bool, torrents_enabled: bool) -> Vec<Self> {
        let mut tabs = vec![Self::Overview];
        if has_files {
            tabs.push(Self::Library);
        }
        if torrents_enabled {
            tabs.push(Self::Torrents);
        }
        tabs
    }

    /// The tab actually shown (#182 Q1). The default is unchanged: `Library`
    /// with files, else `Overview`. `Torrents` needs torrent streaming
    /// enabled; `Library` needs files. An unknown combination falls back to
    /// `Overview`.
    #[must_use]
    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "two independent tab conditions"
    )]
    pub fn resolve(tab: Option<Self>, has_files: bool, torrents_enabled: bool) -> Self {
        match tab {
            Some(Self::Torrents) if torrents_enabled => Self::Torrents,
            Some(Self::Library) | None if has_files => Self::Library,
            _ => Self::Overview,
        }
    }
}

/// A tab of the Extensions screen (#272 Q5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the Extensions screen renders every tab"
)]
pub enum ExtensionsTab {
    /// Every installed extension, with its health and toggle. The default.
    #[default]
    Installed,
    /// Entries from the shown repositories, to install.
    Marketplace,
    /// The added repository index URLs.
    Repositories,
    /// The author's test bench for one extension.
    Playground,
}

impl ExtensionsTab {
    /// The tabs in tab-bar order.
    pub const ALL: [Self; 4] = [
        Self::Installed,
        Self::Marketplace,
        Self::Repositories,
        Self::Playground,
    ];

    /// The tab actually shown: `None` opens Installed, as
    /// [`EntryTab::resolve`] picks a default.
    #[must_use]
    pub fn resolve(tab: Option<Self>) -> Self {
        tab.unwrap_or_default()
    }
}

/// One screen the route view can show.
///
/// ARCHITECTURE §5 lists the full set; a variant is added when its screen
/// exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "screens match every route, so a new route must not compile until it has a screen"
)]
pub enum Route {
    /// The first-run wizard, shown before Home until setup is completed.
    Onboarding,
    /// The landing screen.
    Home,
    /// The Anime Entry page of one anime (#58).
    Entry {
        /// The anime's AniList id.
        id: u32,
        /// The tab the user picked; `None` opens Library when the media has
        /// local files and Overview otherwise.
        tab: Option<EntryTab>,
    },
    /// Browse the catalog.
    Discover,
    /// The active platform's list entries in one tab.
    Lists {
        /// The selected status or custom list.
        status: ListTab,
    },
    /// Advanced Search with the committed filters.
    Search(SearchFilters),
    /// The airing schedule.
    Schedule,
    /// The live list of torrents in Autumn's own session (#207).
    Torrents,
    /// The audit log of recent library scans (#134); not a rail item.
    ScanSummaries,
    /// Installed and available extensions (#312).
    Extensions {
        /// The tab the user picked; `None` opens Installed.
        tab: Option<ExtensionsTab>,
        /// The extension whose detail sheet is open. An id that is not
        /// installed shows the plain tab.
        extension: Option<ExtensionId>,
    },
    /// Offline snapshots and sync.
    Sync,
    /// Account and tracking platforms, separate from Settings (#364).
    Account,
    /// App settings.
    Settings {
        /// The selected page.
        tab: SettingsTab,
    },
}

impl Route {
    /// The default destination for each rail item, in rail order.
    pub const ALL: [Self; 8] = [
        Self::Home,
        Self::Discover,
        Self::Torrents,
        Self::Schedule,
        Self::Account,
        Self::Extensions {
            tab: None,
            extension: None,
        },
        Self::Sync,
        Self::Settings {
            tab: SettingsTab::Appearance,
        },
    ];

    /// Every route that has a stable settings key, including screens that
    /// are not rail items. [`Self::ALL`] stays the rail's default set.
    pub const ALL_KEYED: [Self; 11] = [
        Self::Home,
        Self::Discover,
        Self::Lists {
            status: ListTab::Status(ListStatus::Current),
        },
        Self::Search(SearchFilters::EMPTY),
        Self::Schedule,
        Self::Torrents,
        Self::ScanSummaries,
        Self::Extensions {
            tab: None,
            extension: None,
        },
        Self::Sync,
        Self::Account,
        Self::Settings {
            tab: SettingsTab::Appearance,
        },
    ];

    /// A stable name for storing the route in settings. Never change one:
    /// saved settings refer to it.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Onboarding => "onboarding",
            Self::Home => "home",
            Self::Entry { .. } => "entry",
            Self::Discover => "discover",
            Self::Lists { .. } => "lists",
            Self::Search(_) => "search",
            Self::Schedule => "schedule",
            Self::Torrents => "torrents",
            Self::ScanSummaries => "scan_summaries",
            Self::Extensions { .. } => "extensions",
            Self::Sync => "sync",
            // Distinct from the rail badge's `rail-account` id.
            Self::Account => "account-page",
            Self::Settings { .. } => "settings",
        }
    }

    /// The route stored under `key`, if any.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL_KEYED
            .iter()
            .find(|route| route.key() == key)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use crate::lists::ListTab;

    use domain::ExtensionId;
    use gpui_kit::{point, px};

    use super::{EntryTab, ExtensionsTab, Route};
    use crate::RouterState;

    fn extensions(tab: Option<ExtensionsTab>, extension: Option<&str>) -> Route {
        Route::Extensions {
            tab,
            extension: extension.map(ExtensionId::new),
        }
    }

    #[test]
    fn the_extensions_route_opens_installed_by_default() {
        assert_eq!(ExtensionsTab::resolve(None), ExtensionsTab::Installed);
        for tab in ExtensionsTab::ALL {
            assert_eq!(ExtensionsTab::resolve(Some(tab)), tab, "{tab:?} holds");
        }
        // One key for every tab and sheet, so saved settings and the rail
        // see one Extensions route.
        assert_eq!(
            extensions(Some(ExtensionsTab::Repositories), Some("nyaa")).key(),
            "extensions"
        );
        assert_eq!(
            Route::from_key("extensions"),
            Some(extensions(None, None)),
            "a persisted route restores the plain default tab"
        );
    }

    #[test]
    fn back_restores_the_extensions_tab_and_sheet() {
        let marketplace = extensions(Some(ExtensionsTab::Marketplace), None);
        let sheet = extensions(Some(ExtensionsTab::Installed), Some("nyaa"));
        let mut router = RouterState::new(Route::Home);
        router.push(marketplace.clone(), point(px(0.), px(0.)));
        router.push(sheet.clone(), point(px(0.), px(120.)));
        router.push(Route::Discover, point(px(0.), px(40.)));

        assert_eq!(
            router.back(point(px(0.), px(0.))),
            Some(point(px(0.), px(40.)))
        );
        assert_eq!(router.current(), &sheet, "the open sheet comes back");
        assert_eq!(
            router.back(point(px(0.), px(40.))),
            Some(point(px(0.), px(120.)))
        );
        assert_eq!(router.current(), &marketplace, "then the plain tab");
    }

    #[test]
    fn every_route_round_trips_through_its_key() {
        for route in Route::ALL_KEYED {
            assert_eq!(
                Route::from_key(route.key()).as_ref(),
                Some(&route),
                "{route:?}"
            );
        }
        assert_eq!(Route::from_key("retired"), None, "unknown keys are ignored");
        assert_eq!(Route::from_key("manga"), None, "a retired key is ignored");
    }

    #[test]
    fn torrents_tab_is_a_deep_linkable_entry_tab() {
        let route = Route::Entry {
            id: 100,
            tab: Some(EntryTab::Torrents),
        };
        assert_eq!(route.key(), "entry");
        // A fresh visit never picks Torrents by default; an explicit pick holds.
        assert_eq!(
            EntryTab::resolve(Some(EntryTab::Torrents), false, true),
            EntryTab::Torrents
        );
        assert_eq!(
            EntryTab::resolve(Some(EntryTab::Torrents), true, true),
            EntryTab::Torrents
        );
    }

    #[test]
    fn tab_bar_shows_torrents_and_library_only_when_allowed() {
        // Overview · Library (only with files) · Torrents (#182 Q1).
        assert_eq!(
            EntryTab::visible(false, true),
            vec![EntryTab::Overview, EntryTab::Torrents]
        );
        assert_eq!(
            EntryTab::visible(true, true),
            vec![EntryTab::Overview, EntryTab::Library, EntryTab::Torrents]
        );
        assert_eq!(
            EntryTab::visible(true, false),
            vec![EntryTab::Overview, EntryTab::Library]
        );
        assert_eq!(EntryTab::visible(false, false), vec![EntryTab::Overview]);
    }

    #[test]
    fn the_default_tab_is_unchanged() {
        assert_eq!(EntryTab::resolve(None, true, true), EntryTab::Library);
        assert_eq!(EntryTab::resolve(None, false, true), EntryTab::Overview);
        // An explicit Torrents pick needs torrent streaming; Library needs files.
        assert_eq!(
            EntryTab::resolve(Some(EntryTab::Torrents), true, false),
            EntryTab::Overview
        );
        assert_eq!(
            EntryTab::resolve(Some(EntryTab::Library), false, true),
            EntryTab::Overview
        );
    }

    #[test]
    fn list_tabs_are_distinct_route_values() {
        let favourites = Route::Lists {
            status: ListTab::Custom("Favourites".to_owned()),
        };
        let watching = Route::Lists {
            status: ListTab::default(),
        };
        assert_eq!(favourites.key(), "lists", "the rail key ignores the tab");
        assert_ne!(favourites, watching, "each tab keeps its own scroll slot");
        assert_eq!(
            Route::from_key("lists"),
            Some(Route::Lists {
                status: ListTab::default()
            }),
            "a persisted Lists route restores its default tab"
        );
    }
}
