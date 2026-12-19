//! The window's root view: titlebar, rail and route view. See ARCHITECTURE §5.

use std::{collections::HashSet, path::PathBuf, rc::Rc, time::Duration};

use db::Db;
use domain::{ExtensionHealth, ExtensionId, TransferDirection};
use gpui_kit::{
    App, AppContext, ClickEvent, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    MouseButton, NavigationDirection, ObjectFit, ParentElement, Pixels, Point, Render, Resource,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task,
    TestSupportExt, WeakEntity, Window,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Sizable, TitleBar, WindowExt,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState, SelectAll},
        label::Label,
        notification::Notification,
        slider::{SliderEvent, SliderState, SliderValue},
    },
    div, img, px,
};
use metadata::{AniList, CatalogCache};
use ui_components::{
    ACCOUNT_ID, AutoNextView, BufferOverlay, BufferOverlayActions, BufferOverlayView, BufferStage,
    BufferingView, ChapterMark, LruImageCache, PLAYBACK_HUD_HEIGHT, POSTER_IMAGE_CAPACITY,
    PieceProgressView, PlaybackHud, PlaybackHudActions, PlaybackHudView, PosterGrid, RAIL_WIDTH,
    Rail, RailExpansion, RailItem, RailTone, SkipKind,
    fetch_status::{
        FetchError, error_card, fetch_loader, offline_banner, offline_empty, rate_limit_chip,
    },
};
use ui_state::{
    BadgeTone, EntryLibraryStore, EntryTab, ExtensionsStore, LibraryStore, RailBadges, Route,
    RouterState, ScanOutcome, ScanSummariesStore, ScrollRestore, SearchFilters, SettingsTab,
    TorrentStore,
    account::{AccountCommand, AccountStore},
    actions::{
        GoBack, GoForward, OpenCommandPalette, OpenLibraryExplorer, OpenSearch, PLAYER, PlayPause,
        ScanLibrary, SeekBack, SeekForward, SkipChapter, StopPlayback, WORKSPACE,
    },
    entry_store::EntryStore,
    fetch_status::{FetchCommand, FetchStatus, HOME_POSTERS, SectionStatus},
    home_store::HomeStore,
    playback_store::PlaybackStore,
};

#[cfg(debug_assertions)]
use ui_state::{
    actions::{DebugAniListUnavailable, DebugRateLimited, DebugSlowFetch},
    fetch_status::DebugFetch,
};

use ::settings::PlayerChoice;
pub use ::settings::{
    AutoSelectSettings, GeneralSettings, LibrarySettings, NetworkSettings, PlaybackSettings,
    TorrentSettings,
};
pub use settings::{
    AutoSelectServices, GeneralServices, LibraryServices, NetworkServices, PlaybackServices,
    PlaybackTestError, PlayerOption, PosterCacheAction, TorrentCacheAction, TorrentServices,
};
use settings::{PlaybackTestStatus, PosterCacheRequest, StorageStatus, TorrentCacheStatus};

mod onboarding;
mod settings;

use crate::{
    discover::{DiscoverLoader, DiscoverView},
    entry::{EntryEditor, EntryScreen, observe as observe_entry, render as render_entry},
    home::{HomeCarousels, observe as observe_home, render as render_home},
    library_explorer::LibraryExplorerScreen,
    lists::{ListsEvent, ListsScreen},
    palette::{CommandPalette, Mode, NavigationHistory, PaletteEvent},
    placeholder::{mock_media_views, placeholder},
    scan_summaries::{MediaSearchDialog, MediaSearchEvent, ScanSummariesScreen},
    schedule::{ScheduleUi, render as render_schedule},
    search::{SearchEvent, SearchScreen},
    torrents::render as render_torrents,
};

/// Height of the transparent titlebar; macOS traffic lights are centred in it.
const TITLEBAR_HEIGHT: f32 = 40.;

/// Width of the command palette dialog.
const PALETTE_WIDTH: f32 = 560.;

/// How long the pointer rests on the rail before it expands (decision #19).
pub(crate) const HOVER_OPEN_DELAY: Duration = Duration::from_millis(150);

/// Rail entries from the top, top to bottom.
const RAIL_ROUTES: [Route; 5] = [
    Route::Home,
    Route::Discover,
    Route::Torrents,
    Route::Schedule,
    Route::Account,
];
/// The system group at the rail's bottom, top to bottom.
/// The rail's system group, which never folds into "More".
pub const SYSTEM_ROUTES: [Route; 3] = [
    Route::Extensions {
        tab: None,
        extension: None,
    },
    Route::Sync,
    Route::Settings {
        tab: SettingsTab::General,
    },
];

/// The rail preferences the user can change, loaded at start and saved on
/// every change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RailPrefs {
    /// How the rail opens.
    pub mode: RailMode,
    /// Main items the user moved into "More".
    pub unpinned: Vec<Route>,
}

impl RailPrefs {
    /// Preferences with the rail opening in `mode` and `unpinned` in "More".
    pub fn new(mode: RailMode, unpinned: Vec<Route>) -> Self {
        Self { mode, unpinned }
    }
}

/// How the rail opens (decision #19).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum RailMode {
    /// It opens on hover, over the content.
    #[default]
    Hover,
    /// A toggle button opens it, and the open rail pushes the content aside.
    ClickPin,
}

/// Saves changed preferences. The shell holds the returned task, so a newer
/// save drops an older one still running.
type SavePrefs = Rc<dyn Fn(&RailPrefs, &mut App) -> Task<()>>;

/// Moves the confirmed files to the trash.
pub(crate) type TrashAction = Rc<dyn Fn(&[PathBuf], &mut App)>;

/// Sends an account command to the owner of the token.
type AccountRequest = Box<dyn Fn(AccountCommand, &mut App) -> Task<()>>;

/// The shell around every route: titlebar on top, rail on the left.
///
/// It owns the navigation history and the route view's scroll handle, so
/// leaving a route saves its offset and coming back restores it. It also
/// hosts the command palette.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the wizard's keychain availability and flags are independent shell inputs"
)]
pub struct AppShell {
    router: RouterState<Route>,
    /// Async screens emit `ContentLoaded`; subscribe the shell to call
    /// `scroll.content_loaded()` so their saved offset survives the load.
    scroll: ScrollRestore,
    focus: FocusHandle,
    shell_handle: WeakEntity<Self>,
    palette: Entity<CommandPalette>,
    _palette_events: Subscription,
    fetch_status: Entity<FetchStatus>,
    /// The Anime Entry screen's store; `show` opens the current Entry.
    entry_store: Entity<EntryStore>,
    /// The Entry list editor's UI state (the notes input).
    entry_editor: Entity<EntryEditor>,
    /// Keeps the editor sync subscribed to Entry store notifications.
    _entry_events: Subscription,
    /// The Entry's Library tab: local files as episode cards (#132).
    entry_library: Entity<EntryLibraryStore>,
    /// The Entry Torrents tab's store (#220).
    pub(crate) entry_torrents: Entity<ui_state::EntryTorrentStore>,
    /// The release-list sheet store (#221).
    release_list: Entity<ui_state::ReleaseListStore>,
    /// The AniList search behind the Library tab's Re-match (#133), built
    /// once startup has an AniList client.
    entry_rematch: Option<Entity<MediaSearchDialog>>,
    /// The Home screen's store; `show` opens Home's sections.
    home_store: Entity<HomeStore>,
    /// The one playback session, mirrored from the engine for the HUD.
    playback_store: Entity<PlaybackStore>,
    /// The HUD's focus handle, so Player key bindings apply only to it.
    hud_focus: FocusHandle,
    /// Paging state for Home's carousels.
    home_carousels: Entity<HomeCarousels>,
    /// Keeps the carousel counts subscribed to Home store notifications.
    _home_events: Subscription,
    account: Entity<AccountStore>,
    token_input: Entity<InputState>,
    /// The wizard's outbound HTTP proxy field (#363); changes save the
    /// Network tab.
    proxy_input: Entity<InputState>,
    _proxy_events: Subscription,
    login_url: SharedString,
    _account_events: Subscription,
    prefs: RailPrefs,
    save_prefs: SavePrefs,
    account_request: AccountRequest,
    account_busy: bool,
    account_task: Option<Task<()>>,
    poster_cache: PosterCacheRequest,
    storage_status: StorageStatus,
    storage_task: Option<Task<()>>,
    /// The Playback tab's current values and its composition-root callbacks.
    playback: PlaybackSettings,
    playback_services: PlaybackServices,
    /// The General tab's flag and save callback (#138).
    general: GeneralSettings,
    general_services: GeneralServices,
    /// The wizard's current step: navigation only, never a settings copy.
    onboarding_step: usize,
    /// Whether AniList login can store a token in the OS keychain (ADR 0002).
    keychain_available: bool,
    players: Vec<PlayerOption>,
    players_task: Option<Task<()>>,
    player_pick_task: Option<Task<()>>,
    player_pick_error: Option<String>,
    playback_test_status: PlaybackTestStatus,
    playback_test_task: Option<Task<()>>,
    playback_error: Option<String>,
    save_playback_task: Option<Task<()>>,
    /// The Network tab's values and its composition-root callback (#210).
    network: NetworkSettings,
    network_services: NetworkServices,
    network_error: Option<String>,
    save_network_task: Option<Task<()>>,
    /// The Torrents tab's auto-select profiles and its composition-root callback (#228).
    auto_select: AutoSelectSettings,
    auto_select_services: AutoSelectServices,
    auto_select_error: Option<String>,
    save_auto_select_task: Option<Task<()>>,
    /// The name of the auto-select profile the Torrents tab edits.
    selected_profile: String,
    /// Whether the profile rename input is shown.
    renaming_profile: bool,
    /// The text field used to rename a profile.
    rename_input: Entity<InputState>,
    /// The Library tab's values, store and composition-root callback (#127).
    library: LibrarySettings,
    library_services: LibraryServices,
    library_store: Entity<LibraryStore>,
    _library_events: Subscription,
    threshold_slider: Entity<SliderState>,
    _threshold_events: Subscription,
    library_error: Option<String>,
    library_pick_task: Option<Task<()>>,
    save_library_task: Option<Task<()>>,
    /// The Storage tab's torrent values and composition-root callbacks (#229).
    torrent: TorrentSettings,
    torrent_services: TorrentServices,
    torrent_error: Option<String>,
    torrent_pick_task: Option<Task<()>>,
    save_torrent_task: Option<Task<()>>,
    torrent_cache_status: TorrentCacheStatus,
    torrent_cache_task: Option<Task<()>>,
    /// The scan log screen, built once startup has an AniList client (#134).
    scan_summaries: Entity<ScanSummariesStore>,
    scan_summaries_screen: Option<Entity<ScanSummariesScreen>>,
    /// The Library Explorer sheet, built once startup has an AniList client.
    explorer: Entity<ui_state::LibraryExplorerStore>,
    explorer_screen: Option<Entity<LibraryExplorerScreen>>,
    /// The latest save, if it is still running.
    saving: Option<Task<()>>,
    /// Whether the rail is expanded, by hover or by the click-pin toggle.
    rail_open: bool,
    /// The pending hover open; dropping it cancels the open.
    hover_open: Option<Task<()>>,
    /// Whether the pointer is on the rail.
    rail_hovered: bool,
    /// How many of the rail's menus are open. The pointer leaves the rail
    /// for them, so a hover-opened rail waits for them to close.
    rail_menus: usize,
    /// The counts on the rail's items.
    badges: Entity<RailBadges>,
    /// The Torrent List's rows, mirrored from 4 Hz engine snapshots.
    torrent_store: Entity<TorrentStore>,
    /// The Playground tab's scratch store (#318).
    playground: Entity<ui_state::PlaygroundStore>,
    /// The installed extensions behind the Extensions screen and its badge
    /// (#312). Read by the detail page to decide whether a source exists.
    pub(crate) extensions: Entity<ExtensionsStore>,
    /// Whether the detail page's "no sources yet" panel was dismissed (#357).
    pub(crate) source_prompt_dismissed: bool,
    extensions_ui: Entity<crate::extensions::ExtensionsUi>,
    extension_details: HashSet<ExtensionId>,
    /// Incoming-torrent match review (#223).
    incoming: Entity<ui_state::IncomingStore>,
    incoming_task: Option<Task<()>>,
    /// The virtualized mock media grid behind the debug fetch-status demo:
    /// built, and shown on Home, once a debug fetch reports on it.
    home_grid: Option<Entity<PosterGrid>>,
    /// My Lists is built only when startup supplied a catalog cache.
    lists: Option<Entity<ListsScreen>>,
    lists_events: Option<Subscription>,
    /// The Discover screen, loaded stale-first when that route is shown.
    discover_view: Entity<DiscoverView>,
    /// The Schedule route's selected day and entry action (#360).
    schedule_ui: Entity<ScheduleUi>,
    /// Shared decoded-image cache for the Entry banner and carousels.
    banner_cache: Entity<LruImageCache>,
    search: Option<Entity<SearchScreen>>,
    search_events: Option<Subscription>,
}

impl std::fmt::Debug for AppShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppShell")
            .field("router", &self.router)
            .field("prefs", &self.prefs)
            .field("rail_open", &self.rail_open)
            .finish_non_exhaustive()
    }
}

impl AppShell {
    /// A shell showing the home route, focused so its key bindings apply.
    /// `save_prefs` persists preference changes and `poster_cache` handles
    /// Storage requests.
    #[expect(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        reason = "the shell receives its engine-side collaborators once"
    )]
    pub fn new(
        prefs: RailPrefs,
        playback: PlaybackSettings,
        playback_services: PlaybackServices,
        network: NetworkSettings,
        network_services: NetworkServices,
        library: LibrarySettings,
        library_services: LibraryServices,
        library_store: Entity<LibraryStore>,
        scan_summaries: Entity<ScanSummariesStore>,
        explorer: Entity<ui_state::LibraryExplorerStore>,
        fetch_status: Entity<FetchStatus>,
        account: Entity<AccountStore>,
        login_url: impl Into<SharedString>,
        save_prefs: impl Fn(&RailPrefs, &mut App) -> Task<()> + 'static,
        poster_cache: impl Fn(PosterCacheAction, &mut App) -> Task<gpui_kit::Result<u64>> + 'static,
        account_request: impl Fn(AccountCommand, &mut App) -> Task<()> + 'static,
        discover_loader: DiscoverLoader,
        entry_store: Entity<EntryStore>,
        entry_library: Entity<EntryLibraryStore>,
        home_store: Entity<HomeStore>,
        playback_store: Entity<PlaybackStore>,
        general: GeneralSettings,
        general_services: GeneralServices,
        keychain_available: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::new_with_torrent(
            prefs,
            playback,
            playback_services,
            network,
            network_services,
            library,
            library_services,
            TorrentSettings::default(),
            TorrentServices::inert(),
            AutoSelectSettings::default(),
            AutoSelectServices::inert(),
            library_store,
            scan_summaries,
            explorer,
            fetch_status,
            account,
            login_url,
            save_prefs,
            poster_cache,
            account_request,
            discover_loader,
            entry_store,
            entry_library,
            home_store,
            playback_store,
            general,
            general_services,
            keychain_available,
            window,
            cx,
        )
    }

    /// The full constructor, including the torrent controls on Storage.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        clippy::fn_params_excessive_bools,
        reason = "the shell receives its engine-side collaborators and builds every store and subscription at construction"
    )]
    pub fn new_with_torrent(
        prefs: RailPrefs,
        playback: PlaybackSettings,
        playback_services: PlaybackServices,
        network: NetworkSettings,
        network_services: NetworkServices,
        library: LibrarySettings,
        library_services: LibraryServices,
        torrent: TorrentSettings,
        torrent_services: TorrentServices,
        auto_select: AutoSelectSettings,
        auto_select_services: AutoSelectServices,
        library_store: Entity<LibraryStore>,
        scan_summaries: Entity<ScanSummariesStore>,
        explorer: Entity<ui_state::LibraryExplorerStore>,
        fetch_status: Entity<FetchStatus>,
        account: Entity<AccountStore>,
        login_url: impl Into<SharedString>,
        save_prefs: impl Fn(&RailPrefs, &mut App) -> Task<()> + 'static,
        poster_cache: impl Fn(PosterCacheAction, &mut App) -> Task<gpui_kit::Result<u64>> + 'static,
        account_request: impl Fn(AccountCommand, &mut App) -> Task<()> + 'static,
        discover_loader: DiscoverLoader,
        entry_store: Entity<EntryStore>,
        entry_library: Entity<EntryLibraryStore>,
        home_store: Entity<HomeStore>,
        playback_store: Entity<PlaybackStore>,
        general: GeneralSettings,
        general_services: GeneralServices,
        keychain_available: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let palette = cx.new(|cx| CommandPalette::new(window, cx));
        let palette_events = cx.subscribe_in(
            &palette,
            window,
            |shell, _, event: &PaletteEvent, window, cx| match event {
                PaletteEvent::GoBack => {
                    window.close_dialog(cx);
                    window.dispatch_action(Box::new(GoBack), cx);
                }
                PaletteEvent::GoForward => {
                    window.close_dialog(cx);
                    window.dispatch_action(Box::new(GoForward), cx);
                }
                PaletteEvent::Navigate(route) => {
                    window.close_dialog(cx);
                    shell.navigate(route.clone(), cx);
                }
                PaletteEvent::ScanLibrary => {
                    window.close_dialog(cx);
                    shell.start_scan(cx);
                }
                PaletteEvent::OpenExplorer => {
                    window.close_dialog(cx);
                    shell.open_explorer(&OpenLibraryExplorer, window, cx);
                }
                PaletteEvent::IncomingMagnet(text) => {
                    window.close_dialog(cx);
                    shell.open_incoming_magnet(text, cx);
                }
                PaletteEvent::DropTorrent => {
                    window.close_dialog(cx);
                    shell.drop_torrent(window, cx);
                }
                PaletteEvent::CheckExtensionUpdates => {
                    window.close_dialog(cx);
                    shell
                        .extensions
                        .update(cx, ui_state::ExtensionsStore::check_updates);
                    shell.navigate(
                        Route::Extensions {
                            tab: None,
                            extension: None,
                        },
                        cx,
                    );
                }
                PaletteEvent::AddExtensionRepository => {
                    window.close_dialog(cx);
                    shell.navigate(
                        Route::Extensions {
                            tab: Some(ui_state::ExtensionsTab::Repositories),
                            extension: None,
                        },
                        cx,
                    );
                    crate::extensions::repositories::open_add_dialog(
                        window,
                        cx,
                        shell.extensions.clone(),
                    );
                }
                PaletteEvent::InstallExtensionFromUrl => {
                    window.close_dialog(cx);
                    shell.navigate(
                        Route::Extensions {
                            tab: None,
                            extension: None,
                        },
                        cx,
                    );
                    crate::extensions::install::open_from_url(
                        window,
                        cx,
                        shell.extensions.clone(),
                        shell.shell_handle.clone(),
                    );
                }
            },
        );
        let badges = cx.new(|_| RailBadges::placeholder());
        let banner_cache = LruImageCache::new(POSTER_IMAGE_CAPACITY, cx);
        cx.observe(&badges, |_, _, cx| cx.notify()).detach();
        cx.observe(&fetch_status, |shell, status, cx| {
            if shell.home_grid.is_none() && status.read(cx).section(HOME_POSTERS).is_some() {
                shell.home_grid = Some(PosterGrid::new(mock_media_views(), cx));
            }
            let offline = status.read(cx).offline();
            shell.badges.update(cx, |badges, cx| {
                // Offline / Sync shows an Info pill while any section is
                // offline, so the blue tone has a live producer (#388).
                let current = badges.badge(&Route::Sync);
                let wanted = offline.then_some((1, BadgeTone::Info));
                if current != wanted {
                    badges.set_toned(Route::Sync, u32::from(offline), BadgeTone::Info);
                    cx.notify();
                }
            });
            cx.notify();
        })
        .detach();
        cx.observe(&account, |shell, _, cx| {
            // A platform switch is published as an account change. Refresh the
            // open list so its entries come from the new active platform.
            if let (Route::Lists { status }, Some(lists)) = (shell.route(), shell.lists.as_ref()) {
                lists.update(cx, |lists, cx| lists.set_tab(status, cx));
            }
            cx.notify();
        })
        .detach();
        let account_events = cx.subscribe_in(
            &account,
            window,
            |shell, _, command: &AccountCommand, _, cx| {
                shell.request_account(command.clone(), cx);
            },
        );
        let threshold_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(5.0)
                .default_value(f32::from(library.matching_threshold))
        });
        let threshold_events = cx.subscribe(&threshold_slider, |shell, _, event, cx| {
            if let SliderEvent::Release(SliderValue::Single(value)) = event {
                shell.library_threshold_changed(*value, cx);
            }
        });
        let library_events = cx.observe_in(&library_store, window, |shell, store, window, cx| {
            if let Some(outcome) = store.update(cx, |store, _| store.take_finish()) {
                shell.show_scan_toast(outcome, window, cx);
            }
            if let Some(error) = store.update(cx, |store, _| store.take_scan_error()) {
                window.push_notification(Notification::error(error), cx);
            }
            cx.notify();
        });
        let token_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Paste the token from AniList"));
        let proxy_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(network.http_proxy.clone().unwrap_or_default())
                .placeholder("http://host:port")
        });
        let proxy_events = cx.subscribe(&proxy_input, |shell, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                shell.onboarding_proxy_changed(cx);
            }
        });
        let rename_input = cx.new(|cx| InputState::new(window, cx).placeholder("Profile name"));
        let entry_editor = EntryEditor::new(window, cx);
        let entry_events = observe_entry(&entry_store, &entry_editor, window, cx);
        let home_carousels = HomeCarousels::new(cx);
        let home_events = observe_home(&home_store, &home_carousels, cx);
        // A list save can land after the user is back on Home: reload the
        // list sections when the Entry store changes while Home is shown.
        cx.observe(&entry_store, |shell, _, cx| {
            if shell.route() == Route::Home {
                shell.home_store.update(cx, HomeStore::reload_lists);
            }
        })
        .detach();
        cx.observe_in(&entry_library, window, |_, store, window, cx| {
            if let Some(error) = store.update(cx, |store, _| store.take_error()) {
                window.push_notification(Notification::error(error), cx);
            }
            cx.notify();
        })
        .detach();
        // The HUD is drawn from the playback store; engine events notify it
        // at most four times a second.
        cx.observe(&playback_store, |_, _, cx| cx.notify()).detach();
        // The Torrents tab's `Starting stream` rows clear when a stream stops.
        let entry_torrent_services = entry_store.read(cx).services();
        let playback_for_torrents = playback_store.clone();
        let entry_torrents = cx.new(|_| {
            ui_state::EntryTorrentStore::new(entry_torrent_services, playback_for_torrents)
        });
        {
            let entry_torrents = entry_torrents.clone();
            cx.observe(&playback_store, move |_, _, cx| {
                entry_torrents.update(cx, ui_state::EntryTorrentStore::reset_started);
            })
            .detach();
        }
        // The release-list sheet store (#221); `no peers` persists per session.
        let release_list_services = entry_store.read(cx).services();
        let release_list_playback = playback_store.clone();
        let release_list = cx
            .new(|_| ui_state::ReleaseListStore::new(release_list_services, release_list_playback));
        // Auto-select failure opens the release list automatically (#182 Q2).
        {
            cx.observe(&entry_torrents, move |shell, entry_torrents, cx| {
                let pending = entry_torrents.update(cx, |store, _cx| {
                    ui_state::entry_torrent::take_pending_open(store)
                });
                if let Some((episode, reason)) = pending
                    && let Some(window_handle) = cx.active_window()
                {
                    let _ = window_handle.update(cx, |_, window, app| {
                        shell.open_release_list(episode, Some(reason), window, app);
                    });
                }
            })
            .detach();
        }
        // Home is the first route: load it now, as `show` does on return.
        home_store.update(cx, HomeStore::open);
        let user = account.read(cx).name().map(str::to_owned);
        let discover_view = DiscoverView::new(user, discover_loader, banner_cache.clone(), cx);
        let shell = cx.entity().downgrade();
        discover_view.update(cx, |view, _| {
            view.set_on_open(move |id, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.navigate(Route::Entry { id, tab: None }, cx);
                });
            });
        });
        let schedule_shell = cx.entity().downgrade();
        let schedule_ui = cx.new(|cx| {
            ScheduleUi::new(
                &discover_view,
                move |id, _, cx| {
                    let _ = schedule_shell.update(cx, |shell, cx| {
                        shell.navigate(Route::Entry { id, tab: None }, cx);
                    });
                },
                cx,
            )
        });
        // Missed Sequels reads the signed-in account's collection, so a new
        // account replaces the old data instead of showing it under a new name.
        cx.observe(&account, |shell, account, cx| {
            let user = account.read(cx).name().map(str::to_owned);
            let reload = shell.route() == Route::Discover;
            shell.discover_view.update(cx, |view, cx| {
                if view.set_user(user) && reload {
                    view.load(cx);
                }
            });
        })
        .detach();
        let mut shell = Self {
            router: RouterState::new(if general.onboarding_completed {
                Route::Home
            } else {
                Route::Onboarding
            }),
            scroll: ScrollRestore::new(),
            focus,
            shell_handle: cx.entity().downgrade(),
            palette,
            _palette_events: palette_events,
            fetch_status,
            entry_store,
            entry_editor,
            _entry_events: entry_events,
            entry_library,
            entry_torrents,
            release_list,
            entry_rematch: None,
            home_store,
            playback_store,
            hud_focus: cx.focus_handle(),
            home_carousels,
            _home_events: home_events,
            account,
            token_input,
            proxy_input,
            _proxy_events: proxy_events,
            login_url: login_url.into(),
            _account_events: account_events,
            prefs,
            save_prefs: Rc::new(save_prefs),
            account_request: Box::new(account_request),
            account_busy: false,
            account_task: None,
            poster_cache: Box::new(poster_cache),
            storage_status: StorageStatus::Measuring,
            storage_task: None,
            playback,
            playback_services,
            general,
            general_services,
            onboarding_step: 0,
            keychain_available,
            players: Vec::new(),
            players_task: None,
            player_pick_task: None,
            player_pick_error: None,
            playback_test_status: PlaybackTestStatus::Idle,
            playback_test_task: None,
            playback_error: None,
            save_playback_task: None,
            network,
            network_services,
            network_error: None,
            save_network_task: None,
            auto_select,
            auto_select_services,
            auto_select_error: None,
            save_auto_select_task: None,
            selected_profile: ::settings::DEFAULT_PROFILE_NAME.to_owned(),
            renaming_profile: false,
            rename_input,
            library,
            library_services,
            library_store,
            _library_events: library_events,
            threshold_slider,
            _threshold_events: threshold_events,
            library_error: None,
            library_pick_task: None,
            save_library_task: None,
            torrent,
            torrent_services,
            torrent_error: None,
            torrent_pick_task: None,
            save_torrent_task: None,
            torrent_cache_status: TorrentCacheStatus::Measuring,
            torrent_cache_task: None,
            scan_summaries,
            scan_summaries_screen: None,
            explorer,
            explorer_screen: None,
            saving: None,
            rail_open: false,
            hover_open: None,
            rail_hovered: false,
            rail_menus: 0,
            badges,
            torrent_store: cx.new(|_| TorrentStore::inert()),
            extensions: cx.new(|_| ExtensionsStore::inert()),
            source_prompt_dismissed: false,
            playground: cx.new(|_| ui_state::PlaygroundStore::inert()),
            extensions_ui: cx.new(|cx| crate::extensions::ExtensionsUi::new(window, cx)),
            extension_details: HashSet::new(),
            incoming: cx.new(|_| ui_state::IncomingStore::inert()),
            incoming_task: None,
            home_grid: None,
            lists: None,
            lists_events: None,
            discover_view,
            schedule_ui,
            banner_cache,
            search: None,
            search_events: None,
        };
        // Detection is I/O, so it starts here rather than in `render()`.
        shell.request_players(cx);
        shell
    }

    /// A shell whose command palette can search the Local platform's list
    /// entries and the AniList catalog. Startup supplies both sources.
    #[expect(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        clippy::fn_params_excessive_bools,
        reason = "composition-root constructor builds every store and screen once"
    )]
    pub fn new_with_palette_sources(
        prefs: RailPrefs,
        playback: PlaybackSettings,
        playback_services: PlaybackServices,
        network: NetworkSettings,
        network_services: NetworkServices,
        library: LibrarySettings,
        library_services: LibraryServices,
        torrent: TorrentSettings,
        torrent_services: TorrentServices,
        auto_select: AutoSelectSettings,
        auto_select_services: AutoSelectServices,
        library_store: Entity<LibraryStore>,
        scan_summaries: Entity<ScanSummariesStore>,
        explorer: Entity<ui_state::LibraryExplorerStore>,
        fetch_status: Entity<FetchStatus>,
        account: Entity<AccountStore>,
        login_url: impl Into<SharedString>,
        save_prefs: impl Fn(&RailPrefs, &mut App) -> Task<()> + 'static,
        poster_cache: impl Fn(PosterCacheAction, &mut App) -> Task<gpui_kit::Result<u64>> + 'static,
        account_request: impl Fn(AccountCommand, &mut App) -> Task<()> + 'static,
        discover_loader: DiscoverLoader,
        entry_store: Entity<EntryStore>,
        entry_library: Entity<EntryLibraryStore>,
        home_store: Entity<HomeStore>,
        playback_store: Entity<PlaybackStore>,
        extensions: Entity<ExtensionsStore>,
        general: GeneralSettings,
        general_services: GeneralServices,
        keychain_available: bool,
        db: Db,
        anilist: AniList,
        catalog: CatalogCache,
        gateway: ui_state::PlatformGateway,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let explorer_folders = library.folders.clone();
        let mut shell = Self::new_with_torrent(
            prefs,
            playback,
            playback_services,
            network,
            network_services,
            library,
            library_services,
            torrent,
            torrent_services,
            auto_select,
            auto_select_services,
            library_store,
            scan_summaries,
            explorer,
            fetch_status,
            account,
            login_url,
            save_prefs,
            poster_cache,
            account_request,
            discover_loader,
            entry_store,
            entry_library,
            home_store,
            playback_store,
            general,
            general_services,
            keychain_available,
            window,
            cx,
        );
        shell.attach_extensions(extensions, cx);
        shell.palette.update(cx, |palette, _| {
            palette.attach_sources(db.clone(), anilist.clone(), gateway.clone());
        });
        let lists = ListsScreen::new(gateway, db, catalog, window, cx);
        let events = cx.subscribe(&lists, |shell, _, event: &ListsEvent, cx| {
            shell.handle_lists_event(event, cx);
        });
        cx.observe(&lists, |_, _, cx| cx.notify()).detach();
        shell.lists = Some(lists);
        shell.lists_events = Some(events);

        let summaries_handle = cx.entity().downgrade();
        let summaries = cx.new(|cx| {
            ScanSummariesScreen::new(
                shell.scan_summaries.clone(),
                anilist.clone(),
                shell.scroll.handle().clone(),
                window,
                cx,
            )
        });
        summaries.update(cx, |screen, _| {
            screen.set_on_open(move |id, _, cx| {
                let _ = summaries_handle.update(cx, |shell, cx| {
                    shell.navigate(Route::Entry { id, tab: None }, cx);
                });
            });
        });
        shell.scan_summaries_screen = Some(summaries);
        cx.observe_in(&shell.scan_summaries, window, |_, store, window, cx| {
            if let Some(error) = store.update(cx, |store, _| store.take_error()) {
                window.push_notification(Notification::error(error), cx);
            }
        })
        .detach();

        let explorer = cx.new(|cx| {
            LibraryExplorerScreen::new(
                shell.explorer.clone(),
                shell.scan_summaries.clone(),
                anilist.clone(),
                explorer_folders,
                window,
                cx,
            )
        });
        let explorer_host = cx.entity().downgrade();
        explorer.update(cx, |screen, _| {
            screen.set_on_trash(move |paths, window, cx| {
                let _ = explorer_host.update(cx, |shell, cx| {
                    let store = shell.explorer.clone();
                    let trash = Rc::new(move |paths: &[PathBuf], cx: &mut App| {
                        store.update(cx, |store, cx| store.trash(paths, cx));
                    });
                    Self::confirm_trash(paths, trash, window, cx);
                });
            });
        });
        shell.explorer_screen = Some(explorer);
        cx.observe_in(&shell.explorer, window, |_, store, window, cx| {
            if let Some(error) = store.update(cx, |store, _| store.take_error()) {
                window.push_notification(Notification::error(error), cx);
            }
        })
        .detach();

        let rematch = cx.new(|cx| MediaSearchDialog::new(window, anilist.clone(), cx));
        // The dialog is opened on one file; the match applies to the whole
        // selection, which is what the user picked Re-match for.
        cx.subscribe(&rematch, |shell, _, event, cx| {
            let MediaSearchEvent::Matched { anilist_id, .. } = event;
            shell
                .entry_library
                .update(cx, |store, cx| store.rematch(*anilist_id, cx));
        })
        .detach();
        shell.entry_rematch = Some(rematch);

        let search = SearchScreen::new(SearchFilters::default(), anilist, window, cx);
        let shell_handle = cx.entity().downgrade();
        search.update(cx, |search, _cx| {
            search.set_on_open(move |id, _, cx| {
                let _ = shell_handle.update(cx, |shell, cx| {
                    shell.navigate(Route::Entry { id, tab: None }, cx);
                });
            });
        });
        let events = cx.subscribe(&search, |shell, _, event: &SearchEvent, cx| match event {
            SearchEvent::Filters(filters) => {
                shell.navigate(Route::Search(filters.clone()), cx);
            }
            SearchEvent::Loaded => {
                shell.scroll.content_loaded();
                if let Some(search) = &shell.search {
                    let search = search.clone();
                    // Defer: a cache hit emits this while the screen is being
                    // updated from `show`, and re-entering it would panic.
                    cx.spawn(async move |_, cx| {
                        search.update(cx, SearchScreen::content_loaded);
                    })
                    .detach();
                }
            }
        });
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        shell.search = Some(search);
        shell.search_events = Some(events);
        shell
    }

    /// The route on screen.
    pub fn route(&self) -> Route {
        self.router.current().clone()
    }

    /// Uses the composition root's Extensions store and keeps the rail's
    /// Extensions badge in step with it (#312). Viewing the screen clears
    /// nothing: each count goes when its cause does.
    pub(crate) fn attach_extensions(
        &mut self,
        store: Entity<ExtensionsStore>,
        cx: &mut Context<'_, Self>,
    ) {
        let sync = |badges: &Entity<RailBadges>, store: &Entity<ExtensionsStore>, cx: &mut App| {
            let (count, tone) = store.read(cx).badge();
            badges.update(cx, |badges, cx| {
                badges.set_toned(
                    Route::Extensions {
                        tab: None,
                        extension: None,
                    },
                    count,
                    tone,
                );
                cx.notify();
            });
        };
        sync(&self.badges, &store, cx);
        crate::extensions::subscribe_toasts(&self.shell_handle, &store, cx);
        let playground = store.read(cx).playground();
        self.playground = cx.new(|_| playground);
        cx.observe(&self.playground, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&store, move |shell, store, cx| {
            sync(&shell.badges, &store, cx);
            let installed = store.read(cx);
            shell.extension_details.retain(|id| {
                installed.extension(id).is_some_and(|row| {
                    matches!(
                        row.health,
                        ExtensionHealth::Failing(_) | ExtensionHealth::AutoDisabled(Some(_))
                    )
                })
            });
            cx.notify();
        })
        .detach();
        self.palette.update(cx, |palette, _| {
            palette.attach_extensions(store.clone());
        });
        self.extensions = store;
    }

    pub(crate) fn toggle_extension_details(
        &mut self,
        id: &ExtensionId,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.extension_details.remove(id) {
            self.extension_details.insert(id.clone());
        }
        cx.notify();
    }

    /// Supplies the real Torrent store from the composition root and keeps the
    /// rail's active-torrents badge in step with it (#207 Q12).
    pub fn set_torrent_store(&mut self, store: Entity<TorrentStore>, cx: &mut Context<'_, Self>) {
        // A snapshot may have arrived before the shell existed; seed the
        // badge from it instead of waiting for the next 4 Hz change.
        let count = store.read(cx).active_count();
        self.badges.update(cx, |badges, cx| {
            badges.set_toned(Route::Torrents, count, BadgeTone::Success);
            cx.notify();
        });
        cx.observe(&store, |shell, store, cx| {
            let count = store.read(cx).active_count();
            shell.badges.update(cx, |badges, cx| {
                badges.set_toned(Route::Torrents, count, BadgeTone::Success);
                cx.notify();
            });
            cx.notify();
        })
        .detach();
        self.torrent_store = store;
        cx.notify();
    }

    /// Supplies the incoming-torrent store from the composition root (#223).
    pub fn set_incoming_store(
        &mut self,
        store: Entity<ui_state::IncomingStore>,
        cx: &mut Context<'_, Self>,
    ) {
        // The file read (#252) and later review states land off the UI
        // thread, so re-render the overlay when the store notifies.
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        self.incoming = store;
    }

    /// The incoming-torrent match-review store.
    #[must_use]
    pub fn incoming_store(&self) -> &Entity<ui_state::IncomingStore> {
        &self.incoming
    }

    /// Opens match review on a torrent already in the session (#222 Match &
    /// play, #223): match through `library::matcher`, never auto-commit.
    pub(crate) fn open_match_review(
        &mut self,
        info_hash: domain::InfoHash,
        name: String,
        files: Vec<ui_state::IncomingFile>,
        cx: &mut Context<'_, Self>,
    ) {
        let incoming = self.incoming.clone();
        incoming.update(cx, |store, cx| {
            store.review_existing(info_hash, Some(name), files, cx);
        });
        Self::open_incoming_dialog(cx);
    }

    /// Global paste interception (#209 Q1): opens the palette in `/magnet`
    /// mode with the pasted link prefilled; nothing starts until confirmed.
    pub(crate) fn open_palette_magnet(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let palette = self.palette.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(px(PALETTE_WIDTH))
                .close_button(false)
                .child(palette.clone())
        });
        let palette = self.palette.clone();
        let query = format!("/magnet {}", text.trim());
        palette.update(cx, |palette, cx| {
            palette.open_mode_prefilled(Mode::Magnet, query, window, cx);
        });
    }

    /// Validates + starts the incoming pipeline for a pasted magnet (#209).
    pub(crate) fn open_incoming_magnet(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        let incoming = self.incoming.clone();
        incoming.update(cx, |store, cx| store.open_magnet(text, cx));
        Self::open_incoming_dialog(cx);
    }

    /// Opens a `.torrent`-filtered native file picker (`/droptorrent`, #209 Q1).
    pub(crate) fn drop_torrent(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let _ = window;
        let prompt = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a .torrent".into()),
        });
        self.incoming_task = Some(cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(path) = paths.first() else {
                return;
            };
            // `.torrent`-filtered picker; reject anything else inline.
            if path.extension().and_then(|e| e.to_str()) != Some("torrent") {
                return;
            }
            let path = path.clone();
            let Ok(incoming) = shell.update(cx, |shell, _| shell.incoming.clone()) else {
                return;
            };
            incoming.update(cx, |store, cx| store.open_torrent_path(path, cx));
        }));
    }

    fn open_incoming_dialog(cx: &mut Context<'_, Self>) {
        // The overlay reads `incoming`; notify re-renders it.
        cx.notify();
    }

    /// Renders the match-review overlay when reviewing (#223).
    fn render_match_review(&mut self, cx: &mut Context<'_, Self>) -> Option<impl IntoElement> {
        let active = self.incoming.read(cx).state != ui_state::ReviewState::Idle;
        if !active {
            return None;
        }
        let incoming = self.incoming.clone();
        let playback = self.playback_store.clone();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui_kit::rgba(0x0000_0080))
                .child(
                    div()
                        .rounded_md()
                        .p_4()
                        .bg(cx.theme().colors.background)
                        .child(crate::incoming::render_review(&incoming, &playback, cx)),
                ),
        )
    }

    /// Drag-and-drop a `.torrent` onto the window (#209 Q1); other drops are
    /// ignored.
    fn drop_torrent_paths(
        &mut self,
        paths: &gpui_kit::ExternalPaths,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        for path in paths.paths() {
            if path.extension().and_then(|e| e.to_str()) == Some("torrent") {
                let path = path.clone();
                let incoming = self.incoming.clone();
                incoming.update(cx, |store, cx| store.open_torrent_path(path, cx));
                break;
            }
        }
    }

    /// Global magnet paste interception (#209 Q1, ARCHITECTURE §5): a pasted
    /// `magnet:` link while no text input has focus opens match review.
    fn intercept_magnet_paste(
        &mut self,
        action: &gpui_kit::component::input::Paste,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let _ = action;
        // A focused text input keeps its own paste.
        if window.focused_input(cx).is_some() {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            && text.trim_start().starts_with("magnet:?")
        {
            self.open_palette_magnet(&text, window, cx);
            cx.stop_propagation();
        }
    }

    /// Opens the release-list sheet for `episode` (#221), optionally with an
    /// auto-select failure reason.
    pub fn open_release_list(
        &mut self,
        episode: u32,
        failure_reason: Option<String>,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) {
        let Some(context) = self
            .entry_torrents
            .read(cx)
            .release_list_context(episode, failure_reason)
        else {
            return;
        };
        self.open_release_list_for_context(context, window, cx);
    }

    fn open_release_list_for_context(
        &self,
        context: ui_state::release_list::ReleaseListContext,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) {
        let store = self.release_list.clone();
        store.update(cx, |store, cx| store.open(context, cx));
        let screen_store = store.clone();
        let screen =
            cx.new(|cx| crate::release_list::ReleaseListScreen::new(screen_store, window, cx));
        let shell_handle = self.shell_handle.clone();
        screen.update(cx, |screen, _| {
            screen.set_on_open_extension(std::rc::Rc::new(move |id, window, cx| {
                window.close_sheet(cx);
                let _ = shell_handle.update(cx, |shell, cx| {
                    shell.navigate(
                        ui_state::Route::Extensions {
                            tab: None,
                            extension: Some(id),
                        },
                        cx,
                    );
                });
            }));
        });
        window.open_sheet(cx, move |sheet, _, _| {
            sheet
                .title("Release list")
                .w(px(760.))
                .child(screen.clone())
        });
    }

    /// The per-extension detail sheet, when the route names an installed one.
    fn extension_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let Route::Extensions { tab, extension } = self.route() else {
            return None;
        };
        // On Playground the id selects a scratch copy, not the detail sheet (#318).
        if matches!(tab, Some(ui_state::ExtensionsTab::Playground)) {
            return None;
        }
        let id = extension?;
        self.extensions.read(cx).extension(&id)?;
        Some(
            crate::extensions::detail::render_sheet(
                &self.extensions,
                &id,
                &self.shell_handle,
                window,
                cx,
            )
            .into_any_element(),
        )
    }

    /// Applies a Lists screen event: a tab pick changes the list route, and
    /// Open goes to the entry's page.
    pub(crate) fn handle_lists_event(&mut self, event: &ListsEvent, cx: &mut Context<'_, Self>) {
        match event {
            ListsEvent::SelectTab(status) => self.navigate(
                Route::Lists {
                    status: status.clone(),
                },
                cx,
            ),
            ListsEvent::Open(id) => self.navigate(Route::Entry { id: *id, tab: None }, cx),
        }
    }

    /// Opens `route`, saving the current route's scroll offset.
    pub(crate) fn navigate(&mut self, mut route: Route, cx: &mut Context<'_, Self>) {
        if let Route::Extensions { extension, .. } = &mut route
            && extension
                .as_ref()
                .is_some_and(|id| self.extensions.read(cx).extension(id).is_none())
        {
            *extension = None;
        }
        if let Route::Extensions {
            tab: Some(ui_state::ExtensionsTab::Playground),
            extension: Some(id),
        } = &route
        {
            self.playground
                .update(cx, |store, cx| store.load_installed(id, cx));
        }
        let offset = self.leaving_scroll(cx);
        let restore = self.router.push(route, offset);
        self.show(restore, cx);
    }

    /// Opens the AniList search to re-match the Library tab's selection.
    pub(crate) fn open_entry_rematch(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let first = self.entry_library.read(cx).selected().into_iter().next();
        let (Some(dialog), Some(path)) = (self.entry_rematch.clone(), first) else {
            return;
        };
        if window.has_active_dialog(cx) {
            return;
        }
        let view = dialog.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(px(480.))
                .title("Re-match selected files")
                .child(view.clone())
        });
        dialog.update(cx, |dialog, cx| dialog.open(path, window, cx));
    }

    /// Shows `tab` of the Entry on screen. A tab switch replaces the route,
    /// so Back leaves the Entry instead of stepping through its tabs.
    pub(crate) fn select_entry_tab(&mut self, tab: EntryTab, cx: &mut Context<'_, Self>) {
        if let Route::Entry { id, .. } = self.route() {
            self.router.replace(Route::Entry { id, tab: Some(tab) });
            cx.notify();
        }
        if tab == EntryTab::Torrents {
            // One batch search on first visit to the Torrents tab (#227, #182 Q4).
            self.entry_torrents
                .update(cx, ui_state::EntryTorrentStore::open_torrents_tab);
        }
    }

    /// The offset to save for the route being left. Search scrolls inside its
    /// own poster grid, not the route view.
    fn leaving_scroll(&self, cx: &mut Context<'_, Self>) -> Point<Pixels> {
        if let (Route::Search(_), Some(search)) = (&self.route(), &self.search) {
            search.read_with(cx, SearchScreen::scroll_offset)
        } else {
            self.scroll.offset()
        }
    }

    /// Runs one account command. A newer command cancels the older one; the
    /// engine publishes the resulting account event.
    fn request_account(&mut self, command: AccountCommand, cx: &mut Context<'_, Self>) {
        // Replacing the task drops and cancels an older command in flight.
        self.account_busy = true;
        let task = (self.account_request)(command, cx);
        self.account_task = Some(cx.spawn(async move |shell, cx| {
            task.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.account_busy = false;
                shell.account_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Opens the command palette in `mode`, unless a dialog is already up.
    fn open_palette(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<'_, Self>) {
        if window.has_active_dialog(cx) {
            // Only the palette itself may reselect its text: another open
            // dialog must keep its own focus (#354).
            let focused = self
                .palette
                .update(cx, |palette, cx| palette.query_focused(window, cx));
            if focused {
                self.palette
                    .update(cx, |palette, cx| palette.focus_query(window, cx));
                window.dispatch_action(Box::new(SelectAll), cx);
            }
            return;
        }
        let (can_back, can_forward) = (self.router.can_go_back(), self.router.can_go_forward());
        self.palette.update(cx, |palette, cx| {
            palette.set_history(
                NavigationHistory {
                    can_back,
                    can_forward,
                },
                cx,
            );
        });
        let palette = self.palette.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .w(px(PALETTE_WIDTH))
                .close_button(false)
                .child(palette.clone())
        });
        // After the dialog took focus, so the query field ends up with it.
        self.palette
            .update(cx, |palette, cx| palette.open(mode, window, cx));
    }

    fn open_command_palette(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_palette(Mode::Navigate, window, cx);
    }

    fn open_search(&mut self, _: &OpenSearch, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.open_palette(Mode::Search, window, cx);
    }

    fn scan_library(&mut self, _: &ScanLibrary, _: &mut Window, cx: &mut Context<'_, Self>) {
        self.start_scan(cx);
    }

    fn open_explorer(
        &mut self,
        _: &OpenLibraryExplorer,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(screen) = self.explorer_screen.clone() else {
            return;
        };
        let folders = self.library.folders.clone();
        screen.update(cx, |screen, cx| {
            screen.set_folders(folders, cx);
            screen.open(window, cx);
        });
    }

    /// The one sheet can only close after the user confirms the file count.
    /// Asks before moving `paths` to the OS trash (OD-6), naming the file
    /// count; `trash` runs only on confirm.
    pub(crate) fn confirm_trash(
        paths: Vec<PathBuf>,
        trash: TrashAction,
        window: &mut Window,
        cx: &mut App,
    ) {
        if window.has_active_dialog(cx) || paths.is_empty() {
            return;
        }
        let count = paths.len();
        window.open_dialog(cx, move |dialog, _, _| {
            let trash = Rc::clone(&trash);
            let confirm_paths = paths.clone();
            dialog.title("Move to trash").child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(Label::new(format!(
                        "Move {count} file(s) to the trash? They are not deleted permanently."
                    )))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("confirm-trash")
                                    .label("Move to trash")
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        trash(&confirm_paths, cx);
                                    }),
                            )
                            .child(Button::new("cancel-trash").label("Cancel").on_click(
                                |_, window, cx| {
                                    window.close_dialog(cx);
                                },
                            )),
                    ),
            )
        });
    }

    /// Shows the scan summary once, when the store hands over its outcome.
    /// The Scan Summaries link arrives with that route in #134.
    fn show_scan_toast(&self, outcome: ScanOutcome, window: &mut Window, cx: &mut App) {
        let failed = outcome.error.is_some();
        let message = if let Some(error) = outcome.error {
            format!("Library scan failed: {error}")
        } else {
            format!(
                "{} files matched to {} media, {} unmatched",
                outcome.files_matched,
                self.library_store
                    .read(cx)
                    .summary()
                    .map_or(0, |s| s.by_media.len()),
                outcome.files_unmatched
            )
        };
        let shell = self.shell_handle.clone();
        let notification = if failed {
            Notification::error(message)
        } else {
            Notification::success(message)
        };
        window.push_notification(
            notification.action(move |_, _, _cx| {
                let shell = shell.clone();
                Button::new("scan-summaries-link")
                    .label("Scan Summaries")
                    .on_click(move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.navigate(Route::ScanSummaries, cx);
                        });
                    })
            }),
            cx,
        );
    }

    fn go_back(&mut self, _: &GoBack, _: &mut Window, cx: &mut Context<'_, Self>) {
        self.back(cx);
    }

    /// Restores the previous route for Back and sheet dismissal.
    pub(crate) fn back(&mut self, cx: &mut Context<'_, Self>) {
        let offset = self.leaving_scroll(cx);
        let restore = self.router.back(offset);
        self.show(restore, cx);
    }

    fn dismiss_extension_sheet(
        &mut self,
        _: &gpui_kit::base::actions::Cancel,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Route::Extensions {
            tab,
            extension: Some(id),
        } = self.route()
            && tab != Some(ui_state::ExtensionsTab::Playground)
            && self.extensions.read(cx).extension(&id).is_some()
            && !gpui_kit::base::GlobalState::is_in_deferred_context(cx)
            && !window.has_active_dialog(cx)
            && !window.has_active_sheet(cx)
        {
            // The route renders this sheet directly. Its close button dispatches
            // Cancel even when the current focus is still on the shell.
            self.back(cx);
            cx.stop_propagation();
        }
    }

    fn go_forward(&mut self, _: &GoForward, _: &mut Window, cx: &mut Context<'_, Self>) {
        let offset = self.leaving_scroll(cx);
        let restore = self.router.forward(offset);
        self.show(restore, cx);
    }

    /// Scrolls the new route to its saved offset, if the route changed.
    ///
    /// [`ScrollRestore`] keeps the offset so an async screen's
    /// `ContentLoaded` can apply it again after layout clamps it.
    fn show(&mut self, restore: Option<Point<Pixels>>, cx: &mut Context<'_, Self>) {
        // Back from an Entry keeps the selected summary; only a fresh visit
        // reloads the log. The router restores the scroll offset separately.
        if self.route() == Route::ScanSummaries && restore.is_none() {
            self.scan_summaries.update(cx, ScanSummariesStore::open);
        }
        match self.route() {
            Route::Entry { id, tab } => {
                self.entry_store.update(cx, |store, cx| store.open(id, cx));
                self.entry_library
                    .update(cx, |store, cx| store.open(id, cx));
                let today = crate::entry::iso_today();
                self.entry_torrents
                    .update(cx, |store, cx| store.open(id, &today, cx));
                if tab == Some(EntryTab::Torrents) {
                    // The tab is visible on arrival; the search starts when
                    // `open` finishes loading the media (#227, #182 Q4).
                    self.entry_torrents
                        .update(cx, ui_state::EntryTorrentStore::open_torrents_tab);
                }
            }
            Route::Home => {
                self.home_store.update(cx, HomeStore::open);
            }
            Route::Schedule => {
                // The week view reads the Airing Schedule section; load it
                // here so a fresh visit does not depend on Discover (#360).
                self.discover_view.update(cx, DiscoverView::load);
            }
            Route::Torrents => {
                self.torrent_store.update(cx, TorrentStore::open);
            }
            Route::Extensions { tab, extension } => {
                self.extensions.update(cx, ExtensionsStore::refresh);
                if let Some(id) = extension
                    && tab != Some(ui_state::ExtensionsTab::Playground)
                {
                    self.extensions
                        .update(cx, |store, cx| store.load_settings(&id, cx));
                }
                if tab == Some(ui_state::ExtensionsTab::Marketplace) {
                    self.extensions
                        .update(cx, ExtensionsStore::load_marketplace);
                }
            }
            _ => {}
        }
        if let Some(offset) = restore {
            self.scroll.restore(offset);
            if self.route() == Route::Discover {
                self.discover_view.update(cx, DiscoverView::load);
            }
            if matches!(
                self.route(),
                Route::Settings {
                    tab: SettingsTab::Storage
                }
            ) {
                self.request_poster_cache(PosterCacheAction::Measure, cx);
                self.request_torrent_cache(TorrentCacheAction::Measure, cx);
            }
            if let (Route::Lists { status }, Some(lists)) = (self.route(), &self.lists) {
                lists.update(cx, |lists, cx| lists.set_tab(status, cx));
            }
            if let (Route::Search(filters), Some(search)) = (self.route(), &self.search) {
                search.update(cx, |search, cx| {
                    search.restore_scroll(offset, cx);
                    search.set_filters(filters, cx);
                });
            }
            cx.notify();
        }
    }

    /// Hover mode: opens the rail once the pointer has rested on it for
    /// [`HOVER_OPEN_DELAY`].
    fn rail_entered(&mut self, cx: &mut Context<'_, Self>) {
        self.rail_hovered = true;
        if self.prefs.mode != RailMode::Hover {
            return;
        }
        self.hover_open = Some(cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(HOVER_OPEN_DELAY).await;
            // Fails only if the shell is gone, and then there is no rail.
            let _ = shell.update(cx, AppShell::open_rail);
        }));
    }

    /// Hover mode: closes the rail as soon as the pointer leaves it, unless
    /// one of its menus is open.
    fn rail_left(&mut self, cx: &mut Context<'_, Self>) {
        self.rail_hovered = false;
        self.close_hover_rail(cx);
    }

    /// Counts a rail menu opening; the pointer leaves the rail for it.
    fn rail_menu_opened(&mut self) {
        self.rail_menus += 1;
    }

    /// Counts a rail menu closing. The last one closing with the pointer off
    /// the rail closes a hover-opened rail.
    fn rail_menu_closed(&mut self, cx: &mut Context<'_, Self>) {
        self.rail_menus = self.rail_menus.saturating_sub(1);
        self.close_hover_rail(cx);
    }

    fn close_hover_rail(&mut self, cx: &mut Context<'_, Self>) {
        if self.prefs.mode == RailMode::Hover && !self.rail_hovered && self.rail_menus == 0 {
            self.close_rail(cx);
        }
    }

    fn open_rail(&mut self, cx: &mut Context<'_, Self>) {
        self.hover_open = None;
        if !self.rail_open {
            self.rail_open = true;
            cx.notify();
        }
    }

    /// Closes the rail and drops a pending hover open.
    fn close_rail(&mut self, cx: &mut Context<'_, Self>) {
        self.hover_open = None;
        if self.rail_open {
            self.rail_open = false;
            cx.notify();
        }
    }

    fn set_rail_mode(&mut self, mode: RailMode, cx: &mut Context<'_, Self>) {
        if self.prefs.mode == mode {
            return;
        }
        self.prefs.mode = mode;
        // Each mode starts collapsed.
        self.close_rail(cx);
        self.saving = Some((self.save_prefs)(&self.prefs, cx));
        cx.notify();
    }

    /// Moves `route` into "More", or back onto the rail, and saves that.
    fn toggle_pinned(&mut self, route: Route, cx: &mut Context<'_, Self>) {
        if let Some(at) = self.prefs.unpinned.iter().position(|r| r == &route) {
            self.prefs.unpinned.remove(at);
        } else {
            self.prefs.unpinned.push(route);
        }
        self.saving = Some((self.save_prefs)(&self.prefs, cx));
        cx.notify();
    }

    fn rail_expansion(&self) -> RailExpansion {
        match (self.rail_open, self.prefs.mode) {
            (false, _) => RailExpansion::Collapsed,
            (true, RailMode::Hover) => RailExpansion::Overlay,
            (true, RailMode::ClickPin) => RailExpansion::Pushed,
        }
    }

    /// The bottom bar, present on every route while a session runs. It reads
    /// only the store; every command goes through it and out over the bridge.
    #[expect(
        clippy::too_many_lines,
        reason = "one method builds the view model, callbacks and key bindings for the bar"
    )]
    fn render_playback_hud(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let (
            state,
            preparing,
            preparing_elapsed,
            buffering,
            buffering_stats,
            details,
            chapters,
            skip,
            auto_next,
            closed,
        ) = {
            let playback = self.playback_store.read(cx);
            (
                playback.state(),
                playback.preparing(),
                playback.preparing_elapsed(),
                playback.buffering(),
                playback.buffering_stats(),
                playback.details().cloned(),
                playback.chapters().to_vec(),
                playback.skip_kind(),
                playback.auto_next(),
                playback.closed(),
            )
        };
        let poster = details
            .as_ref()
            .and_then(|details| details.poster.as_deref())
            .map(|url| Resource::Uri(url.to_owned().into()));
        let media = state.map_or(preparing.map(|preparing| preparing.media), |state| {
            Some(state.media)
        });
        let media_title = details.as_ref().map_or_else(
            || format!("Media {}", media.map_or(0, domain::MediaId::get)),
            |details| details.media_title.clone(),
        );
        let episode_title = details
            .as_ref()
            .and_then(|details| details.episode_title.clone());

        // A torrent stream renders in this same slot while it prepares, on
        // any screen; the app stays usable (#182 Q8).
        if let Some(preparing) = preparing {
            let view = BufferOverlayView {
                poster,
                media_title: media_title.into(),
                episode: Some(preparing.episode),
                episode_title: episode_title.map(Into::into),
                stage: match preparing.stage {
                    domain::PrepareStage::Peers => BufferStage::Peers,
                    domain::PrepareStage::Buffering => BufferStage::Buffering,
                    _ => BufferStage::Metadata,
                },
                head: PieceProgressView {
                    done: preparing.head.done,
                    total: preparing.head.total,
                },
                tail: PieceProgressView {
                    done: preparing.tail.done,
                    total: preparing.tail.total,
                },
                peers: preparing.peers,
                download_bps: preparing.download_bps,
                elapsed: preparing_elapsed,
                no_peers: preparing.no_peers,
            };
            let shell = self.shell_handle.clone();
            let preparing_episode = preparing.episode;
            let actions = BufferOverlayActions::new()
                .on_cancel({
                    let store = self.playback_store.clone();
                    move |_, cx| store.update(cx, PlaybackStore::stop)
                })
                .on_choose_another(move |window, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        // The dead release is marked `no peers` for the
                        // rest of the app session (#182 Q9).
                        let dead =
                            shell
                                .playback_store
                                .read(cx)
                                .current_source()
                                .and_then(|source| match source {
                                    domain::StreamSource::Torrent { info_hash, .. } => {
                                        Some(info_hash.to_string())
                                    }
                                    _ => None,
                                });
                        let episode = preparing_episode;
                        shell.playback_store.update(cx, PlaybackStore::stop);
                        let id = shell.entry_store.read(cx).current_id().or_else(|| {
                            match shell.route() {
                                Route::Entry { id, .. } => Some(id),
                                _ => None,
                            }
                        });
                        if let Some(hash) = &dead {
                            shell
                                .release_list
                                .update(cx, |store, cx| store.mark_no_peers(hash, cx));
                        }
                        let Some(id) = id else {
                            return;
                        };
                        shell.navigate(
                            Route::Entry {
                                id,
                                tab: Some(ui_state::EntryTab::Torrents),
                            },
                            cx,
                        );
                        // Open the release-list sheet for that episode (#182 Q9).
                        shell.open_release_list(episode, None, window, cx);
                    });
                });
            return Some(
                div()
                    .id("playback-hud")
                    .test_support()
                    .child(BufferOverlay::new("playback-hud-bar", view, actions))
                    .into_any_element(),
            );
        }

        let Some(state) = state else {
            return closed.then(|| {
                div()
                    .id("playback-hud-closed")
                    .test_support()
                    .h(px(PLAYBACK_HUD_HEIGHT))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_t_1()
                    .border_color(cx.theme().colors.border)
                    .bg(cx.theme().colors.sidebar)
                    .child(Label::new("Player closed"))
                    .into_any_element()
            });
        };

        let view = PlaybackHudView {
            poster,
            media_title: media_title.into(),
            episode: Some(state.episode),
            episode_title: episode_title.map(Into::into),
            player: self.player_name().into(),
            position: state.position,
            duration: state.duration,
            paused: state.paused,
            chapters: chapters
                .iter()
                .map(|chapter| ChapterMark {
                    start: chapter.start,
                })
                .collect(),
            skip: skip.map(|kind| match kind {
                domain::ChapterKind::Ending => SkipKind::Ending,
                _ => SkipKind::Opening,
            }),
            auto_next: auto_next.map(|next| AutoNextView {
                episode: next.episode,
                remaining: next.remaining,
            }),
            buffering: buffering.then(|| {
                let (peers, download_bps) = buffering_stats;
                BufferingView {
                    peers,
                    download_bps,
                }
            }),
        };
        let store = self.playback_store.clone();
        let actions = PlaybackHudActions::new()
            .on_toggle_pause({
                let store = store.clone();
                move |_, cx| store.update(cx, PlaybackStore::toggle_pause)
            })
            .on_seek({
                let store = store.clone();
                move |seconds, _, cx| store.update(cx, |store, cx| store.seek_to(seconds, cx))
            })
            .on_skip_back({
                let store = store.clone();
                move |_, cx| store.update(cx, |store, cx| store.seek_by(-10., cx))
            })
            .on_skip_forward({
                let store = store.clone();
                move |_, cx| store.update(cx, |store, cx| store.seek_by(10., cx))
            })
            .on_stop({
                let store = store.clone();
                move |_, cx| store.update(cx, PlaybackStore::stop)
            })
            .on_skip({
                let store = store.clone();
                move |_, cx| store.update(cx, PlaybackStore::skip_chapter)
            })
            .on_play_next({
                let store = store.clone();
                move |_, cx| store.update(cx, PlaybackStore::play_next_now)
            })
            .on_cancel_auto_next(move |_, cx| store.update(cx, PlaybackStore::cancel_auto_next));

        Some(
            div()
                .id("playback-hud")
                .test_support()
                .track_focus(&self.hud_focus)
                .key_context(PLAYER)
                .on_action(cx.listener(|shell, _: &PlayPause, _, cx| {
                    shell.playback_store.update(cx, PlaybackStore::toggle_pause);
                }))
                .on_action(cx.listener(|shell, _: &SeekBack, _, cx| {
                    shell
                        .playback_store
                        .update(cx, |store, cx| store.seek_by(-10., cx));
                }))
                .on_action(cx.listener(|shell, _: &SeekForward, _, cx| {
                    shell
                        .playback_store
                        .update(cx, |store, cx| store.seek_by(10., cx));
                }))
                .on_action(cx.listener(|shell, _: &StopPlayback, _, cx| {
                    shell.playback_store.update(cx, PlaybackStore::stop);
                }))
                .on_action(cx.listener(|shell, _: &SkipChapter, _, cx| {
                    shell.playback_store.update(cx, PlaybackStore::skip_chapter);
                }))
                .on_click(cx.listener(|shell, _, window, cx| {
                    window.focus(&shell.hud_focus.clone(), cx);
                }))
                .child(PlaybackHud::new(
                    "playback-hud-bar",
                    view,
                    actions,
                    window,
                    cx,
                ))
                .into_any_element(),
        )
    }

    /// The player named in Settings, resolved against detected players.
    fn player_name(&self) -> String {
        match &self.playback.player {
            PlayerChoice::Auto => self
                .players
                .first()
                .map_or_else(|| "Auto".to_owned(), |player| player.label.to_string()),
            PlayerChoice::Installed { kind } | PlayerChoice::Custom { kind, .. } => self
                .players
                .iter()
                .find(|player| player.kind == *kind)
                .map_or_else(
                    || kind.label().to_owned(),
                    |player| player.label.to_string(),
                ),
        }
    }

    /// The Account page: active platform, connection state and the same
    /// AniList connect/sign-out commands the Settings tab uses (#364).
    #[expect(
        clippy::too_many_lines,
        reason = "one renderer shows the account identity, status and all connect actions"
    )]
    fn render_account(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let login_account = self.account.clone();
        let signout_account = self.account.clone();
        let token = self.token_input.clone();
        let login_url = self.login_url.clone();
        let logged_in = self.account.read(cx).is_logged_in();
        let expired = self.account.read(cx).expired();
        let name = self.account.read(cx).name().unwrap_or("Guest").to_owned();
        let avatar = self.account.read(cx).avatar().map(SharedString::from);
        let error = self.account.read(cx).error().map(str::to_owned);
        let busy = self.account_busy;
        let status = if expired {
            "AniList token expired — read-only until you reconnect"
        } else if logged_in {
            "Connected to AniList"
        } else {
            "Local — account-free tracking"
        };
        let advanced = self.shell_handle.clone();
        div()
            .id("account-screen")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .bg(colors.background)
            .child(Label::new("Account").text_xl())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(avatar.map_or_else(
                        || div().w(px(56.)).h(px(56.)).rounded_full().bg(colors.accent),
                        |url| {
                            div().child(
                                img(url)
                                    .w(px(56.))
                                    .h(px(56.))
                                    .rounded_full()
                                    .object_fit(ObjectFit::Cover)
                                    .id("account-avatar")
                                    .test_support(),
                            )
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(Label::new(name))
                            .child(Label::new(status).text_color(colors.muted_foreground)),
                    ),
            )
            .children(error.map(|message| Label::new(message).text_sm()))
            .child(Input::new(&token).aria_label("AniList token"))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        Button::new("account-open-anilist")
                            .label("Open AniList")
                            .on_click(move |_, _, cx| cx.open_url(&login_url)),
                    )
                    .child(
                        Button::new("account-connect")
                            .label(if busy {
                                "Connecting…"
                            } else {
                                "Connect AniList"
                            })
                            .disabled(busy)
                            .on_click(move |_, _, cx| {
                                let pasted = token.read(cx).value().to_string();
                                login_account.update(cx, |_, cx| {
                                    AccountStore::request(AccountCommand::Login(pasted), cx);
                                });
                            }),
                    )
                    .children(logged_in.then(|| {
                        Button::new("account-disconnect")
                            .label("Disconnect")
                            .disabled(busy)
                            .on_click(move |_, _, cx| {
                                signout_account.update(cx, |_, cx| {
                                    AccountStore::request(AccountCommand::SignOut, cx);
                                });
                            })
                    })),
            )
            .child(
                Button::new("account-advanced")
                    .label("Advanced list transfer in Settings")
                    .on_click(move |_, _, cx| {
                        let _ = advanced.update(cx, |shell, cx| {
                            shell.navigate(
                                Route::Settings {
                                    tab: SettingsTab::Account,
                                },
                                cx,
                            );
                        });
                    }),
            )
    }

    fn render_titlebar(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        TitleBar::new()
            .h(px(TITLEBAR_HEIGHT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("back")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronLeft)
                            .disabled(!self.router.can_go_back())
                            .on_click(cx.listener(|shell, _: &ClickEvent, window, cx| {
                                shell.go_back(&GoBack, window, cx);
                            })),
                    )
                    .child(
                        Button::new("forward")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronRight)
                            .disabled(!self.router.can_go_forward())
                            .on_click(cx.listener(|shell, _: &ClickEvent, window, cx| {
                                shell.go_forward(&GoForward, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_center()
                    .child(search_pill(cx)),
            )
            .children(self.fetch_status.read(cx).countdown().map(rate_limit_chip))
    }

    fn render_rail(&self, cx: &mut Context<'_, Self>) -> Rail {
        let current = self.router.current().clone();
        let badges = self.badges.read(cx);
        let item = |route: &Route| RailItem {
            id: rail_id(route).into(),
            label: title(route),
            icon: icon(route),
            active: route == &current
                || matches!(
                    (route, &current),
                    (Route::Settings { .. }, Route::Settings { .. })
                        | (Route::Extensions { .. }, Route::Extensions { .. })
                ),
            badge: badges
                .badge(route)
                .map(|(count, tone)| (count, rail_tone(tone))),
            pinned: !self.prefs.unpinned.contains(route),
        };
        let items = RAIL_ROUTES.iter().map(&item).collect();
        let system = SYSTEM_ROUTES.iter().map(&item).collect();
        let shell = cx.entity().downgrade();
        let pin_shell = shell.clone();
        let menu_shell = shell.clone();
        let account_name = self.account.read(cx).name().unwrap_or("Guest").to_owned();
        let rail = Rail::new(items, system, account_name, move |id, _, cx| {
            if id.as_ref() == ACCOUNT_ID {
                let _ = shell.update(cx, |shell, cx| shell.navigate(Route::Account, cx));
                return;
            }
            if let Some(route) = route_for(id) {
                // The shell outlives its rail, so the update fails only
                // while the window is closing.
                let _ = shell.update(cx, |shell, cx| shell.navigate(route, cx));
            }
        })
        .on_pin_toggle(move |id, _, cx| {
            if let Some(route) = route_for(id) {
                // Fails only while the window is closing.
                let _ = pin_shell.update(cx, |shell, cx| shell.toggle_pinned(route, cx));
            }
        })
        .on_menu(move |open, cx| {
            // Fails only while the window is closing.
            let _ = menu_shell.update(cx, |shell, cx| {
                if *open {
                    shell.rail_menu_opened();
                } else {
                    shell.rail_menu_closed(cx);
                }
            });
        })
        .expansion(self.rail_expansion());
        match self.prefs.mode {
            RailMode::Hover => rail.on_hover(cx.listener(|shell, hovered: &bool, _, cx| {
                if *hovered {
                    shell.rail_entered(cx);
                } else {
                    shell.rail_left(cx);
                }
            })),
            RailMode::ClickPin => {
                let shell = cx.entity().downgrade();
                rail.on_toggle(move |_, cx| {
                    // Fails only while the window is closing.
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.rail_open {
                            shell.close_rail(cx);
                        } else {
                            shell.open_rail(cx);
                        }
                    });
                })
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one renderer lists every route's view and its fallback"
    )]
    fn render_route(&self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let route = self.route();
        let route_view = div()
            .id("route-view")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .test_support();
        match &route {
            Route::Settings { tab } => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(self.render_settings(*tab, cx))
                .into_any_element(),
            Route::Onboarding => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(onboarding::render(self, cx))
                .into_any_element(),
            Route::Home => {
                let mut home = route_view
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(self.scroll.handle());
                // The debug fetch-status demo grid appears, above the
                // widgets, once a debug fetch has reported on it.
                if let Some(grid) = self.home_grid.clone() {
                    home = home.child(
                        div()
                            .flex_none()
                            .h(px(480.))
                            .child(self.render_home_posters(grid, cx)),
                    );
                }
                home.child(render_home(
                    &self.home_store,
                    &self.home_carousels,
                    &self.banner_cache,
                    &self.library_store,
                    &self.playback_store,
                    cx,
                ))
                .into_any_element()
            }
            Route::Search(_) => match &self.search {
                Some(search) => route_view.child(search.clone()).into_any_element(),
                None => route_view
                    .overflow_y_scroll()
                    .track_scroll(self.scroll.handle())
                    .child(placeholder(
                        title(&route),
                        rows(&route),
                        colors.muted_foreground,
                    ))
                    .into_any_element(),
            },
            Route::Lists { .. } => match &self.lists {
                Some(lists) => route_view.child(lists.clone()).into_any_element(),
                None => route_view
                    .overflow_y_scroll()
                    .track_scroll(self.scroll.handle())
                    .child(placeholder(
                        title(&route),
                        rows(&route),
                        colors.muted_foreground,
                    ))
                    .into_any_element(),
            },
            Route::Discover => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(self.discover_view.clone())
                .into_any_element(),
            Route::Schedule => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(render_schedule(&self.schedule_ui, cx))
                .into_any_element(),
            Route::Entry { id, tab } => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(render_entry(
                    &EntryScreen {
                        store: &self.entry_store,
                        editor: &self.entry_editor,
                        library: &self.entry_library,
                        playback: &self.playback_store,
                        torrents: &self.entry_torrents,
                        cache: &self.banner_cache,
                        extensions: &self.extensions,
                        source_prompt_dismissed: self.source_prompt_dismissed,
                    },
                    *id,
                    *tab,
                    cx,
                ))
                .into_any_element(),
            Route::Torrents => route_view
                .child(render_torrents(
                    &self.torrent_store,
                    &self.playback_store,
                    &self.shell_handle,
                    cx,
                ))
                .into_any_element(),
            Route::ScanSummaries => match &self.scan_summaries_screen {
                Some(screen) => route_view.child(screen.clone()).into_any_element(),
                None => route_view
                    .overflow_y_scroll()
                    .track_scroll(self.scroll.handle())
                    .child(placeholder(
                        title(&route),
                        rows(&route),
                        colors.muted_foreground,
                    ))
                    .into_any_element(),
            },
            Route::Extensions { tab, .. } => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(crate::extensions::render(
                    &self.extensions,
                    &self.extensions_ui,
                    &self.extension_details,
                    *tab,
                    &self.shell_handle,
                    &self.playground,
                    window,
                    cx,
                ))
                .into_any_element(),
            Route::Account => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(self.render_account(cx))
                .into_any_element(),
            route @ Route::Sync => route_view
                .overflow_y_scroll()
                .track_scroll(self.scroll.handle())
                .child(placeholder(
                    title(route),
                    rows(route),
                    colors.muted_foreground,
                ))
                .into_any_element(),
        }
    }

    #[cfg(debug_assertions)]
    fn debug_fetch(&self, fetch: DebugFetch, cx: &mut Context<'_, Self>) {
        self.fetch_status.update(cx, |_, cx| {
            FetchStatus::request(FetchCommand::Debug(fetch), cx);
        });
    }

    fn render_home_posters(
        &self,
        grid: Entity<PosterGrid>,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let state = self.fetch_status.read(cx).section(HOME_POSTERS);
        let retry = cx.listener(|shell, _: &ClickEvent, _, cx| {
            shell.fetch_status.update(cx, |_, cx| {
                FetchStatus::request(FetchCommand::Retry(HOME_POSTERS), cx);
            });
        });
        match state {
            Some(SectionStatus::Failed(detail)) => div().px_8().child(error_card(
                "fetch-error",
                FetchError::Request(detail),
                retry,
            )),
            Some(SectionStatus::AniListUnavailable) => div().px_8().child(error_card(
                "fetch-error",
                FetchError::AniListUnavailable,
                retry,
            )),
            Some(SectionStatus::OfflineEmpty) => {
                div().px_8().child(offline_empty("offline-empty", retry))
            }
            Some(SectionStatus::OfflineCached(age)) => div()
                .flex()
                .flex_col()
                .size_full()
                .child(div().px_8().pb_4().child(offline_banner(age.as_str())))
                .child(div().flex_1().min_h_0().child(grid)),
            _ => div()
                .flex()
                .flex_col()
                .size_full()
                .child(div().flex_1().min_h_0().child(grid)),
        }
    }
}

#[cfg(test)]
impl AppShell {
    /// The Entry store, for screen tests that exercise Entry actions.
    pub(crate) fn entry_store(&self) -> &Entity<EntryStore> {
        &self.entry_store
    }

    /// The Entry editor, for screen tests that exercise carousel actions.
    pub(crate) fn entry_editor(&self) -> &Entity<EntryEditor> {
        &self.entry_editor
    }

    /// The banner cache shared with Entry's banner and carousels.
    pub(crate) fn banner_cache(&self) -> &Entity<LruImageCache> {
        &self.banner_cache
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let expiring = self.account.read(cx).expiring();
        let expired = self.account.read(cx).expired();
        let prompt = if expired {
            Some(AccountPrompt::Expired)
        } else {
            expiring.then_some(AccountPrompt::Expiring)
        };
        let transfer = self.account.read(cx).transfer_preview().cloned();
        let body = div().flex_1().min_h_0().relative().flex();
        // Onboarding is a focused setup flow: it owns the whole window, with
        // no sidebar to click away from the remaining steps.
        let body = if self.route() == Route::Onboarding {
            body.child(self.render_route(window, cx))
        } else {
            let rail = self.render_rail(cx);
            // Pushed, the rail is in the layout. Otherwise its slot stays
            // collapsed-width and the rail is drawn after the route view, so an
            // expanded rail covers the content without moving it.
            if self.prefs.mode == RailMode::ClickPin {
                body.child(rail).child(self.render_route(window, cx))
            } else {
                body.child(div().flex_none().w(px(RAIL_WIDTH)).h_full())
                    .child(self.render_route(window, cx))
                    .child(div().absolute().top_0().left_0().h_full().child(rail))
            }
        };
        let shell = div()
            .id("shell")
            .track_focus(&self.focus)
            .key_context(WORKSPACE)
            .on_drop(
                cx.listener(|shell, paths: &gpui_kit::ExternalPaths, window, cx| {
                    shell.drop_torrent_paths(paths, window, cx);
                }),
            )
            .capture_action(cx.listener(Self::intercept_magnet_paste))
            .capture_action(cx.listener(Self::dismiss_extension_sheet))
            .on_action(cx.listener(Self::go_back))
            .on_action(cx.listener(Self::go_forward))
            .on_action(cx.listener(Self::open_command_palette))
            .on_action(cx.listener(Self::open_search))
            .on_action(cx.listener(Self::scan_library))
            .on_action(cx.listener(Self::open_explorer))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|shell, _, window, cx| shell.go_back(&GoBack, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|shell, _, window, cx| shell.go_forward(&GoForward, window, cx)),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(self.render_titlebar(cx))
            .children(self.fetch_status.read(cx).loading().then(fetch_loader))
            .children(prompt.map(|prompt| account_banner(cx, prompt)))
            .children(transfer.map(|preview| transfer_banner(cx, preview.direction)))
            .child(body)
            .children(self.extension_sheet(window, cx))
            .children(self.render_match_review(cx))
            .children(self.render_playback_hud(window, cx));
        #[cfg(debug_assertions)]
        let shell = shell
            .on_action(cx.listener(|shell, _: &DebugSlowFetch, _, cx| {
                shell.debug_fetch(DebugFetch::Slow, cx);
            }))
            .on_action(cx.listener(|shell, _: &DebugRateLimited, _, cx| {
                shell.debug_fetch(DebugFetch::RateLimited, cx);
            }))
            .on_action(cx.listener(|shell, _: &DebugAniListUnavailable, _, cx| {
                shell.debug_fetch(DebugFetch::Unavailable, cx);
            }));
        shell
    }
}

/// The search pill; a click opens the command palette.
fn search_pill(cx: &mut Context<'_, AppShell>) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .id("search-pill")
        .w_full()
        .max_w(px(320.))
        .min_w_0()
        .overflow_hidden()
        .h(px(28.))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .rounded_full()
        .bg(theme.sidebar)
        .border_1()
        .border_color(theme.border)
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(Icon::new(IconName::Search).small())
        .child("Search")
        .cursor_pointer()
        .on_click(cx.listener(|shell, _: &ClickEvent, window, cx| {
            shell.open_palette(Mode::Navigate, window, cx);
        }))
        .test_support()
}

/// Urgency of the account's re-login prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccountPrompt {
    /// The token still works, but is close to expiry.
    Expiring,
    /// The token has expired and AniList is read-only.
    Expired,
}

/// A shell-wide re-login prompt while the token is expiring or expired.
fn account_banner(cx: &mut Context<'_, AppShell>, prompt: AccountPrompt) -> impl IntoElement {
    let shell = cx.entity().downgrade();
    let colors = cx.theme().colors;
    div()
        .id("account-banner")
        .test_support()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_8()
        .py_2()
        .bg(colors.accent)
        .text_color(colors.accent_foreground)
        .child(
            Label::new(match prompt {
                AccountPrompt::Expired => "AniList is read-only until you log in again",
                AccountPrompt::Expiring => {
                    "AniList token expires soon — log in again to keep syncing"
                }
            })
            // Label paints its own colour, so the parent's inherited one is not enough.
            .text_color(colors.accent_foreground),
        )
        .child(
            Button::new("account-banner-open")
                .label("Log in again")
                .on_click(move |_, _, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.navigate(
                            Route::Settings {
                                tab: SettingsTab::Account,
                            },
                            cx,
                        );
                    });
                }),
        )
}

/// A shell-wide prompt to review a list transfer offered on connect or
/// sign-out. The preview itself lives in Settings → Account.
fn transfer_banner(
    cx: &mut Context<'_, AppShell>,
    direction: TransferDirection,
) -> impl IntoElement {
    let shell = cx.entity().downgrade();
    let colors = cx.theme().colors;
    div()
        .id("transfer-banner")
        .test_support()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_8()
        .py_2()
        .bg(colors.accent)
        .text_color(colors.accent_foreground)
        .child(
            Label::new(format!(
                "{} lists are ready to transfer — review the preview",
                direction.source_label()
            ))
            .text_color(colors.accent_foreground),
        )
        .child(
            Button::new("transfer-banner-open")
                .label("Review transfer")
                .on_click(move |_, _, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.navigate(
                            Route::Settings {
                                tab: SettingsTab::Account,
                            },
                            cx,
                        );
                    });
                }),
        )
}

/// The route whose rail item has the element id `id`.
fn route_for(id: &str) -> Option<Route> {
    Route::ALL
        .iter()
        .find(|route| rail_id(route) == id)
        .cloned()
}

/// The element id of `route`'s rail item.
fn rail_id(route: &Route) -> String {
    format!("rail-{}", route.key())
}

/// The rail's colour for a badge tone.
fn rail_tone(tone: BadgeTone) -> RailTone {
    match tone {
        BadgeTone::Info => RailTone::Info,
        BadgeTone::Success => RailTone::Success,
        BadgeTone::Accent => RailTone::Accent,
        BadgeTone::Danger => RailTone::Danger,
    }
}

pub(crate) fn title(route: &Route) -> SharedString {
    match route {
        Route::Onboarding => "Setup",
        Route::Home => "Home",
        Route::Entry { .. } => "Entry",
        Route::Discover => "Discover",
        Route::Lists { .. } => "My Lists",
        Route::Search(_) => "Advanced Search",
        Route::Schedule => "Schedule",
        Route::Torrents => "Downloads",
        Route::ScanSummaries => "Scan Summaries",
        Route::Extensions { .. } => "Extensions",
        Route::Sync => "Offline / Sync",
        Route::Account => "Account",
        Route::Settings { .. } => "Settings",
    }
    .into()
}

/// Discover gets a long list so scroll restore can be tried by hand.
fn rows(route: &Route) -> usize {
    match route {
        Route::Discover => 100,
        Route::Onboarding
        | Route::Entry { .. }
        | Route::Home
        | Route::Lists { .. }
        | Route::Search(_)
        | Route::Schedule
        | Route::Torrents
        | Route::ScanSummaries
        | Route::Extensions { .. }
        | Route::Sync
        | Route::Account
        | Route::Settings { .. } => 0,
    }
}

pub(crate) fn icon(route: &Route) -> IconName {
    match route {
        Route::Onboarding | Route::Home => IconName::House,
        Route::Entry { .. } => IconName::Clapperboard,
        Route::Discover => IconName::Compass,
        Route::Lists { .. } => IconName::List,
        Route::Search(_) => IconName::Search,
        Route::Schedule => IconName::Calendar,
        Route::Torrents => IconName::Download,
        Route::ScanSummaries | Route::Sync => IconName::FolderSync,
        Route::Extensions { .. } => IconName::Puzzle,
        Route::Account => IconName::CircleUser,
        Route::Settings { .. } => IconName::Settings,
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::indexing_slicing,
        reason = "test fixtures are indexed by fixed JSON keys"
    )]

    use std::{
        cell::{Cell, RefCell},
        path::PathBuf,
        rc::Rc,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use crate::discover::{
        DiscoverSection, DiscoverStore, DiscoverUpdate, Section, SectionEntries, test_media,
    };
    use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
    use domain::{
        AniListAccountState, AniListWait, AppEvent, MediaId, PieceProgress, PlaybackState,
        PrepareStage, Preparing, SectionFetch,
    };
    use gpui_kit::{
        App, AppContext, Background, Bounds, Entity, MouseButton, NavigationDirection, Pixels,
        Point, ScrollDelta, Task, TestAppContext, VisualTestContext, WindowBounds, WindowHandle,
        WindowOptions,
        base::Root,
        component::{ActiveTheme, WindowExt},
        point, px, rgb, size,
        test::{ClickOptions, TestEventExt, TestWindowExt},
    };
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use ui_state::entry_store::EntryStore;
    use ui_state::home_store::HomeStore;
    use ui_state::test_support::{PlaybackCall, PlaybackServices, pending_services};
    use ui_state::{
        PlatformGateway, PlaybackStore, Route, SearchFilters, SettingsTab,
        account::{AccountCommand, AccountStore},
        actions::OpenCommandPalette,
        bridge::BridgeError,
        events::{Sender, channel, start_pump},
        fetch_status::{FetchCommand, FetchStatus, HOME_POSTERS},
    };

    use super::{
        AppShell, HOVER_OPEN_DELAY, PosterCacheAction, RailMode, RailPrefs, SearchScreen,
        TorrentCacheAction, TorrentServices, TorrentSettings,
    };
    use crate::lists::ListsEvent;
    use crate::palette::Mode;

    // Must match `NAVIGATION_KEYS` in ui-state's actions.rs.
    #[cfg(target_os = "macos")]
    const BACK_KEY: &str = "cmd-[";
    #[cfg(not(target_os = "macos"))]
    const BACK_KEY: &str = "ctrl-[";
    #[cfg(target_os = "macos")]
    const FORWARD_KEY: &str = "cmd-]";
    #[cfg(not(target_os = "macos"))]
    const FORWARD_KEY: &str = "ctrl-]";
    // Must match `PALETTE_KEY` in ui-state's actions.rs.
    #[cfg(target_os = "macos")]
    const PALETTE_KEY: &str = "cmd-j";
    #[cfg(not(target_os = "macos"))]
    const PALETTE_KEY: &str = "ctrl-j";
    // Must match `SEARCH_KEYS` in ui-state's actions.rs (#354).
    #[cfg(target_os = "macos")]
    const SEARCH_KEY: &str = "cmd-k";
    #[cfg(not(target_os = "macos"))]
    const SEARCH_KEY: &str = "ctrl-k";
    #[cfg(target_os = "macos")]
    const SEARCH_ALIAS_KEY: &str = "cmd-p";
    #[cfg(not(target_os = "macos"))]
    const SEARCH_ALIAS_KEY: &str = "ctrl-p";

    const COLLAPSED: Pixels = px(64.);
    const EXPANDED: Pixels = px(260.);

    /// Whether a quad of `color` was painted at `bounds`. Quad bounds are in
    /// scaled pixels, so convert before comparing with a debug selector's
    /// unscaled bounds; allow a pixel of rounding.
    /// An accent banner paints brand purple and its labels use near-white text.
    fn assert_accent_banner(cx: &mut TestAppContext, shell: &Shell, id: &'static str) {
        let bounds = cx
            .update_window(shell.window.into(), |_, window, _| {
                window.try_find(id).map(|el| el.bounds())
            })
            .expect("the shell window")
            .expect("the banner's bounds");
        let mut view = VisualTestContext::from_window(shell.window.into(), cx);
        assert!(
            painted_at(&mut view, 0x61_52_DF, bounds),
            "the banner paints the brand purple"
        );
        let foreground = cx.update(|cx| cx.theme().colors.accent_foreground);
        assert_eq!(
            foreground,
            rgb(0xF7_F6_FF).into(),
            "banner labels use near-white lavender text on purple"
        );
    }

    fn painted_at(cx: &mut VisualTestContext, color: u32, bounds: Bounds<Pixels>) -> bool {
        let background: Background = rgb(color).into();
        cx.update(|window, _| {
            let scale = window.scale_factor();
            window.painted_quads().into_iter().any(|quad| {
                if quad.background != background {
                    return false;
                }
                let quad = quad.bounds.map(|value| px(value.0 / scale));
                let near = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() < 1.0;
                near(quad.origin.x, bounds.origin.x)
                    && near(quad.origin.y, bounds.origin.y)
                    && near(quad.size.width, bounds.size.width)
                    && near(quad.size.height, bounds.size.height)
            })
        })
    }

    struct Shell {
        window: WindowHandle<Root>,
        view: Entity<AppShell>,
        /// Every preference set the shell asked to save, oldest first.
        saved: Rc<RefCell<Vec<RailPrefs>>>,
        /// Every account the Discover loader was given, oldest first.
        users: Rc<RefCell<Vec<Option<String>>>>,
        /// Every account command emitted by the shell, oldest first.
        commands: Rc<RefCell<Vec<AccountCommand>>>,
        /// Every torrent settings save requested by the shell, oldest first.
        torrent_saved: Rc<RefCell<Vec<TorrentSettings>>>,
    }

    impl Shell {
        fn open(cx: &mut TestAppContext) -> Self {
            Self::open_with(cx, RailPrefs::default())
        }

        fn open_with(cx: &mut TestAppContext, prefs: RailPrefs) -> Self {
            Self::open_state(cx, prefs, None)
        }

        fn open_with_account(cx: &mut TestAppContext, session: AniListAccountState) -> Self {
            Self::open_state(cx, RailPrefs::default(), Some(session))
        }

        /// A shell whose playback store records commands through a fake engine.
        fn open_with_playback(cx: &mut TestAppContext, services: PlaybackServices) -> Self {
            Self::open_playback_state(cx, RailPrefs::default(), None, services)
        }

        fn open_state(
            cx: &mut TestAppContext,
            prefs: RailPrefs,
            session: Option<AniListAccountState>,
        ) -> Self {
            Self::open_playback_state(cx, prefs, session, PlaybackServices::default())
        }

        #[expect(
            clippy::too_many_lines,
            reason = "the test shell builds every store and fake once"
        )]
        fn open_playback_state(
            cx: &mut TestAppContext,
            prefs: RailPrefs,
            session: Option<AniListAccountState>,
            playback_services: PlaybackServices,
        ) -> Self {
            let saved = Rc::new(RefCell::new(Vec::new()));
            let log = Rc::clone(&saved);
            let users = Rc::new(RefCell::new(Vec::new()));
            let seen = Rc::clone(&users);
            let commands = Rc::new(RefCell::new(Vec::new()));
            let sent = Rc::clone(&commands);
            let torrent_saved = Rc::new(RefCell::new(Vec::new()));
            let recorded = Rc::clone(&torrent_saved);
            let (window, view) = cx.update(|cx| {
                gpui_kit::init(cx);
                ui_theme::init(cx);
                ui_state::actions::bind_keys(cx);
                // Animations end on their first frame, so sizes can be read
                // without waiting on the real clock.
                cx.set_reduce_motion(true);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1280.), px(800.)),
                    })),
                    ..WindowOptions::default()
                };
                gpui_kit::open_window(options, cx, |window, cx| {
                    let fetch_status = cx.new(|_| FetchStatus::default());
                    let account = cx.new(|_| {
                        session.map_or_else(AccountStore::default, AccountStore::from_state)
                    });
                    let entry_store = cx.new(|_| EntryStore::new(pending_services()));
                    let home_store = cx.new(|_| HomeStore::new(pending_services()));
                    cx.new(|cx| {
                        AppShell::new_with_torrent(
                            prefs,
                            settings::PlaybackSettings::default(),
                            crate::shell::PlaybackServices::inert(),
                            settings::NetworkSettings::default(),
                            crate::shell::NetworkServices::inert(),
                            settings::LibrarySettings::default(),
                            crate::shell::LibraryServices::inert(),
                            TorrentSettings::default(),
                            TorrentServices::new(
                                move |settings, _| {
                                    recorded.borrow_mut().push(settings.clone());
                                    Task::ready(())
                                },
                                {
                                    let bytes = Cell::new(84);
                                    move |action, _| {
                                        if action == TorrentCacheAction::Clear {
                                            bytes.set(0);
                                        }
                                        Task::ready(Ok(bytes.get()))
                                    }
                                },
                                PathBuf::from("/cache/torrents"),
                            ),
                            settings::AutoSelectSettings::default(),
                            crate::shell::AutoSelectServices::inert(),
                            cx.new(|_| ui_state::LibraryStore::new(pending_services())),
                            cx.new(|_| ui_state::ScanSummariesStore::new(pending_services())),
                            cx.new(|_| ui_state::LibraryExplorerStore::new(pending_services())),
                            fetch_status,
                            account,
                            "https://example.test/login".to_owned(),
                            move |prefs: &RailPrefs, _: &mut gpui_kit::App| {
                                log.borrow_mut().push(prefs.clone());
                                Task::ready(())
                            },
                            {
                                let bytes = Cell::new(42);
                                move |action, _| {
                                    if action == PosterCacheAction::Clear {
                                        bytes.set(0);
                                    }
                                    Task::ready(Ok(bytes.get()))
                                }
                            },
                            move |command, _| {
                                sent.borrow_mut().push(command);
                                Task::ready(())
                            },
                            Rc::new(move |user: Option<String>, _: &App| {
                                seen.borrow_mut().push(user);
                                let store = DiscoverStore::from_sections(vec![Section::new(
                                    DiscoverSection::Popular,
                                    SectionEntries::Media(vec![test_media("A shell card")]),
                                    SectionFetch::Ready,
                                )]);
                                Task::ready(Ok::<_, BridgeError>(DiscoverUpdate::new(store)))
                            }),
                            entry_store,
                            cx.new(|_| ui_state::EntryLibraryStore::new(pending_services())),
                            home_store,
                            cx.new(|_| PlaybackStore::new(std::sync::Arc::new(playback_services))),
                            settings::GeneralSettings {
                                onboarding_completed: true,
                            },
                            crate::shell::GeneralServices::inert(),
                            true,
                            window,
                            cx,
                        )
                    })
                })
                .unwrap()
            });
            Self {
                window: window.downcast::<Root>().unwrap(),
                view,
                saved,
                users,
                commands,
                torrent_saved,
            }
        }

        fn events(&self, cx: &mut TestAppContext) -> Sender {
            let (sender, receiver) = channel();
            cx.update(|cx| {
                let store = self.view.read(cx).fetch_status.clone();
                let playback = self.view.read(cx).playback_store.clone();
                start_pump(cx, receiver, move |event, cx| {
                    store.update(cx, |store, cx| store.apply(event.clone(), cx));
                    playback.update(cx, |store, cx| store.apply(event, cx));
                })
                .detach();
            });
            sender
        }

        fn commands(&self) -> Vec<AccountCommand> {
            self.commands.borrow().clone()
        }

        fn act(
            &self,
            cx: &mut TestAppContext,
            action: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
        ) {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
                window.render_frame(cx);
            })
            .unwrap();
        }

        fn click(&self, cx: &mut TestAppContext, id: &'static str) {
            self.act(cx, |window, cx| window.click(id, cx));
        }

        fn click_at(&self, cx: &mut TestAppContext, id: &'static str, offset: Point<Pixels>) {
            self.act(cx, |window, cx| {
                window.click_with_options(id, ClickOptions::new().with_offset(offset), cx);
            });
        }

        fn hover(&self, cx: &mut TestAppContext, id: &'static str) {
            self.act(cx, |window, cx| window.hover(id, cx));
        }

        /// Moves the pointer onto the route view, off the rail.
        fn leave_rail(&self, cx: &mut TestAppContext) {
            self.act(cx, |window, cx| {
                window.pointer_move(point(px(900.), px(400.)), None, cx);
            });
        }

        /// Lets `duration` of test time pass and draws the result.
        fn wait(&self, cx: &mut TestAppContext, duration: Duration) {
            cx.executor().advance_clock(duration);
            cx.run_until_parked();
            self.act(cx, |_, _| {});
        }

        fn press(&self, cx: &mut TestAppContext, key: &'static str) {
            self.act(cx, |window, cx| window.press(key, cx));
        }

        fn mouse(&self, cx: &mut TestAppContext, direction: NavigationDirection) {
            let options = ClickOptions::new().with_button(MouseButton::Navigate(direction));
            self.act(cx, |window, cx| {
                window.click_with_options("route-view", options, cx);
            });
        }

        fn bounds(&self, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
            let mut bounds = None;
            self.act(cx, |window, _| bounds = Some(window.find(id).bounds()));
            bounds.unwrap()
        }

        /// Whether an element with `id` was drawn in the last frame. It
        /// draws no new frame, so it sees only what the app itself drew.
        fn shows(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
            cx.update_window(self.window.into(), |_, window, _| {
                window.try_find(id).is_some()
            })
            .unwrap()
        }

        fn right_click(&self, cx: &mut TestAppContext, id: &'static str) {
            self.act(cx, |window, cx| window.right_click(id, cx));
        }

        /// Clicks entry `index` (separators count) of the open popup menu.
        fn pick(&self, cx: &mut TestAppContext, index: usize) {
            self.act(cx, |window, cx| {
                window.within("popup-menu").click(index, cx);
            });
        }

        /// Resizes the window, then draws only the frames the app asks for,
        /// as the platform's frame loop would.
        fn resize(&self, cx: &mut TestAppContext, height: f32) {
            cx.simulate_window_resize(self.window.into(), size(px(1280.), px(height)));
            let settled = cx
                .update_window(self.window.into(), |_, window, cx| {
                    for _ in 0..10 {
                        if window.simulate_next_frame(cx) == 0 {
                            return true;
                        }
                        window.render_frame(cx);
                    }
                    false
                })
                .unwrap();
            assert!(settled, "the rail stops asking for frames");
        }

        fn last_saved(&self) -> Option<RailPrefs> {
            self.saved.borrow().last().cloned()
        }

        fn rail_width(&self, cx: &mut TestAppContext) -> Pixels {
            self.bounds(cx, "rail").size.width
        }

        fn route(&self, cx: &mut TestAppContext) -> Route {
            self.view.read_with(cx, |shell, _| shell.route())
        }

        fn palette_open(&self, cx: &mut TestAppContext) -> bool {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.has_active_dialog(cx)
            })
            .unwrap()
        }

        fn input(&self, cx: &mut TestAppContext, text: &'static str) {
            self.act(cx, |window, cx| window.input(text, cx));
            cx.run_until_parked();
        }

        fn query(&self, cx: &mut TestAppContext) -> String {
            self.view
                .read_with(cx, |shell, cx| shell.palette.read(cx).query(cx).to_string())
        }

        fn mode(&self, cx: &mut TestAppContext) -> Mode {
            self.view
                .read_with(cx, |shell, cx| shell.palette.read(cx).mode(cx))
        }

        fn offset(&self, cx: &mut TestAppContext) -> Point<Pixels> {
            self.view.read_with(cx, |shell, _| shell.scroll.offset())
        }
    }

    #[gpui_kit::test]
    fn the_event_pump_shows_only_requests_that_reach_300_ms(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let sender = shell.events(cx);
        let now = cx.executor().now();

        sender.send(AppEvent::FetchActivity(Some(now))).unwrap();
        cx.run_until_parked();
        shell.wait(cx, Duration::from_millis(299));
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("fetch-loader").is_none(),
                "loader must be hidden"
            );
        });
        shell.wait(cx, Duration::from_millis(1));
        shell.act(cx, |window, _| {
            assert!(
                window.find("fetch-loader").visible(),
                "loader appears at 300ms"
            );
            assert_eq!(
                window.find("fetch-progress").bounds().size.height,
                px(2.),
                "top bar is 2px tall"
            );
        });

        sender.send(AppEvent::FetchActivity(None)).unwrap();
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("fetch-loader").is_none(),
                "loader must be hidden"
            );
        });

        sender
            .send(AppEvent::FetchActivity(Some(cx.executor().now())))
            .unwrap();
        cx.run_until_parked();
        shell.wait(cx, Duration::from_millis(100));
        sender.send(AppEvent::FetchActivity(None)).unwrap();
        cx.run_until_parked();
        shell.wait(cx, Duration::from_millis(500));
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("fetch-loader").is_none(),
                "loader must be hidden"
            );
        });
    }

    #[gpui_kit::test]
    fn the_titlebar_counts_down_until_anilist_can_accept_requests(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        cx.simulate_window_resize(shell.window.into(), size(px(420.), px(800.)));
        let sender = shell.events(cx);
        sender
            .send(AppEvent::AniListRateLimit(Some(AniListWait::lockout(
                cx.executor().now() + Duration::from_millis(2500),
            ))))
            .unwrap();
        cx.run_until_parked();

        for seconds in [3, 2, 1] {
            shell.act(cx, |window, _| {
                let chip = window.find("anilist-rate-limit");
                assert!(chip.visible(), "active limit is visible");
                assert!(
                    chip.bounds().right() <= px(420.),
                    "the chip fits a narrow window"
                );
                assert!(
                    window.find("search-pill").bounds().right() <= chip.bounds().left(),
                    "search leaves room for the chip"
                );
                assert!(
                    has_text(window, &format!("AniList rate limit · {seconds}s")),
                    "expected {seconds}s remaining"
                );
            });
            shell.wait(
                cx,
                Duration::from_millis(if seconds == 3 { 500 } else { 1000 }),
            );
        }
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("anilist-rate-limit").is_none(),
                "chip clears at zero"
            );
        });
    }

    #[gpui_kit::test]
    fn the_titlebar_keeps_the_chip_until_the_queue_clears(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let sender = shell.events(cx);
        let until = cx.executor().now() + Duration::from_secs(1);
        sender
            .send(AppEvent::AniListRateLimit(Some(AniListWait::queued(until))))
            .unwrap();
        cx.run_until_parked();

        shell.wait(cx, Duration::from_secs(1));
        shell.act(cx, |window, _| {
            assert!(
                has_text(window, "AniList rate limit · 0s"),
                "the queue still has a waiter"
            );
        });

        sender.send(AppEvent::AniListRateLimit(None)).unwrap();
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("anilist-rate-limit").is_none(),
                "the last waiter left"
            );
        });
    }

    #[gpui_kit::test]
    fn section_fetch_outcomes_keep_other_content_and_retry_the_section(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let sender = shell.events(cx);
        let retries = Rc::new(RefCell::new(Vec::new()));
        let _retry = cx.update(|cx| {
            let store = shell.view.read(cx).fetch_status.clone();
            let retries = Rc::clone(&retries);
            cx.subscribe(&store, move |_, event: &FetchCommand, _| {
                retries.borrow_mut().push(*event);
            })
        });
        let show = |cx: &mut TestAppContext, state| {
            sender
                .send(AppEvent::SectionFetch {
                    section: HOME_POSTERS,
                    state,
                })
                .unwrap();
            cx.run_until_parked();
        };

        show(cx, SectionFetch::Failed("The connection timed out.".into()));
        shell.act(cx, |window, _| {
            assert!(
                window.find("fetch-error").visible(),
                "only the failed section gets a card"
            );
            assert!(
                has_text(window, "Couldn’t load this section"),
                "generic error title"
            );
            assert!(
                has_text(window, "The connection timed out."),
                "failure detail"
            );
            assert!(
                window.find("rail-home").visible(),
                "the shell still renders"
            );
        });
        shell.act(cx, |window, cx| {
            window.within("fetch-error").click("fetch-retry", cx);
        });

        show(cx, SectionFetch::AniListUnavailable);
        shell.act(cx, |window, _| {
            assert!(
                has_text(window, "AniList unavailable"),
                "403 has a dedicated message"
            );
        });
        shell.act(cx, |window, cx| {
            window.within("fetch-error").click("fetch-retry", cx);
        });

        show(
            cx,
            SectionFetch::Offline {
                last_updated: Some(std::time::SystemTime::now()),
            },
        );
        shell.act(cx, |window, _| {
            assert!(
                window.find("offline-banner").visible(),
                "the banner accompanies cached content"
            );
            assert!(
                has_text(window, "Offline: last updated just now"),
                "the banner includes the cache age"
            );
            assert_grid_shown(window, "cached content remains visible");
        });

        show(cx, SectionFetch::Offline { last_updated: None });
        shell.act(cx, |window, _| {
            assert!(
                window.find("offline-empty").visible(),
                "offline without cache has an empty state"
            );
            assert!(
                window.try_find("poster-grid-row-0").is_none(),
                "there is no cached content"
            );
        });
        shell.act(cx, |window, cx| {
            window.within("offline-empty").click("fetch-retry", cx);
        });
        assert_eq!(
            *retries.borrow(),
            [FetchCommand::Retry(HOME_POSTERS); 3],
            "Retry requests target the failed section"
        );

        show(cx, SectionFetch::Ready);
        shell.act(cx, |window, _| {
            assert_grid_shown(window, "successful fetch restores the section");
            assert!(
                window.try_find("offline-empty").is_none(),
                "recovery clears the empty state"
            );
        });
    }

    /// The grid is a full-height flex child, not a zero-height auto div.
    fn assert_grid_shown(window: &gpui_kit::Window, message: &str) {
        assert!(window.find("poster-grid").visible(), "{message}");
        assert!(
            window.find("poster-grid").bounds().size.height > px(0.),
            "the grid has room to lay out rows"
        );
        assert!(
            window.try_find("poster-grid-row-0").is_some(),
            "the first row is built"
        );
    }

    fn has_text(window: &gpui_kit::Window, expected: &str) -> bool {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .any(|text| text.text() == expected)
    }

    #[gpui_kit::test]
    fn the_playback_hud_tracks_the_session_and_hides_when_it_ends(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .expect("a test runtime");
        cx.update(|cx| ui_state::bridge::init(cx, runtime.handle().clone()));

        let services = PlaybackServices::default();
        let calls = services.clone();
        let shell = Shell::open_with_playback(cx, services);
        let sender = shell.events(cx);

        sender
            .send(AppEvent::PlaybackState(PlaybackState {
                media: MediaId::new(7),
                episode: 3,
                position: Duration::from_secs(42),
                duration: Some(Duration::from_mins(24)),
                paused: false,
            }))
            .unwrap();
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("playback-hud").is_some(),
                "the HUD is shown"
            );
            assert!(has_text(window, "0:42 / 24:00"), "the position is rendered");
        });

        let width = shell.bounds(cx, "playback-hud-seek-track").size.width;
        shell.click_at(cx, "playback-hud-seek-track", point(width / 2., px(2.)));
        cx.run_until_parked();
        assert_eq!(
            calls.calls(),
            [PlaybackCall::Seek(720.)],
            "a click on the bar seeks to that position"
        );

        sender
            .send(AppEvent::PlaybackStopped { unexpected: false })
            .unwrap();
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("playback-hud").is_none(),
                "the HUD is hidden"
            );
        });
    }

    #[gpui_kit::test]
    fn the_buffer_overlay_renders_in_the_hud_slot_while_preparing(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .expect("a test runtime");
        cx.update(|cx| ui_state::bridge::init(cx, runtime.handle().clone()));

        let services = PlaybackServices::default();
        let calls = services.clone();
        let shell = Shell::open_with_playback(cx, services);
        let sender = shell.events(cx);
        let mut preparing = Preparing::new(MediaId::new(7), 3);
        preparing.stage = PrepareStage::Buffering;
        preparing.peers = 6;
        preparing.download_bps = 2_000_000;
        preparing.head = PieceProgress::new(3, 4);
        preparing.tail = PieceProgress::new(2, 2);
        preparing.no_peers = true;

        sender
            .send(AppEvent::PlaybackPreparing(Some(preparing)))
            .unwrap();
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("playback-hud").is_some(),
                "the overlay takes the playback bar slot"
            );
            assert!(has_text(window, "No peers found. Try another release."));
            assert!(has_text(window, "6 peers · 2.0 MB/s"));
            assert!(has_text(window, "Head 8 MiB 3/4"));
        });

        shell.click(cx, "buffer-overlay-cancel");
        cx.run_until_parked();
        assert_eq!(
            calls.calls(),
            [PlaybackCall::Stop],
            "Cancel drops the preparing stream"
        );
    }

    #[gpui_kit::test]
    fn the_buffering_chip_shows_during_a_stalled_read(cx: &mut TestAppContext) {
        let shell = Shell::open_with_playback(cx, PlaybackServices::default());
        let sender = shell.events(cx);
        let mut preparing = Preparing::new(MediaId::new(7), 3);
        preparing.peers = 6;
        preparing.download_bps = 2_000_000;

        for event in [
            AppEvent::PlaybackPreparing(Some(preparing)),
            AppEvent::PlaybackPreparing(None),
            AppEvent::PlaybackState(PlaybackState {
                media: MediaId::new(7),
                episode: 3,
                position: Duration::from_secs(42),
                duration: Some(Duration::from_mins(24)),
                paused: false,
            }),
            AppEvent::PlaybackBuffering(true),
        ] {
            sender.send(event).unwrap();
        }
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                has_text(window, "Buffering · 6 peers · 2.0 MB/s"),
                "the chip follows the last preparing report"
            );
        });

        sender.send(AppEvent::PlaybackBuffering(false)).unwrap();
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                !has_text(window, "Buffering · 6 peers · 2.0 MB/s"),
                "the chip clears when reads unblock"
            );
        });
    }

    fn pinned() -> RailPrefs {
        RailPrefs::new(RailMode::ClickPin, Vec::new())
    }

    #[gpui_kit::test]
    fn hovering_the_rail_expands_it_over_the_content_after_the_delay(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let content = shell.bounds(cx, "home-view").origin;
        assert_eq!(shell.rail_width(cx), COLLAPSED, "starts collapsed");

        shell.hover(cx, "rail");
        shell.wait(
            cx,
            HOVER_OPEN_DELAY.saturating_sub(Duration::from_millis(1)),
        );
        assert_eq!(shell.rail_width(cx), COLLAPSED, "not before the delay");

        shell.wait(cx, Duration::from_millis(1));
        assert_eq!(shell.rail_width(cx), EXPANDED, "open after the delay");
        assert_eq!(
            shell.bounds(cx, "home-view").origin,
            content,
            "the content behind the rail does not move"
        );
    }

    #[gpui_kit::test]
    fn leaving_the_rail_collapses_it_at_once(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.hover(cx, "rail");
        shell.wait(cx, HOVER_OPEN_DELAY);
        assert_eq!(shell.rail_width(cx), EXPANDED, "open");

        shell.leave_rail(cx);
        assert_eq!(shell.rail_width(cx), COLLAPSED, "closed with no delay");
    }

    #[gpui_kit::test]
    fn accent_tokens_color_the_rail_and_progress_without_a_white_wash(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let mut view = VisualTestContext::from_window(shell.window.into(), cx);
        assert!(shell.shows(cx, "rail-home"), "the active rail row renders");
        assert!(
            view.debug_bounds("rail-row-active").is_some(),
            "a row is painted in the active state"
        );
        assert!(
            view.debug_bounds("rail-row-inactive").is_some(),
            "a row is painted in the idle state"
        );
        let active_row = view
            .debug_bounds("rail-row-active")
            .expect("the active row's bounds");
        assert!(
            painted_at(&mut view, 0x61_52_DF, active_row),
            "the active rail row paints the brand purple"
        );
        let colors = cx.update(|cx| cx.theme().colors);
        assert_eq!(
            colors.accent,
            rgb(0x61_52_DF).into(),
            "the rail's active state uses brand purple"
        );
        assert_eq!(
            colors.list_hover,
            rgb(0x1A_14_4F).into(),
            "hover is a purple wash, not white"
        );
        assert_eq!(
            colors.muted,
            rgb(0x1A_14_4F).into(),
            "large surfaces use the purple wash"
        );

        shell
            .view
            .update(cx, |app, cx| app.navigate(Route::Onboarding, cx));
        shell.act(cx, |_, _| {});
        assert!(
            shell.shows(cx, "onboarding-progress"),
            "the step markers render"
        );
        assert!(
            view.debug_bounds("onboarding-step-done").is_some(),
            "reached steps are painted in the done state"
        );
        assert!(
            view.debug_bounds("onboarding-step-pending").is_some(),
            "later steps are painted in the pending state"
        );
        let reached_step = view
            .debug_bounds("onboarding-step-done")
            .expect("the reached step's bounds");
        assert!(
            painted_at(&mut view, 0x61_52_DF, reached_step),
            "a reached step paints the brand purple"
        );
        let accent = cx.update(|cx| cx.theme().colors.accent);
        assert_eq!(
            accent,
            rgb(0x61_52_DF).into(),
            "completed onboarding steps use brand purple"
        );
    }

    #[gpui_kit::test]
    fn onboarding_hides_the_sidebar(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.act(cx, |window, _| {
            assert!(window.try_find("rail").is_some(), "the shell has a rail");
        });

        shell
            .view
            .update(cx, |app, cx| app.navigate(Route::Onboarding, cx));
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("rail").is_none(),
                "onboarding owns the whole window"
            );
        });
    }

    #[gpui_kit::test]
    fn a_pointer_passing_over_the_rail_does_not_open_it(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.hover(cx, "rail");
        shell.wait(cx, Duration::from_millis(50));
        shell.leave_rail(cx);
        shell.wait(cx, HOVER_OPEN_DELAY);

        assert_eq!(
            shell.rail_width(cx),
            COLLAPSED,
            "the pending open was dropped"
        );
    }

    #[gpui_kit::test]
    fn the_open_overlay_takes_clicks_meant_for_its_items(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.hover(cx, "rail");
        shell.wait(cx, HOVER_OPEN_DELAY);

        shell.click(cx, "rail-discover");

        assert_eq!(
            shell.route(cx),
            Route::Discover,
            "the rail item got the click"
        );
    }

    #[gpui_kit::test]
    fn with_click_pin_the_toggle_opens_the_rail_and_pushes_the_content(cx: &mut TestAppContext) {
        let shell = Shell::open_with(cx, pinned());
        let content = shell.bounds(cx, "home-view").origin;

        shell.hover(cx, "rail");
        shell.wait(cx, HOVER_OPEN_DELAY);
        assert_eq!(shell.rail_width(cx), COLLAPSED, "hover does nothing");

        shell.click(cx, "rail-toggle");
        assert_eq!(shell.rail_width(cx), EXPANDED, "the toggle opens it");
        assert_eq!(
            shell.bounds(cx, "home-view").origin.x - content.x,
            EXPANDED - COLLAPSED,
            "the content moves over by the extra width"
        );

        shell.leave_rail(cx);
        assert_eq!(shell.rail_width(cx), EXPANDED, "it stays open off the rail");
        shell.click(cx, "rail-toggle");
        assert_eq!(shell.rail_width(cx), COLLAPSED, "the toggle closes it");
        assert_eq!(
            shell.bounds(cx, "home-view").origin,
            content,
            "the content is back"
        );
    }

    #[gpui_kit::test]
    fn the_click_pin_switch_changes_the_mode_and_saves_it(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");
        assert!(
            shell.saved.borrow().is_empty(),
            "nothing saved until a change"
        );

        shell.click(cx, "setting-click-pin");
        assert_eq!(*shell.saved.borrow(), [pinned()], "click-pin on is saved");
        shell.click(cx, "rail-toggle");
        assert_eq!(shell.rail_width(cx), EXPANDED, "now in click-pin mode");

        shell.click(cx, "setting-click-pin");
        assert_eq!(
            shell.saved.borrow().last(),
            Some(&RailPrefs::default()),
            "click-pin off is saved"
        );
        assert_eq!(
            shell.rail_width(cx),
            COLLAPSED,
            "leaving the mode collapses"
        );
    }

    #[gpui_kit::test]
    fn storage_tab_shows_the_poster_cache_and_clears_it(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");
        shell.click(cx, "settings-section-storage");
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.visible() && text.text() == "42 bytes"),
                "Storage should display the current poster cache size"
            );
        });

        shell.click(cx, "clear-poster-cache");
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.visible() && text.text() == "0 bytes"),
                "Storage should display the size after clear"
            );
        });

        shell.click(cx, "back");
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("setting-click-pin").is_some(),
                "the settings tab is part of navigation history"
            );
        });
    }

    #[gpui_kit::test]
    fn storage_tab_shows_the_torrent_cache_and_clears_it(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");
        shell.click(cx, "settings-section-storage");
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.visible() && text.text() == "84 bytes"),
                "Storage should display the current torrent cache size"
            );
        });

        shell.click(cx, "clear-torrent-cache");
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.visible() && text.text() == "0 bytes"),
                "Storage should display the size after clear"
            );
        });
    }

    #[gpui_kit::test]
    fn the_disable_upload_toggle_saves_the_torrent_tab(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");
        shell.click(cx, "settings-section-storage");

        shell.click(cx, "setting-disable-upload");
        cx.run_until_parked();

        let saved = shell.torrent_saved.borrow();
        assert_eq!(saved.len(), 1, "one save for the toggle");
        assert!(saved[0].disable_upload, "upload is switched off");
        assert_eq!(
            saved[0].download_folder, None,
            "the folder keeps its default"
        );
    }

    #[gpui_kit::test]
    fn general_tab_credits_the_anime_offline_database(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");
        shell.click(cx, "settings-section-general");

        assert_eq!(
            shell.route(cx),
            Route::Settings {
                tab: SettingsTab::General
            }
        );
        shell.act(cx, |window, _| {
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible() && text.text().contains("Open Database License")),
                "the merged General section still credits the ODbL dataset"
            );
        });
    }

    #[gpui_kit::test]
    fn the_settings_sidebar_switches_sections_and_marks_the_selected_one(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");

        for section in [
            "general", "account", "playback", "library", "storage", "network", "torrents",
        ] {
            let id = format!("settings-section-{section}");
            shell.act(cx, |window, _| {
                assert!(
                    window
                        .try_find(gpui_kit::SharedString::from(id.clone()))
                        .is_some(),
                    "the sidebar offers {id}"
                );
            });
        }

        shell.click(cx, "settings-section-network");
        assert_eq!(
            shell.route(cx),
            Route::Settings {
                tab: SettingsTab::Network
            }
        );
        shell.act(cx, |window, _| {
            for (section, selected) in [("network", true), ("general", false), ("storage", false)] {
                let marker = format!("settings-section-{section}-selected");
                assert_eq!(
                    window
                        .try_find(gpui_kit::SharedString::from(marker))
                        .is_some(),
                    selected,
                    "selected state for {section}"
                );
            }
            assert!(
                window.try_find("settings-sections").is_some(),
                "the secondary sidebar is present"
            );
        });
    }

    #[gpui_kit::test]
    fn the_general_section_has_two_controls_after_the_merge(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");
        shell.act(cx, |window, _| {
            for id in ["settings-run-setup", "setting-click-pin"] {
                assert!(window.try_find(id).is_some(), "General keeps {id}");
            }
        });
    }

    #[gpui_kit::test]
    fn playback_tab_shows_the_player_choice_and_options(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-settings");
        shell.click(cx, "settings-section-playback");

        assert_eq!(
            shell.route(cx),
            Route::Settings {
                tab: SettingsTab::Playback
            }
        );
        shell.act(cx, |window, _| {
            assert!(window.try_find("settings-section-playback").is_some());
            let texts = gpui_kit::base::test_support::texts(window);
            for label in [
                "Player",
                "Watched threshold",
                "Resume where I stopped",
                "Auto-skip OP/ED",
            ] {
                assert!(
                    texts
                        .iter()
                        .any(|text| text.visible() && text.text().contains(label)),
                    "Settings → Playback shows {label:?}"
                );
            }
        });
    }

    #[gpui_kit::test]
    fn clicking_the_account_row_opens_the_account_page(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);

        shell.click(cx, "rail-account");

        assert_eq!(shell.route(cx), Route::Account);
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("account-screen").is_some(),
                "the dedicated Account page is shown"
            );
        });
    }

    #[gpui_kit::test]
    fn the_account_icon_in_the_rail_is_a_navigation_item(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);

        assert!(
            shell.bounds(cx, "rail-account-page").size.width > px(0.),
            "Account sits in the rail, separate from Settings"
        );
        shell.click(cx, "rail-account-page");
        assert_eq!(shell.route(cx), Route::Account);
    }

    #[gpui_kit::test]
    fn the_account_page_shows_the_connected_state_and_disconnects(cx: &mut TestAppContext) {
        let shell = Shell::open_with_account(
            cx,
            AniListAccountState::Active {
                name: "FrierenFan".to_owned(),
                avatar: None,
                expires_at: std::time::UNIX_EPOCH + std::time::Duration::from_hours(500_000),
                expiring: false,
            },
        );

        shell.click(cx, "rail-account-page");
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("account-disconnect").is_some(),
                "a connected account offers Disconnect"
            );
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible() && text.text().contains("Connected to AniList")),
                "the connection state is visible"
            );
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible() && text.text() == "FrierenFan"),
                "the account name is visible"
            );
        });
        shell.click(cx, "account-disconnect");
        assert_eq!(
            shell.commands(),
            vec![AccountCommand::SignOut],
            "Disconnect reaches the session owner"
        );
    }

    #[gpui_kit::test]
    fn the_account_page_shows_the_expired_read_only_state(cx: &mut TestAppContext) {
        let shell = Shell::open_with_account(
            cx,
            AniListAccountState::Expired {
                name: Some("FrierenFan".to_owned()),
                avatar: None,
            },
        );

        shell.click(cx, "rail-account-page");
        shell.act(cx, |window, _| {
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible() && text.text().contains("read-only")),
                "an expired token is described as read-only"
            );
            assert!(
                window.try_find("account-connect").is_some(),
                "reconnecting is discoverable"
            );
        });
    }

    #[gpui_kit::test]
    fn the_account_page_shows_the_local_state_and_connects(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);

        shell.click(cx, "rail-account-page");
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("account-disconnect").is_none(),
                "a logged-out account does not offer Disconnect"
            );
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible() && text.text().contains("account-free tracking")),
                "the local platform is shown"
            );
        });
        shell.click(cx, "account-connect");
        assert!(
            shell
                .commands()
                .iter()
                .any(|command| matches!(command, AccountCommand::Login(_))),
            "Connect reaches the session owner"
        );
    }

    #[gpui_kit::test]
    fn account_tab_shows_the_name_and_relogin_banner(cx: &mut TestAppContext) {
        let shell = Shell::open_with_account(
            cx,
            AniListAccountState::Active {
                name: "FrierenFan".to_owned(),
                avatar: None,
                expires_at: std::time::UNIX_EPOCH + std::time::Duration::from_hours(500_000),
                expiring: true,
            },
        );

        shell.click(cx, "rail-settings");
        shell.click(cx, "settings-section-account");
        cx.run_until_parked();
        shell.act(cx, |window, _| {
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible() && text.text() == "FrierenFan"),
                "the AniList name is shown"
            );
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible() && text.text().contains("expires soon")),
                "the re-login prompt is shown"
            );
            assert!(
                !texts
                    .iter()
                    .any(|text| text.visible() && text.text().contains("read-only")),
                "a still-valid token is not described as read-only"
            );
        });
    }

    #[gpui_kit::test]
    fn a_list_transfer_preview_is_shown_in_the_shell_and_account_tab(cx: &mut TestAppContext) {
        use domain::{
            AdvancedScores, FuzzyDate, ListEntry, ListStatus, MediaId, MediaKind, Score,
            TransferChoice, TransferDirection, TransferItem, TransferPreview,
        };

        let shell = Shell::open_with_account(
            cx,
            AniListAccountState::Active {
                name: "FrierenFan".to_owned(),
                avatar: None,
                expires_at: std::time::UNIX_EPOCH + std::time::Duration::from_hours(500_000),
                expiring: false,
            },
        );
        let entry = ListEntry {
            media: MediaId::new(1),
            status: ListStatus::Current,
            score: Score::UNSCORED,
            progress: 12,
            progress_volumes: 0,
            repeat: 0,
            started_at: FuzzyDate::UNKNOWN,
            completed_at: FuzzyDate::UNKNOWN,
            notes: String::new(),
            private: false,
            priority: 0,
            advanced_scores: AdvancedScores::default(),
            custom_lists: Vec::new(),
            hidden_from_status_lists: false,
            created_at: std::time::UNIX_EPOCH,
            updated_at: std::time::UNIX_EPOCH,
        };
        let preview = TransferPreview {
            direction: TransferDirection::ToAniList,
            items: vec![TransferItem::new(MediaKind::Anime, entry, None)],
            custom_lists: Vec::new(),
        };
        let account = shell.view.read_with(cx, |shell, _| shell.account.clone());
        account.update(cx, |store, cx| {
            store.apply(AppEvent::TransferPreview(Some(preview)), cx);
        });

        shell.act(cx, |window, _| {
            assert!(
                window.try_find("transfer-banner-open").is_some(),
                "connecting offers the transfer outside Settings"
            );
        });
        assert_accent_banner(cx, &shell, "transfer-banner");
        shell.click(cx, "transfer-banner-open");
        shell.act(cx, |window, _| {
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.visible()
                        && text.text().contains("Copy Local lists to AniList")),
                "the preview names the direction"
            );
            assert!(
                window.try_find("transfer-choice-1").is_some()
                    && window.try_find("transfer-confirm").is_some()
                    && window.try_find("transfer-cancel").is_some(),
                "each entry can be reviewed and the plan confirmed or dismissed"
            );
        });
        account.update(cx, |store, cx| {
            store.choose(MediaId::new(1), TransferChoice::Skip, cx);
        });
        let choices = account.read_with(cx, |store, _| match store.transfer_preview() {
            Some(preview) => preview
                .items
                .iter()
                .map(|item| (item.media, item.choice))
                .collect(),
            None => Vec::new(),
        });
        account.update(cx, |_, cx| {
            AccountStore::request(
                AccountCommand::TransferConfirm {
                    direction: TransferDirection::ToAniList,
                    choices,
                },
                cx,
            );
        });
        cx.run_until_parked();
        let commands = shell.commands();
        assert!(
            commands.iter().any(|command| matches!(
                command,
                AccountCommand::TransferConfirm { choices, .. }
                    if choices == &[(MediaId::new(1), TransferChoice::Skip)]
            )),
            "the overridden choice reaches the confirm command: {commands:?}"
        );
    }

    #[gpui_kit::test]
    fn the_account_tab_renders_the_avatar(cx: &mut TestAppContext) {
        let shell = Shell::open_with_account(
            cx,
            AniListAccountState::Active {
                name: "FrierenFan".to_owned(),
                avatar: Some("https://example.test/avatar.gif".to_owned()),
                expires_at: std::time::UNIX_EPOCH + std::time::Duration::from_hours(500_000),
                expiring: false,
            },
        );

        shell.click(cx, "rail-settings");
        shell.click(cx, "settings-section-account");
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("account-avatar").is_some(),
                "the animated avatar URL is rendered"
            );
        });
    }

    #[gpui_kit::test]
    fn an_expired_token_shows_a_shell_wide_relogin_banner(cx: &mut TestAppContext) {
        let shell = Shell::open_with_account(
            cx,
            AniListAccountState::Expired {
                name: None,
                avatar: None,
            },
        );

        shell.act(cx, |window, _| {
            assert!(
                window.try_find("account-banner-open").is_some(),
                "the re-login banner is visible outside Settings"
            );
        });
        assert_accent_banner(cx, &shell, "account-banner");
        shell.click(cx, "account-banner-open");
        assert_eq!(
            shell.route(cx),
            Route::Settings {
                tab: SettingsTab::Account
            }
        );
    }

    #[gpui_kit::test]
    fn the_system_group_stays_at_the_bottom(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let rail = shell.bounds(cx, "rail");
        let settings = shell.bounds(cx, "rail-settings");

        assert!(
            rail.bottom() - settings.bottom() < px(100.),
            "settings sits near the rail's bottom edge, got {settings:?} in {rail:?}"
        );
    }

    #[gpui_kit::test]
    fn a_short_window_folds_the_bottom_items_into_more(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        assert!(shell.shows(cx, "rail-schedule"), "everything fits at 800px");
        assert!(
            !shell.shows(cx, "rail-more"),
            "no More while everything fits"
        );

        shell.resize(cx, 360.);
        assert!(shell.shows(cx, "rail-home"), "the top item stays");
        assert!(!shell.shows(cx, "rail-schedule"), "the bottom item folds");
        assert!(shell.shows(cx, "rail-more"), "More holds it");
        assert!(
            shell.shows(cx, "rail-settings"),
            "the system group never folds"
        );

        // A folded active route is shown by the selected "More" ghost button,
        // which gpui-component paints from `secondary_active`.
        shell
            .view
            .update(cx, |app, cx| app.navigate(Route::Schedule, cx));
        shell.act(cx, |_, _| {});
        let mut view = VisualTestContext::from_window(shell.window.into(), cx);
        assert!(
            view.debug_bounds("rail-more-active").is_some(),
            "More is painted in the selected state for the folded route"
        );
        assert!(
            view.debug_bounds("rail-more-inactive").is_none(),
            "More is not painted idle while its route is active"
        );
        let more_bounds = view
            .debug_bounds("rail-more-active")
            .expect("the selected More button's bounds");
        assert!(
            painted_at(&mut view, 0x3F_2E_B2, more_bounds),
            "the selected More button paints the dimmer purple"
        );
        let secondary_active = cx.update(|cx| cx.theme().colors.secondary_active);
        assert_eq!(
            secondary_active,
            rgb(0x3F_2E_B2).into(),
            "the selected ghost button paints with the dimmer purple"
        );

        shell.resize(cx, 800.);
        assert!(shell.shows(cx, "rail-schedule"), "growing brings it back");
        assert!(!shell.shows(cx, "rail-more"), "and More goes away");
    }

    #[gpui_kit::test]
    fn unpinning_moves_an_item_into_more_and_pinning_brings_it_back(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);

        shell.right_click(cx, "rail-discover");
        shell.pick(cx, 0);
        assert!(!shell.shows(cx, "rail-discover"), "unpinned off the rail");
        assert!(shell.shows(cx, "rail-more"), "into More");
        assert_eq!(
            shell.last_saved(),
            Some(RailPrefs::new(RailMode::Hover, vec![Route::Discover])),
            "the unpinned set is saved"
        );

        // More lists Discover, a separator, then "Pin Discover".
        shell.click(cx, "rail-more");
        shell.pick(cx, 0);
        assert_eq!(shell.route(cx), Route::Discover, "More navigates");
        // More's highlight is Button's presentation-only `selected`, which UI
        // queries can't see; it is checked by eye in the running app.

        shell.click(cx, "rail-more");
        shell.pick(cx, 2);
        assert!(shell.shows(cx, "rail-discover"), "pinned back");
        assert!(!shell.shows(cx, "rail-more"), "More is empty again");
        assert_eq!(
            shell.last_saved(),
            Some(RailPrefs::default()),
            "the pin is saved"
        );
    }

    #[gpui_kit::test]
    fn the_hover_rail_stays_open_under_its_menus(cx: &mut TestAppContext) {
        let shell = Shell::open_with(cx, RailPrefs::new(RailMode::Hover, vec![Route::Discover]));
        shell.hover(cx, "rail");
        shell.wait(cx, HOVER_OPEN_DELAY);

        shell.click(cx, "rail-more");
        shell.hover(cx, "popup-menu");
        assert_eq!(shell.rail_width(cx), EXPANDED, "open under More's menu");

        // Dismissing the menu with the pointer off the rail closes the rail.
        shell.click(cx, "route-view");
        assert!(!shell.shows(cx, "popup-menu"), "the menu is gone");
        assert_eq!(shell.rail_width(cx), COLLAPSED, "and so is the rail");

        shell.hover(cx, "rail");
        shell.wait(cx, HOVER_OPEN_DELAY);
        shell.right_click(cx, "rail-home");
        shell.hover(cx, "popup-menu");
        assert_eq!(shell.rail_width(cx), EXPANDED, "open under the Unpin menu");

        shell.click(cx, "route-view");
        assert_eq!(
            shell.rail_width(cx),
            COLLAPSED,
            "closed after the Unpin menu"
        );
    }

    #[gpui_kit::test]
    fn system_items_cannot_be_unpinned(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.right_click(cx, "rail-settings");
        assert!(!shell.shows(cx, "popup-menu"), "no menu on system items");
    }

    #[gpui_kit::test]
    fn a_saved_unpinned_item_starts_in_more(cx: &mut TestAppContext) {
        let shell = Shell::open_with(cx, RailPrefs::new(RailMode::Hover, vec![Route::Schedule]));
        assert!(!shell.shows(cx, "rail-schedule"));
        assert!(shell.shows(cx, "rail-more"));
    }

    #[gpui_kit::test]
    fn badges_show_collapsed_and_expanded(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        assert!(shell.shows(cx, "rail-schedule-badge"), "a pill on the icon");
        assert!(!shell.shows(cx, "rail-home-badge"), "no count, no pill");

        shell.hover(cx, "rail");
        shell.wait(cx, HOVER_OPEN_DELAY);
        assert!(
            shell.shows(cx, "rail-schedule-badge"),
            "a trailing pill when expanded"
        );

        shell.leave_rail(cx);
        shell.right_click(cx, "rail-schedule");
        shell.pick(cx, 0);
        assert!(
            shell.shows(cx, "rail-more-badge"),
            "an unpinned item's count moves onto More"
        );
    }

    #[gpui_kit::test]
    fn an_unknown_extension_uses_the_plain_tabs_history_and_scroll(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let initial = shell.route(cx);
        let tab = Some(ui_state::ExtensionsTab::Repositories);
        let plain = Route::Extensions {
            tab,
            extension: None,
        };
        let gone = Route::Extensions {
            tab,
            extension: Some(domain::ExtensionId::new("gone")),
        };
        shell.view.update(cx, |shell, cx| {
            let saved = point(px(0.), px(-80.));
            shell.router.push(plain.clone(), Point::default());
            shell.router.back(saved);

            shell.navigate(gone, cx);
            assert_eq!(shell.route(), plain);
            assert_eq!(
                shell.scroll.offset(),
                saved,
                "uses the plain tab's saved offset"
            );
        });
        shell.mouse(cx, NavigationDirection::Back);
        assert_eq!(shell.route(cx), initial);
        assert!(
            !shell
                .view
                .read_with(cx, |shell, _| shell.router.can_go_back())
        );
    }

    #[gpui_kit::test]
    fn the_extensions_badge_follows_the_store(cx: &mut TestAppContext) {
        use domain::{AppEvent, ExtensionFailure, ExtensionHealth, ExtensionId, FailureKind};
        use ui_state::{ExtensionSummary, ExtensionsStore, test_support::ExtensionServices};

        let shell = Shell::open(cx);
        assert!(
            !shell.shows(cx, "rail-extensions-badge"),
            "no placeholder count"
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| ui_state::bridge::init(cx, runtime.handle().clone()));
        let id = ExtensionId::new("nyaa");
        let mut failing = ExtensionSummary::new(id.clone(), "Nyaa", "1.0.0", "luau");
        failing.health = ExtensionHealth::Failing(ExtensionFailure::new(
            FailureKind::WallTimeout,
            "timed out",
            std::time::SystemTime::UNIX_EPOCH,
        ));
        let services = ExtensionServices::new(vec![failing]);
        let store = cx.new(|_| ExtensionsStore::new(std::sync::Arc::new(services)));
        shell.view.update(cx, |shell, cx| {
            shell.attach_extensions(store.clone(), cx);
        });
        cx.update(|cx| store.update(cx, ExtensionsStore::refresh));
        for _ in 0..50 {
            cx.run_until_parked();
            if !store.read_with(cx, |store, _| store.installed().is_empty()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        shell.act(cx, |_, _| {});
        assert!(
            shell.shows(cx, "rail-extensions-badge"),
            "a failing extension is counted"
        );

        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.apply(
                    &AppEvent::ExtensionHealthChanged {
                        id,
                        health: ExtensionHealth::Healthy,
                        traceback: None,
                    },
                    cx,
                );
            });
        });
        shell.act(cx, |_, _| {});
        assert!(
            !shell.shows(cx, "rail-extensions-badge"),
            "the count goes when its cause does"
        );
    }

    #[gpui_kit::test]
    fn offline_sync_and_active_torrents_badges_use_semantic_tones(cx: &mut TestAppContext) {
        use domain::{
            AppEvent, InfoHash, SectionFetch, TorrentFileRow, TorrentLink, TorrentListRow,
            TorrentOrigin, TorrentState,
        };
        use ui_state::{BadgeTone, TorrentStore};

        let shell = Shell::open(cx);
        let sender = shell.events(cx);
        let badge = |cx: &mut TestAppContext, route: &Route| {
            let route = route.clone();
            shell
                .view
                .read_with(cx, |shell, cx| shell.badges.read(cx).badge(&route))
        };

        assert_eq!(badge(cx, &Route::Sync), None, "no badge while online");
        sender
            .send(AppEvent::SectionFetch {
                section: HOME_POSTERS,
                state: SectionFetch::Offline { last_updated: None },
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            badge(cx, &Route::Sync),
            Some((1, BadgeTone::Info)),
            "offline sync shows an Info badge on Offline / Sync"
        );
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("rail-sync-badge").is_some(),
                "the Offline / Sync rail item shows its pill"
            );
        });
        sender
            .send(AppEvent::SectionFetch {
                section: HOME_POSTERS,
                state: SectionFetch::Ready,
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(badge(cx, &Route::Sync), None, "back online clears the pill");

        let torrents = cx.new(|_| TorrentStore::inert());
        shell.view.update(cx, |shell, cx| {
            shell.set_torrent_store(torrents.clone(), cx);
        });
        cx.update(|cx| {
            torrents.update(cx, |store, cx| {
                store.apply(
                    AppEvent::TorrentList(vec![TorrentListRow {
                        info_hash: InfoHash::from_bytes([7; 20]),
                        name: "ep.mkv".to_owned(),
                        origin: TorrentOrigin::Stream,
                        state: TorrentState::Downloading,
                        selected_done_bytes: 50,
                        selected_bytes: 100,
                        download_bps: 0,
                        upload_bps: 0,
                        peers: 0,
                        ratio_permille: 0,
                        link: Some(TorrentLink::new(domain::MediaId::new(1), 1, Some(7))),
                        files: vec![TorrentFileRow::new(0, "ep.mkv", 100, false)],
                        magnet: String::new(),
                    }]),
                    cx,
                );
            });
        });
        shell.act(cx, |_, _| {});
        assert_eq!(
            badge(cx, &Route::Torrents),
            Some((1, BadgeTone::Success)),
            "active torrents show a Success badge on Downloads"
        );
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("rail-torrents-badge").is_some(),
                "the Downloads rail item shows its pill"
            );
        });
    }

    #[gpui_kit::test]
    fn rail_clicks_switch_the_route(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        assert_eq!(shell.route(cx), Route::Home, "starts at home");

        shell.click(cx, "rail-discover");
        assert_eq!(shell.route(cx), Route::Discover, "after discover");

        shell.click(cx, "rail-schedule");
        assert_eq!(shell.route(cx), Route::Schedule, "after schedule");

        shell.click(cx, "rail-home");
        assert_eq!(shell.route(cx), Route::Home, "back home");
    }

    #[gpui_kit::test]
    fn the_torrents_route_is_labelled_downloads(cx: &mut TestAppContext) {
        assert_eq!(
            super::title(&Route::Torrents),
            "Downloads",
            "the sidebar and palette use the new label"
        );
        let shell = Shell::open(cx);
        shell.click(cx, "rail-torrents");
        assert_eq!(shell.route(cx), Route::Torrents, "the rail still opens it");
        shell.act(cx, |window, _| {
            assert!(
                has_text(window, "No active torrents"),
                "the empty state uses the shared widget's title"
            );
            assert!(!has_text(window, "No downloads"), "the old label is gone");
        });
    }

    #[gpui_kit::test]
    fn schedule_shows_empty_days_and_navigates_days(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        open_schedule(
            &shell,
            cx,
            vec![schedule_episode("Later this week", 3, 14, 30)],
        );
        assert_eq!(shell.route(cx), Route::Schedule);
        shell.act(cx, |window, _| {
            assert!(has_text(window, "Nothing airing on this day."), "empty day");
            assert!(!has_text(window, "Later this week"));
            let today = schedule_today();
            assert!(has_text(
                window,
                &format!(
                    "Today · {}, {} {}",
                    today.weekday(),
                    today.month(),
                    today.day()
                )
            ));
            assert!(window.try_find("schedule-day-6").is_some());
            assert!(window.try_find("schedule-day-7").is_none());
        });
        assert_schedule_day_accent(cx, &shell, "schedule-day-0");

        shell.click(cx, "schedule-day-3");
        shell.act(cx, |window, _| {
            assert!(has_text(window, "Later this week"));
            assert!(!has_text(window, "Nothing airing on this day."));
        });
        assert_schedule_day_accent(cx, &shell, "schedule-day-3");

        shell.click(cx, "schedule-day-4");
        shell.act(cx, |window, _| {
            assert!(
                has_text(window, "Nothing airing on this day."),
                "the next selected day is empty"
            );
            assert!(!has_text(window, "Later this week"));
        });
    }

    #[gpui_kit::test]
    fn schedule_orders_rows_by_local_broadcast_time(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let mut undated = schedule_episode("No broadcast date", 2, 12, 0);
        undated.airing_at = 0;
        open_schedule(
            &shell,
            cx,
            vec![
                schedule_episode("Evening broadcast", 2, 19, 0),
                undated,
                schedule_episode("Afternoon broadcast", 2, 14, 30),
            ],
        );
        shell.click(cx, "schedule-day-2");
        shell.act(cx, |window, _| {
            let texts = gpui_kit::base::test_support::texts(window);
            let titles: Vec<_> = texts
                .iter()
                .filter_map(|text| match text.text() {
                    title @ ("Afternoon broadcast" | "Evening broadcast") => Some(title),
                    _ => None,
                })
                .collect();
            assert_eq!(titles, ["Afternoon broadcast", "Evening broadcast"]);
            assert!(has_text(window, "14:30"));
            assert!(has_text(window, "19:00"));
            assert!(!has_text(window, "No broadcast date"));
        });
    }

    #[gpui_kit::test]
    fn schedule_rows_have_no_media_badges_or_hover_popup(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        open_schedule(
            &shell,
            cx,
            vec![schedule_episode("Airing media", 2, 14, 30)],
        );
        shell.click(cx, "schedule-day-2");
        shell.act(cx, |window, cx| {
            let poster = window.find("schedule-poster-0").bounds();
            window.pointer_move(poster.center(), None, cx);
        });
        shell.wait(cx, Duration::from_secs(1));
        shell.act(cx, |window, cx| {
            let popup_background: Background = cx.theme().colors.popover.into();
            assert!(
                !window
                    .painted_quads()
                    .into_iter()
                    .any(|quad| quad.background == popup_background),
                "hovering the poster must not paint a popover"
            );
            assert!(has_text(window, "EP 23"));
        });
        let row = shell.bounds(cx, "schedule-episode-0");
        let mut view = VisualTestContext::from_window(shell.window.into(), cx);
        assert!(view.debug_bounds("media-card-format").is_none());
        assert!(
            painted_at(&mut view, 0x1A_14_4F, row),
            "the row gets the accent wash"
        );
    }

    #[gpui_kit::test]
    fn schedule_status_advances_without_clicking(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        // One fixed midday instant seeds both the clock and the broadcast, so
        // no second boundary can put the start 31 simulated seconds away.
        let fixed = time::macros::datetime!(2026-06-15 12:00:00 UTC);
        shell.view.update(cx, |app, cx| {
            app.schedule_ui
                .update(cx, |ui, cx| ui.seed_clock_for_test(fixed, cx));
        });
        let start = fixed + time::Duration::seconds(30);
        let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
        assert_eq!(
            start.to_offset(offset).date(),
            fixed.to_offset(offset).date()
        );
        open_schedule(&shell, cx, vec![schedule_episode_at("Clock show", start)]);
        shell.act(cx, |window, _| {
            assert!(has_text(window, "In <1m"), "the start is within a minute");
        });

        shell.view.update(cx, |app, cx| {
            app.schedule_ui.update(cx, |ui, _| {
                ui.set_now_for_test(fixed + time::Duration::seconds(30));
            });
        });
        shell.wait(cx, Duration::from_secs(30));
        shell.act(cx, |window, _| {
            assert!(
                has_text(window, "Airing now"),
                "the clock refresh must run without a click"
            );
        });

        shell.view.update(cx, |app, cx| {
            app.schedule_ui.update(cx, |ui, _| {
                ui.set_now_for_test(fixed + time::Duration::seconds(90));
            });
        });
        shell.wait(cx, Duration::from_secs(60));
        shell.act(cx, |window, _| {
            assert!(
                has_text(window, "Aired"),
                "the first minute must end without a click"
            );
        });
    }

    #[gpui_kit::test]
    fn schedule_rows_follow_a_timezone_change(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.view.update(cx, |app, cx| {
            app.schedule_ui.update(cx, |ui, cx| {
                ui.set_zone_for_test(time::UtcOffset::UTC, cx);
            });
        });
        // 01:00 UTC on a Tuesday is Monday evening in New York.
        let tuesday = time::macros::datetime!(2026-06-16 01:00:00 UTC);
        open_schedule(&shell, cx, vec![schedule_episode_at("Zone show", tuesday)]);
        assert_eq!(
            schedule_row_dates(&shell, cx),
            [(
                time::macros::date!(2026 - 06 - 16),
                time::macros::time!(01:00)
            )],
        );

        let new_york = time::UtcOffset::from_hms(-4, 0, 0).expect("a valid test offset");
        shell.view.update(cx, |app, cx| {
            app.schedule_ui
                .update(cx, |ui, cx| ui.set_zone_for_test(new_york, cx));
        });
        assert_eq!(
            schedule_row_dates(&shell, cx),
            [(
                time::macros::date!(2026 - 06 - 15),
                time::macros::time!(21:00)
            )],
        );
    }

    fn schedule_row_dates(shell: &Shell, cx: &mut TestAppContext) -> Vec<(time::Date, time::Time)> {
        shell
            .view
            .update(cx, |app, cx| app.schedule_ui.read(cx).row_dates_for_test())
    }

    #[gpui_kit::test]
    fn opening_a_schedule_entry_navigates_to_its_anime(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        let airing = schedule_episode("Airing media", 2, 14, 30);
        let id = airing.media.anilist_id;
        open_schedule(&shell, cx, vec![airing]);
        shell.click(cx, "schedule-day-2");
        shell.act(cx, |window, _| {
            assert_eq!(window.find("schedule-open-0").label(), Some("Open details"));
        });
        shell.click(cx, "schedule-open-0");
        assert_eq!(shell.route(cx), Route::Entry { id, tab: None });
    }

    fn schedule_today() -> time::Date {
        time::OffsetDateTime::now_local()
            .unwrap_or_else(|_| time::OffsetDateTime::now_utc())
            .date()
    }

    fn assert_schedule_day_accent(cx: &mut TestAppContext, shell: &Shell, day: &'static str) {
        let bounds = shell.bounds(cx, day);
        let mut view = VisualTestContext::from_window(shell.window.into(), cx);
        assert_eq!(
            view.debug_bounds("schedule-day-active").unwrap().origin.x,
            bounds.origin.x,
            "the accent should mark {day}",
        );
        assert!(painted_at(&mut view, 0x3F_2E_B2, bounds));
    }

    fn schedule_episode(title: &str, day: i64, hour: u8, minute: u8) -> metadata::AiringEpisode {
        let date = schedule_today() + time::Duration::days(day);
        let local = date.with_hms(hour, minute, 0).unwrap();
        let estimate = local
            .assume_offset(time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC));
        let offset = time::UtcOffset::local_offset_at(estimate).unwrap_or(time::UtcOffset::UTC);
        let airing_at = i32::try_from(local.assume_offset(offset).unix_timestamp()).unwrap();
        let mut media = crate::discover::test_media(title);
        media.kind = Some(domain::MediaKind::Anime);
        metadata::AiringEpisode {
            media,
            episode: 23,
            airing_at,
            time_until_airing: 3600,
        }
    }

    fn schedule_episode_at(title: &str, at: time::OffsetDateTime) -> metadata::AiringEpisode {
        let mut media = crate::discover::test_media(title);
        media.kind = Some(domain::MediaKind::Anime);
        metadata::AiringEpisode {
            media,
            episode: 23,
            airing_at: i32::try_from(at.unix_timestamp()).unwrap(),
            time_until_airing: 30,
        }
    }

    fn open_schedule(
        shell: &Shell,
        cx: &mut TestAppContext,
        episodes: Vec<metadata::AiringEpisode>,
    ) {
        shell.click(cx, "rail-schedule");
        cx.run_until_parked();
        shell.view.update(cx, |app, cx| {
            app.discover_view.update(cx, |view, cx| {
                view.set_schedule_for_test(episodes, cx);
            });
        });
        // Flush the observer that resolves offsets and arms the redraw timer.
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn opening_a_list_card_navigates_to_its_entry(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.view.update(cx, |app, cx| {
            app.handle_lists_event(&ListsEvent::Open(42), cx);
        });
        assert_eq!(shell.route(cx), Route::Entry { id: 42, tab: None });
    }

    /// The Phase 0 exit criterion.
    #[gpui_kit::test]
    fn back_restores_the_scroll_position(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-discover");
        shell.act(cx, |window, cx| {
            window.scroll(
                "route-view",
                ScrollDelta::Pixels(point(px(0.), px(-600.))),
                cx,
            );
        });
        let scrolled = shell.offset(cx);
        assert!(
            scrolled.y < px(0.),
            "the list scrolled down, got {scrolled:?}"
        );

        shell.click(cx, "rail-home");
        assert_eq!(shell.offset(cx), Point::default(), "home opens at the top");

        shell.press(cx, BACK_KEY);
        assert_eq!(shell.route(cx), Route::Discover, "back returns to discover");
        assert_eq!(shell.offset(cx), scrolled, "discover is where it was left");
    }

    #[gpui_kit::test]
    fn titlebar_keys_and_mouse_buttons_walk_the_history(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "back");
        assert_eq!(
            shell.route(cx),
            Route::Home,
            "back is disabled with no history"
        );

        shell.click(cx, "rail-discover");
        shell.click(cx, "back");
        assert_eq!(shell.route(cx), Route::Home, "titlebar back");
        shell.click(cx, "forward");
        assert_eq!(shell.route(cx), Route::Discover, "titlebar forward");

        shell.press(cx, BACK_KEY);
        assert_eq!(shell.route(cx), Route::Home, "back key");
        shell.press(cx, FORWARD_KEY);
        assert_eq!(shell.route(cx), Route::Discover, "forward key");

        shell.mouse(cx, NavigationDirection::Back);
        assert_eq!(shell.route(cx), Route::Home, "mouse back button");
        shell.mouse(cx, NavigationDirection::Forward);
        assert_eq!(shell.route(cx), Route::Discover, "mouse forward button");
    }

    #[gpui_kit::test]
    fn the_palette_key_opens_the_palette_and_escape_closes_it(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        assert!(!shell.palette_open(cx), "closed at start");

        shell.press(cx, PALETTE_KEY);
        assert!(shell.palette_open(cx), "the shortcut opens it");

        shell.press(cx, "escape");
        assert!(!shell.palette_open(cx), "escape closes it");
    }

    #[gpui_kit::test]
    fn search_shortcuts_open_focus_type_and_close(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        assert!(!shell.palette_open(cx), "closed at start");

        for key in [SEARCH_KEY, SEARCH_ALIAS_KEY] {
            shell.press(cx, key);
            assert!(shell.palette_open(cx), "{key} opens the palette");
            assert_eq!(shell.query(cx), "/search ", "the field is ready for typing");

            shell.input(cx, "frieren");
            assert_eq!(
                shell.query(cx),
                "/search frieren",
                "typing goes into the field"
            );

            // Pressing the shortcut again selects the field's text instead
            // of stacking another popup, so the query is not replaced.
            shell.press(cx, key);
            assert!(shell.palette_open(cx), "{key} keeps one palette open");
            assert_eq!(
                shell.query(cx),
                "/search frieren",
                "re-pressing selects the field instead of stacking a popup"
            );

            shell.press(cx, "escape");
            assert!(shell.palette_open(cx), "the first escape clears the query");
            shell.press(cx, "escape");
            assert!(!shell.palette_open(cx), "the second escape closes it");
        }
    }

    #[gpui_kit::test]
    fn q_s_and_the_search_pill_open_the_palette(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);

        shell.press(cx, "q");
        assert!(shell.palette_open(cx), "q opens it");
        assert_eq!(shell.mode(cx), Mode::Navigate, "q opens it to navigate");
        shell.press(cx, "escape");

        shell.press(cx, "s");
        assert!(shell.palette_open(cx), "s opens it");
        assert_eq!(shell.query(cx), "/search ", "s opens it in /search mode");
        assert_eq!(shell.mode(cx), Mode::Search, "in search mode");
        shell.press(cx, "escape");
        assert!(!shell.palette_open(cx), "one escape closes a bare /search");

        shell.click(cx, "search-pill");
        assert!(shell.palette_open(cx), "the pill opens it");
        assert_eq!(shell.query(cx), "", "reopens with an empty query");
    }

    #[gpui_kit::test]
    fn the_palette_navigation_group_restores_back_and_forward(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-discover");
        assert_eq!(shell.route(cx), Route::Discover);

        shell.click(cx, "search-pill");
        assert!(shell.palette_open(cx));
        shell.press(cx, "enter");
        cx.run_until_parked();
        assert_eq!(shell.route(cx), Route::Home, "Go back restores Home");
        assert!(!shell.palette_open(cx), "the palette closed");

        shell.click(cx, "search-pill");
        shell.press(cx, "enter");
        cx.run_until_parked();
        assert_eq!(
            shell.route(cx),
            Route::Discover,
            "Go forward redoes Discover"
        );
        assert!(!shell.palette_open(cx));
    }

    #[gpui_kit::test]
    fn picking_a_route_navigates_and_closes(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(OpenCommandPalette), cx);
        });
        assert!(shell.palette_open(cx), "the action opens it");

        // Plain text now searches anime, so pick a route from the empty
        // palette's route list instead (#355).
        shell.press(cx, "down");
        shell.press(cx, "enter");
        cx.run_until_parked();

        assert_eq!(shell.route(cx), Route::Discover, "navigated to discover");
        assert!(!shell.palette_open(cx), "the palette closed");

        shell.press(cx, "q");
        assert!(shell.palette_open(cx), "focus is back on the shell");
    }

    #[gpui_kit::test]
    fn slash_commands_switch_the_mode(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.press(cx, "q");

        shell.input(cx, "/anime");
        assert_eq!(shell.mode(cx), Mode::Anime, "typing /anime switches");
        shell.act(cx, |window, _| {
            assert!(window.find("palette-empty").visible(), "empty state shown");
        });
        // With text typed, escape clears the query and the palette stays.
        shell.input(cx, " naruto");
        assert_eq!(shell.mode(cx), Mode::Anime, "still anime with text");
        shell.press(cx, "escape");
        assert!(shell.palette_open(cx), "still open");
        assert_eq!(shell.query(cx), "", "query cleared");

        shell.input(cx, "frieren");
        assert_eq!(shell.mode(cx), Mode::Anime, "plain text searches anime");
        assert_eq!(shell.query(cx), "frieren", "the plain text is the search");
        shell.press(cx, "escape");
        assert!(shell.palette_open(cx), "still open");
        assert_eq!(shell.query(cx), "", "escape clears the plain text");

        shell.input(cx, "/ANIME  Frieren");
        assert_eq!(
            shell.mode(cx),
            Mode::Anime,
            "the prefix is case-insensitive"
        );
        assert_eq!(
            shell.query(cx),
            "/ANIME  Frieren",
            "the typed prefix is kept"
        );
        shell.press(cx, "escape");
        assert!(shell.palette_open(cx), "still open");
        assert_eq!(shell.query(cx), "", "escape clears the prefix");

        shell.input(cx, "/torrent abc");
        assert_eq!(
            shell.mode(cx),
            Mode::Navigate,
            "an unrelated prefix is not anime"
        );

        shell.input(cx, "/manga");
        assert_eq!(shell.mode(cx), Mode::Navigate, "/manga is not a mode");
        assert_eq!(shell.route(cx), Route::Home, "no navigation");
    }

    // Must match the `any(target_os = "windows", target_os = "linux")` arm in
    // ui-state's actions.rs.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    const ALT_BACK_KEY: &str = "alt-left";
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    const ALT_FORWARD_KEY: &str = "alt-right";

    /// Alt+left/right walk the same history as the main keys on Windows and
    /// Linux.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    #[gpui_kit::test]
    fn alt_arrows_walk_the_history(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        shell.click(cx, "rail-discover");
        shell.click(cx, "rail-schedule");
        shell.click(cx, "rail-home");

        shell.press(cx, ALT_BACK_KEY);
        assert_eq!(shell.route(cx), Route::Schedule, "alt+left goes back");

        shell.press(cx, ALT_FORWARD_KEY);
        assert_eq!(shell.route(cx), Route::Home, "alt+right goes forward");
    }

    #[gpui_kit::test]
    fn the_discover_route_shows_its_view(cx: &mut TestAppContext) {
        let shell = Shell::open(cx);
        assert!(
            !shell.shows(cx, "discover-view"),
            "Home shows no Discover view"
        );

        shell.click(cx, "rail-discover");
        cx.run_until_parked();
        shell.act(cx, |_, _| {});

        assert!(
            shell.shows(cx, "discover-view"),
            "Discover renders its view"
        );
        assert!(
            shell.shows(cx, "discover-section-Popular Anime-card-0"),
            "the Discover loader's section renders a card"
        );
    }

    #[gpui_kit::test]
    fn discover_uses_the_account_name_and_follows_account_changes(cx: &mut TestAppContext) {
        let active = |name: &str| AniListAccountState::Active {
            name: name.to_owned(),
            avatar: None,
            expires_at: std::time::UNIX_EPOCH + Duration::from_hours(500_000),
            expiring: false,
        };
        let shell = Shell::open_with_account(cx, active("FrierenFan"));
        shell.click(cx, "rail-discover");
        cx.run_until_parked();
        assert_eq!(
            shell.users.borrow().as_slice(),
            [Some("FrierenFan".to_owned())],
            "the loader gets the AniList name, not an empty string"
        );

        let account = cx.read(|app| shell.view.read(app).account.clone());
        for (event, expected) in [
            (
                AppEvent::AccountChanged(active("Himmel")),
                Some("Himmel".to_owned()),
            ),
            (
                AppEvent::AccountChanged(AniListAccountState::LoggedOut),
                None,
            ),
        ] {
            cx.update(|cx| {
                account.update(cx, |account, cx| account.apply(event, cx));
            });
            cx.run_until_parked();
            assert_eq!(
                shell.users.borrow().last().cloned().flatten(),
                expected,
                "the loader follows the current account"
            );
        }
        assert_eq!(
            shell.users.borrow().len(),
            3,
            "each account change reloads exactly once"
        );
    }

    /// How the loopback AniList answers Search requests.
    #[derive(Clone, Copy)]
    enum SearchResponse {
        Success,
        Failure,
    }

    /// A shell whose Search screen talks to a loopback AniList that records
    /// every request and returns enough cards to scroll.
    struct SearchShell {
        window: WindowHandle<Root>,
        view: Entity<AppShell>,
        requests: Arc<AtomicUsize>,
        _runtime: tokio::runtime::Runtime,
        _dir: tempfile::TempDir,
    }

    impl SearchShell {
        fn open(cx: &mut TestAppContext) -> Self {
            Self::open_with_options(cx, 1, SearchResponse::Success)
        }

        fn open_with_pages(cx: &mut TestAppContext, pages: u32) -> Self {
            Self::open_with_options(cx, pages, SearchResponse::Success)
        }

        fn open_failing(cx: &mut TestAppContext) -> Self {
            Self::open_with_options(cx, 1, SearchResponse::Failure)
        }

        #[expect(
            clippy::too_many_lines,
            reason = "one test harness builds a mock AniList server and its window"
        )]
        fn open_with_options(
            cx: &mut TestAppContext,
            pages: u32,
            response: SearchResponse,
        ) -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(1)
                .build()
                .expect("runtime");

            let fixture: Value = serde_json::from_str(
                &std::fs::read_to_string(format!(
                    "{}/../metadata/tests/fixtures/search_frieren.json",
                    env!("CARGO_MANIFEST_DIR")
                ))
                .expect("fixture"),
            )
            .expect("valid JSON");
            let first = fixture["data"]["Page"]["media"][0].clone();

            let requests = Arc::new(AtomicUsize::new(0));
            let app = Router::new()
                .route(
                    "/",
                    post(
                        move |State((hits, pages, mode)): State<(
                            Arc<AtomicUsize>,
                            u32,
                            SearchResponse,
                        )>,
                              Json(request): Json<Value>| {
                            hits.fetch_add(1, Ordering::SeqCst);
                            let page = request["variables"]["page"].as_u64().unwrap_or(1);
                            let media: Vec<Value> = (0..120)
                                .map(|i| {
                                    let mut card = first.clone();
                                    card["id"] = json!(page * 10_000 + i);
                                    card
                                })
                                .collect();
                            let body = json!({
                                "data": {"Page": {
                                    "pageInfo": {"hasNextPage": page < u64::from(pages)},
                                    "media": media,
                                }}
                            });
                            async move {
                                if matches!(mode, SearchResponse::Failure) {
                                    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({})))
                                } else {
                                    (StatusCode::OK, Json(body))
                                }
                            }
                        },
                    ),
                )
                .with_state((Arc::clone(&requests), pages, response));
            let listener = runtime
                .block_on(TcpListener::bind("127.0.0.1:0"))
                .expect("bind");
            let address = listener.local_addr().expect("address");
            runtime.spawn(async move { axum::serve(listener, app).await.expect("serve") });

            let db = runtime
                .block_on(db::Db::open(&dir.path().join("autumn.db")))
                .expect("db");
            let http = net::Client::builder()
                .max_retries(0)
                .build()
                .expect("client");
            let anilist = metadata::AniList::with_endpoint(http, format!("http://{address}/"));
            let catalog = metadata::CatalogCache::new(
                anilist.clone(),
                net::PosterCache::new(dir.path()).expect("poster cache"),
            );
            let (window, view) = cx.update(|cx| {
                gpui_kit::init(cx);
                ui_theme::init(cx);
                ui_state::actions::bind_keys(cx);
                cx.set_reduce_motion(true);
                ui_state::bridge::init(cx, runtime.handle().clone());
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1280.), px(800.)),
                    })),
                    ..WindowOptions::default()
                };
                gpui_kit::open_window(options, cx, |window, cx| {
                    let fetch_status = cx.new(|_| FetchStatus::default());
                    let account = cx.new(|_| AccountStore::default());
                    let entry_store = cx.new(|_| EntryStore::new(pending_services()));
                    let home_store = cx.new(|_| HomeStore::new(pending_services()));
                    cx.new(|cx| {
                        AppShell::new_with_palette_sources(
                            RailPrefs::default(),
                            settings::PlaybackSettings::default(),
                            crate::shell::PlaybackServices::inert(),
                            settings::NetworkSettings::default(),
                            crate::shell::NetworkServices::inert(),
                            settings::LibrarySettings::default(),
                            crate::shell::LibraryServices::inert(),
                            TorrentSettings::default(),
                            TorrentServices::inert(),
                            settings::AutoSelectSettings::default(),
                            crate::shell::AutoSelectServices::inert(),
                            cx.new(|_| {
                                ui_state::LibraryStore::new(
                                    ui_state::test_support::pending_services(),
                                )
                            }),
                            cx.new(|_| {
                                ui_state::ScanSummariesStore::new(
                                    ui_state::test_support::pending_services(),
                                )
                            }),
                            cx.new(|_| {
                                ui_state::LibraryExplorerStore::new(
                                    ui_state::test_support::pending_services(),
                                )
                            }),
                            fetch_status,
                            account,
                            "https://example.test/login".to_owned(),
                            |_, _| Task::ready(()),
                            |_, _| Task::ready(Ok(42)),
                            |_, _| Task::ready(()),
                            Rc::new(|_: Option<String>, _: &App| {
                                Task::ready(Ok::<_, BridgeError>(DiscoverUpdate::default()))
                            }),
                            entry_store,
                            cx.new(|_| {
                                ui_state::EntryLibraryStore::new(
                                    ui_state::test_support::pending_services(),
                                )
                            }),
                            home_store,
                            cx.new(|_| PlaybackStore::new(pending_services())),
                            cx.new(|_| ui_state::ExtensionsStore::inert()),
                            settings::GeneralSettings {
                                onboarding_completed: true,
                            },
                            crate::shell::GeneralServices::inert(),
                            true,
                            db.clone(),
                            anilist,
                            catalog,
                            PlatformGateway::new(db),
                            window,
                            cx,
                        )
                    })
                })
                .expect("open window")
            });
            Self {
                window: window.downcast::<Root>().expect("root window"),
                view,
                requests,
                _runtime: runtime,
                _dir: dir,
            }
        }

        fn act(
            &self,
            cx: &mut TestAppContext,
            action: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
        ) {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
                window.render_frame(cx);
            })
            .unwrap();
        }

        fn settle(&self, cx: &mut TestAppContext) {
            cx.executor().allow_parking();
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                cx.run_until_parked();
                self.act(cx, |_, _| {});
            }
        }

        fn click(&self, cx: &mut TestAppContext, id: &'static str) {
            self.act(cx, |window, cx| window.click(id, cx));
        }

        fn fire_card_open(&self, cx: &mut TestAppContext, index: usize) {
            self.act(cx, |window, app| {
                let grid = self.view.read_with(app, |shell, app| {
                    shell
                        .search
                        .as_ref()
                        .map(|search| search.read_with(app, |search, _| search.grid_entity()))
                });
                if let Some(grid) = grid {
                    let open = grid.read_with(app, |grid, _| grid.open_action());
                    if let Some(open) = open {
                        open(index, window, app);
                    }
                }
            });
        }

        fn press(&self, cx: &mut TestAppContext, key: &'static str) {
            self.act(cx, |window, cx| window.press(key, cx));
        }

        fn grid_offset(&self, cx: &mut TestAppContext) -> Point<Pixels> {
            self.view.read_with(cx, |shell, cx| {
                shell.search.as_ref().map_or(Point::default(), |search| {
                    search.read_with(cx, SearchScreen::scroll_offset)
                })
            })
        }

        fn query_text(&self, cx: &mut TestAppContext) -> String {
            self.view.read_with(cx, |shell, cx| {
                shell.search.as_ref().map_or_else(String::new, |search| {
                    search.read_with(cx, SearchScreen::query_text)
                })
            })
        }

        fn set_query(&self, cx: &mut TestAppContext, text: &str) {
            self.view.update(cx, |shell, cx| {
                if let Some(search) = &shell.search {
                    search.update(cx, |search, cx| search.set_query_text(text, cx));
                }
            });
        }

        fn genres_state(&self, cx: &mut TestAppContext) -> (String, usize) {
            self.view.read_with(cx, |shell, cx| {
                shell.search.as_ref().map_or_else(
                    || (String::new(), 0),
                    |search| search.read_with(cx, SearchScreen::genres_text_and_cursor),
                )
            })
        }

        fn set_genres(&self, cx: &mut TestAppContext, text: &str, cursor: usize) {
            self.view.update(cx, |shell, cx| {
                if let Some(search) = &shell.search {
                    search.update(cx, |search, cx| search.set_genres_text(text, cursor, cx));
                }
            });
        }

        fn schedule_apply(&self, cx: &mut TestAppContext) {
            self.view.update(cx, |shell, cx| {
                if let Some(search) = &shell.search {
                    search.update(cx, SearchScreen::schedule_apply_now);
                }
            });
        }
    }

    #[gpui_kit::test]
    fn opening_the_shell_makes_no_search_request(cx: &mut TestAppContext) {
        let shell = SearchShell::open(cx);
        shell.settle(cx);

        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            0,
            "creating the screen must not spend an AniList request"
        );
        assert_eq!(
            shell.view.read_with(cx, |shell, _| shell.route()),
            Route::Home,
            "startup must not jump to Search"
        );
    }

    #[gpui_kit::test]
    fn back_restores_the_search_grid_offset_and_text(cx: &mut TestAppContext) {
        let shell = SearchShell::open(cx);
        let first = SearchFilters {
            query: Some("frieren".to_owned()),
            ..SearchFilters::default()
        };
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(first.clone()), cx);
        });
        shell.settle(cx);
        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            1,
            "first page fetched"
        );
        assert_eq!(
            shell.query_text(cx),
            "frieren",
            "the route's query is shown"
        );

        let saved = point(px(0.), px(-600.));
        shell.view.update(cx, |shell, cx| {
            if let Some(search) = &shell.search {
                search.update(cx, |search, cx| {
                    search.restore_scroll(saved, cx);
                });
            }
        });
        shell.settle(cx);
        assert_eq!(shell.grid_offset(cx), saved, "the grid is scrolled");

        // A filter button commits a second route, saving the grid offset.
        shell.click(cx, "search-sort");
        shell.settle(cx);
        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            2,
            "one request per change"
        );
        let second = shell.view.read_with(cx, |shell, _| shell.route());
        assert_ne!(
            second,
            Route::Search(first.clone()),
            "a new route was pushed"
        );

        // Typing a newer query commits a third route; its text is what Back
        // must replace with the older route's text.
        shell.set_query(cx, "vinland");
        shell.settle(cx);
        assert_eq!(shell.query_text(cx), "vinland");

        shell.press(cx, BACK_KEY);
        shell.settle(cx);

        assert_eq!(
            shell.view.read_with(cx, |shell, _| shell.route()),
            Route::Search(first.clone()),
            "Back restores the earlier filters"
        );
        assert_eq!(shell.grid_offset(cx), saved, "the grid offset comes back");
        assert_eq!(
            shell.query_text(cx),
            "frieren",
            "the old query is written back"
        );
        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            2,
            "Back restores cached results without another request"
        );
    }

    #[gpui_kit::test]
    fn scrolling_near_the_end_pages_without_a_button(cx: &mut TestAppContext) {
        let shell = SearchShell::open_with_pages(cx, 3);
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(SearchFilters::default()), cx);
        });
        shell.settle(cx);
        assert_eq!(shell.requests.load(Ordering::SeqCst), 1, "first page only");

        shell.act(cx, |window, cx| {
            assert!(
                window.try_find("search-more").is_none(),
                "paging is driven by scrolling, not a button"
            );
            window.scroll(
                "poster-grid",
                // Well past the end, whatever the measured column count.
                ScrollDelta::Pixels(point(px(0.), px(-20_000.))),
                cx,
            );
        });
        shell.settle(cx);

        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            2,
            "scrolling to the end fetched exactly one more page"
        );
    }

    #[gpui_kit::test]
    fn a_filter_button_folds_in_text_that_is_not_committed_yet(cx: &mut TestAppContext) {
        let shell = SearchShell::open(cx);
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(SearchFilters::default()), cx);
        });
        shell.settle(cx);

        // Text sitting in the input but not yet committed must survive the
        // next button click instead of being dropped when it replaces the task.
        shell.set_query(cx, "frieren");
        shell.click(cx, "search-sort");
        shell.settle(cx);

        let route = shell.view.read_with(cx, |shell, _| shell.route());
        assert!(
            matches!(route, Route::Search(_)),
            "the shell stayed on Search"
        );
        if let Route::Search(filters) = route {
            assert_eq!(
                filters.query.as_deref(),
                Some("frieren"),
                "the pending query is part of the committed filters"
            );
            assert!(
                filters.sort.is_some(),
                "the button's change was applied too"
            );
        }
    }

    #[gpui_kit::test]
    fn a_failed_first_load_shows_the_error(cx: &mut TestAppContext) {
        let shell = SearchShell::open_failing(cx);
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(SearchFilters::EMPTY), cx);
        });
        shell.settle(cx);

        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            1,
            "exactly one request was made"
        );
        let message = shell.view.read_with(cx, |shell, cx| {
            shell.search.as_ref().and_then(|search| {
                search.read_with(cx, |search, _| search.error_text().map(str::to_owned))
            })
        });
        assert!(
            message
                .as_deref()
                .is_some_and(|text| text.contains("HTTP 500")),
            "the cache-miss failure is kept: {message:?}"
        );
        let shown = cx
            .update_window(shell.window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.find("search-error").visible()
            })
            .expect("window is open");
        assert!(shown, "a cache-miss failure is surfaced in the UI");
    }

    #[gpui_kit::test]
    fn a_typed_commit_leaves_the_genres_input_and_caret_alone(cx: &mut TestAppContext) {
        let shell = SearchShell::open(cx);
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(SearchFilters::EMPTY), cx);
        });
        shell.settle(cx);

        shell.set_genres(cx, "action,com,", 10);
        assert_eq!(shell.genres_state(cx), ("action,com,".to_owned(), 10));

        // The button folds in the pending text and navigates forward; the
        // restored filters must not rewrite what the user just typed.
        shell.click(cx, "search-sort");
        shell.settle(cx);

        assert_eq!(
            shell.genres_state(cx),
            ("action,com,".to_owned(), 10),
            "the unformatted text and caret survive the forward commit"
        );
    }

    #[gpui_kit::test]
    fn back_on_a_cache_hit_cancels_a_pending_typed_commit(cx: &mut TestAppContext) {
        let shell = SearchShell::open(cx);
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(SearchFilters::EMPTY), cx);
        });
        shell.settle(cx);
        shell.click(cx, "search-sort");
        shell.settle(cx);
        let requests = shell.requests.load(Ordering::SeqCst);

        shell.set_query(cx, "frieren");
        shell.schedule_apply(cx);
        // Back lands on a cached filter set before the debounce expires.
        shell.press(cx, BACK_KEY);
        shell.settle(cx);

        assert_eq!(
            shell.view.read_with(cx, |shell, _| shell.route()),
            Route::Search(SearchFilters::EMPTY),
            "Back wins over the pending typed commit"
        );
        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            requests,
            "the cancelled commit made no request"
        );
    }

    #[gpui_kit::test]
    fn opening_a_result_then_back_restores_the_search_filters_and_grid(cx: &mut TestAppContext) {
        let shell = SearchShell::open(cx);
        let filters = SearchFilters {
            query: Some("frieren".to_owned()),
            ..SearchFilters::EMPTY
        };
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(filters.clone()), cx);
        });
        shell.settle(cx);
        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            1,
            "first page fetched"
        );

        let saved = point(px(0.), px(-600.));
        shell.view.update(cx, |shell, cx| {
            if let Some(search) = &shell.search {
                search.update(cx, |search, cx| search.restore_scroll(saved, cx));
            }
        });
        shell.settle(cx);
        assert_eq!(shell.grid_offset(cx), saved, "the grid is scrolled");

        // Open a result through the grid's Open callback, as the card's
        // context menu does, so the on_open wiring is exercised end to end.
        shell.fire_card_open(cx, 14);
        shell.settle(cx);

        assert_eq!(
            shell.view.read_with(cx, |shell, _| shell.route()),
            Route::Entry {
                id: 10_014,
                tab: None
            },
            "a result opens Entry with its AniList id"
        );

        shell.press(cx, BACK_KEY);
        shell.settle(cx);

        assert_eq!(
            shell.view.read_with(cx, |shell, _| shell.route()),
            Route::Search(filters.clone()),
            "Back restores the committed filters"
        );
        assert_eq!(shell.query_text(cx), "frieren", "the query comes back");
        assert_eq!(shell.grid_offset(cx), saved, "the grid offset comes back");
        assert_eq!(
            shell.requests.load(Ordering::SeqCst),
            1,
            "Back restores cached results without another request"
        );
    }

    #[gpui_kit::test]
    fn a_restored_manga_format_is_cleared(cx: &mut TestAppContext) {
        let shell = SearchShell::open(cx);
        let restored = SearchFilters {
            kind: Some(domain::MediaKind::Manga),
            format: Some(ui_state::SearchFormat::Manga),
            ..SearchFilters::EMPTY
        };
        shell.view.update(cx, |shell, cx| {
            shell.navigate(Route::Search(restored), cx);
        });
        shell.settle(cx);

        let committed = shell.view.read_with(cx, |shell, cx| {
            shell
                .search
                .as_ref()
                .map(|search| search.read(cx).filters().clone())
        });
        assert_eq!(
            committed,
            Some(SearchFilters::EMPTY),
            "the manga kind and format are dropped before the query is sent"
        );
    }

    fn extension_row(id: &str) -> ui_state::ExtensionSummary {
        ui_state::ExtensionSummary::new(domain::ExtensionId::new(id), id, "1.0.0", "luau")
    }

    fn extension_failure() -> domain::ExtensionFailure {
        domain::ExtensionFailure::new(
            domain::FailureKind::CpuLimit,
            "provider exceeded its limit",
            std::time::SystemTime::UNIX_EPOCH,
        )
        .with_query(Some("Frieren".to_owned()))
    }

    fn open_installed(
        cx: &mut TestAppContext,
        services: &ui_state::test_support::ExtensionServices,
    ) -> (
        Shell,
        Entity<ui_state::ExtensionsStore>,
        tokio::runtime::Runtime,
    ) {
        let shell = Shell::open(cx);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| ui_state::bridge::init(cx, runtime.handle().clone()));
        let store =
            cx.new(|_| ui_state::ExtensionsStore::new(std::sync::Arc::new(services.clone())));
        shell.view.update(cx, |shell, cx| {
            shell.attach_extensions(store.clone(), cx);
            shell.navigate(
                Route::Extensions {
                    tab: None,
                    extension: None,
                },
                cx,
            );
        });
        settle_extensions(cx, &store, |store| !store.installed().is_empty());
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "extensions-screen"));
        (shell, store, runtime)
    }

    /// Drives the foreground until the asynchronous bridge call has been applied.
    fn settle_extensions(
        cx: &mut TestAppContext,
        store: &Entity<ui_state::ExtensionsStore>,
        ready: impl Fn(&ui_state::ExtensionsStore) -> bool,
    ) {
        for _ in 0..100 {
            cx.run_until_parked();
            if store.read_with(cx, |store, _| ready(store)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            store.read_with(cx, |store, _| ready(store)),
            "Extensions store did not settle"
        );
    }

    #[gpui_kit::test]
    fn installed_orders_action_rows_first_and_shows_their_pills(cx: &mut TestAppContext) {
        use domain::{ExtensionHealth, ExtensionId};
        use ui_state::test_support::ExtensionServices;

        let mut disabled = extension_row("B-disabled");
        disabled.enabled = false;
        let mut auto = extension_row("Y-auto");
        auto.health = ExtensionHealth::AutoDisabled(Some(extension_failure()));
        let mut failed = extension_row("M-failing");
        failed.health = ExtensionHealth::Failing(extension_failure());
        let mut configured = extension_row("L-configure");
        configured.needs_configuration = true;
        configured.missing_settings = vec!["API key".to_owned(), "Region".to_owned()];
        let mut orphan = extension_row("Z-orphan");
        orphan.removed_origin = Some("https://repo.test/index.json".to_owned());
        let services = ExtensionServices::new(vec![
            orphan,
            extension_row("T-update"),
            disabled,
            auto,
            extension_row("A-healthy"),
            failed,
            configured,
        ]);
        services.set_offers(vec![(ExtensionId::new("T-update"), "2.0.0".to_owned())]);
        let (shell, _, _runtime) = open_installed(cx, &services);

        shell.act(cx, |window, _| {
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.text() == "Needs configuration · API key, Region"),
                "configuration pill shows just the missing labels",
            );
            let expected = [
                ("L-configure", Some("extension-pill-configuration")),
                ("M-failing", Some("extension-pill-failing")),
                ("T-update", Some("extension-pill-update")),
                ("Y-auto", Some("extension-pill-auto-disabled")),
                ("A-healthy", None),
                ("B-disabled", None),
                ("Z-orphan", Some("extension-pill-orphan")),
            ];
            let mut last = px(0.);
            for (id, pill) in expected {
                let row = gpui_kit::SharedString::from(format!("extension-row-{id}"));
                let top = window.find(row.clone()).bounds().origin.y;
                assert!(top > last, "{id} is out of order");
                last = top;
                let within = window.within(row);
                for candidate in [
                    "extension-pill-configuration",
                    "extension-pill-failing",
                    "extension-pill-update",
                    "extension-pill-auto-disabled",
                    "extension-pill-orphan",
                ] {
                    assert_eq!(
                        within.try_find(candidate).is_some(),
                        pill == Some(candidate),
                        "{id}: {candidate}"
                    );
                }
            }
        });
    }

    #[gpui_kit::test]
    fn installed_search_filters_by_name_and_id_and_can_be_cleared(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::ExtensionServices;

        let subsplease = ui_state::ExtensionSummary::new(
            ExtensionId::new("subsplease"),
            "SubsPlease".to_owned(),
            "1.0.0".to_owned(),
            "luau".to_owned(),
        );
        let nyaa = ui_state::ExtensionSummary::new(
            ExtensionId::new("nyaa"),
            "Nyaa Torrents".to_owned(),
            "1.0.0".to_owned(),
            "luau".to_owned(),
        );
        let services = ExtensionServices::new(vec![subsplease, nyaa]);
        let (shell, _, _runtime) = open_installed(cx, &services);

        shell.act(cx, |window, _| {
            assert!(window.try_find("extensions-installed-search").is_some());
            assert!(window.try_find("extension-row-subsplease").is_some());
            assert!(window.try_find("extension-row-nyaa").is_some());
        });

        type_in_field(&shell, cx, "extensions-installed-search", "SUBS");
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("extension-row-subsplease").is_some(),
                "name matches case-insensitively"
            );
            assert!(
                window.try_find("extension-row-nyaa").is_none(),
                "a non-matching row is hidden"
            );
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .iter()
                    .any(|text| text.text() == "2"),
                "the tab pill still counts both installed extensions"
            );
        });

        type_in_field(&shell, cx, "extensions-installed-search", "nyaa");
        shell.act(cx, |window, _| {
            assert!(
                window.try_find("extension-row-nyaa").is_some(),
                "the slug matches even when it is not the display name"
            );
            assert!(window.try_find("extension-row-subsplease").is_none());
        });

        type_in_field(&shell, cx, "extensions-installed-search", "zzz");
        shell.act(cx, |window, _| {
            assert!(window.try_find("extensions-installed-no-match").is_some());
            assert!(
                window.try_find("extensions-updates-toolbar").is_some(),
                "the update toolbar stays available while rows are filtered out"
            );
            let texts = gpui_kit::base::test_support::texts(window);
            assert!(
                texts
                    .iter()
                    .any(|text| text.text() == "No installed extensions match “zzz”"),
                "the no-match message names the search"
            );
            assert!(
                window
                    .try_find("extensions-installed-clear-search")
                    .is_some(),
                "the clear action is available"
            );
        });

        shell.click(cx, "extensions-installed-clear-search");
        shell.act(cx, |window, _| {
            assert!(window.try_find("extensions-installed-no-match").is_none());
            assert!(window.try_find("extension-row-subsplease").is_some());
            assert!(window.try_find("extension-row-nyaa").is_some());
        });
    }

    #[gpui_kit::test]
    fn installed_can_enable_and_confirm_remove_from_the_row_menu(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::{ExtensionCommand, ExtensionServices};

        let mut row = extension_row("nyaa");
        row.enabled = false;
        let services = ExtensionServices::new(vec![row]);
        let (shell, store, _runtime) = open_installed(cx, &services);
        let id = ExtensionId::new("nyaa");

        shell.click(cx, "extension-toggle-nyaa");
        assert!(!shell.shows(cx, "extension-sheet"));
        settle_extensions(cx, &store, |store| {
            store.extension(&id).is_some_and(|row| row.enabled)
        });
        assert_eq!(services.calls(), [(ExtensionCommand::Enable, id.clone())]);

        shell.click(cx, "extension-more-nyaa");
        assert!(!shell.shows(cx, "extension-sheet"));
        shell.pick(cx, 2);
        shell.act(cx, |window, cx| assert!(window.has_active_dialog(cx)));
        assert_eq!(
            services.calls().len(),
            1,
            "opening the dialog keeps the extension"
        );

        shell.click(cx, "extension-remove-confirm");
        settle_extensions(cx, &store, |store| store.extension(&id).is_none());
        shell.act(cx, |window, cx| assert!(!window.has_active_dialog(cx)));
        assert!(!shell.shows(cx, "extension-row-nyaa"));
        assert_eq!(
            services.calls(),
            [
                (ExtensionCommand::Enable, id.clone()),
                (ExtensionCommand::Uninstall, id),
            ]
        );
    }

    #[gpui_kit::test]
    fn installed_details_expand_and_copy_the_latest_failure(cx: &mut TestAppContext) {
        use domain::{ExtensionHealth, ExtensionId};
        use ui_state::test_support::ExtensionServices;

        let failure = extension_failure();
        let mut row = extension_row("nyaa");
        row.health = ExtensionHealth::Failing(failure.clone());
        row.traceback = Some("old traceback".to_owned());
        let services = ExtensionServices::new(vec![row]);
        let (shell, store, _runtime) = open_installed(cx, &services);

        assert!(!shell.shows(cx, "extension-error-copy-nyaa"));
        shell.click(cx, "extension-details-nyaa");
        assert!(shell.shows(cx, "extension-error-copy-nyaa"));

        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.apply(
                    &AppEvent::ExtensionHealthChanged {
                        id: ExtensionId::new("nyaa"),
                        health: ExtensionHealth::Failing(failure),
                        traceback: Some("new traceback".to_owned()),
                    },
                    cx,
                );
            });
        });
        shell.click(cx, "extension-error-copy-nyaa");
        shell.act(cx, |window, _| {
            let texts = gpui_kit::base::test_support::texts(window);
            for expected in [
                "Search for “Frieren”",
                "new traceback",
                "Clears on its own after the next successful search",
            ] {
                assert!(
                    texts.iter().any(|text| text.text() == expected),
                    "missing {expected}"
                );
            }
        });
        let text = cx.update(|cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap()
        });
        assert!(
            text.starts_with("provider exceeded its limit\nSearch for “Frieren”\n"),
            "{text}"
        );
        assert!(text.contains(" ago\nnew traceback"), "{text}");

        shell.click(cx, "extension-details-nyaa");
        assert!(!shell.shows(cx, "extension-error-copy-nyaa"));
    }

    #[gpui_kit::test]
    fn extension_three_strike_toast_opens_the_installed_route_for_its_id(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::ExtensionServices;

        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, store, _runtime) = open_installed(cx, &services);
        let id = ExtensionId::new("nyaa");
        shell.act(cx, |window, _| window.activate_window());
        assert!(!shell.shows(cx, "extension-autodisable-open"));

        cx.update(|cx| {
            store.update(cx, |store, cx| {
                store.apply(
                    &AppEvent::ExtensionAutoDisabled {
                        id: id.clone(),
                        failure: extension_failure(),
                    },
                    cx,
                );
            });
        });
        shell.act(cx, |_, _| {});
        shell.click(cx, "extension-autodisable-open");
        assert_eq!(
            shell.route(cx),
            Route::Extensions {
                tab: None,
                extension: Some(id)
            }
        );
    }

    // ---- #314 extension detail sheet ----

    fn sheet_settings_view() -> ui_state::ExtensionSettingsView {
        ui_state::ExtensionSettingsView::new(
            vec![
                ui_state::SettingFieldView::new(
                    "token",
                    "API token",
                    ui_state::SettingKindView::Secret,
                    ui_state::SettingValueView::Unset,
                ),
                ui_state::SettingFieldView::new(
                    "limit",
                    "Limit",
                    ui_state::SettingKindView::Number {
                        min: Some(0.0),
                        max: Some(10.0),
                        integer: true,
                        default: None,
                    },
                    ui_state::SettingValueView::Number(1.0),
                ),
            ],
            vec![],
            false,
        )
    }

    fn open_sheet(
        cx: &mut TestAppContext,
        services: &ui_state::test_support::ExtensionServices,
        id: domain::ExtensionId,
    ) -> (
        Shell,
        Entity<ui_state::ExtensionsStore>,
        tokio::runtime::Runtime,
    ) {
        let (shell, store, runtime) = open_installed(cx, services);
        shell.view.update(cx, |shell, cx| {
            shell.navigate(
                Route::Extensions {
                    tab: None,
                    extension: Some(id.clone()),
                },
                cx,
            );
        });
        settle_extensions(cx, &store, |store| store.settings(&id).is_some());
        drop(id);
        shell.act(cx, |_, _| {});
        (shell, store, runtime)
    }

    fn rendered_text(shell: &Shell, cx: &mut TestAppContext) -> String {
        let mut text = String::new();
        shell.act(cx, |window, _| {
            text = gpui_kit::base::test_support::texts(window)
                .iter()
                .map(gpui_kit::base::test_support::TextSnapshot::text)
                .collect::<Vec<_>>()
                .join("\n");
        });
        text
    }

    fn wait_for_setting_saves(cx: &mut TestAppContext, ready: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(
                std::time::Instant::now() < deadline,
                "settings writes did not settle"
            );
            cx.run_until_parked();
            std::thread::yield_now();
        }
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn a_second_settings_edit_preserves_the_in_flight_write(cx: &mut TestAppContext) {
        let id = domain::ExtensionId::new("nyaa");
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        let mut view = sheet_settings_view();
        view.fields.retain(|field| field.key == "limit");
        view.fields.push(ui_state::SettingFieldView::new(
            "include_batches",
            "Include batches",
            ui_state::SettingKindView::Toggle { default: None },
            ui_state::SettingValueView::Bool(false),
        ));
        services.set_settings(id.clone(), view);
        let first = services.hold_settings_write();
        let (shell, _store, _runtime) = open_sheet(cx, &services, id);
        shell.act(cx, |window, _| window.activate_window());

        shell.click(cx, "extension-number-limit");
        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
        });
        shell.input(cx, "5");
        shell.press(cx, "enter");
        wait_for_setting_saves(cx, || services.settings_writes_started() == 1);
        assert_eq!(services.saved_count(), 0);
        shell.click(cx, "check");
        cx.run_until_parked();
        assert_eq!(
            services.settings_writes_started(),
            1,
            "the second write waits for the first"
        );
        first.send(()).unwrap();
        wait_for_setting_saves(cx, || services.saved_count() == 2);
        assert_eq!(services.saved_setting_keys(), ["limit", "include_batches"]);
    }

    #[gpui_kit::test]
    fn text_settings_commit_once_on_enter_or_blur(cx: &mut TestAppContext) {
        let id = domain::ExtensionId::new("nyaa");
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        let mut view = sheet_settings_view();
        view.fields.retain(|field| field.key == "limit");
        view.fields.push(ui_state::SettingFieldView::new(
            "query_prefix",
            "Query prefix",
            ui_state::SettingKindView::Text { default: None },
            ui_state::SettingValueView::Unset,
        ));
        services.set_settings(id.clone(), view);
        let (shell, _store, _runtime) = open_sheet(cx, &services, id);
        shell.act(cx, |window, _| window.activate_window());

        shell.click(cx, "extension-text-query_prefix");
        shell.input(cx, "Batch release");
        assert_eq!(
            services.settings_writes_started(),
            0,
            "typing leaves the draft local"
        );
        shell.press(cx, "enter");
        wait_for_setting_saves(cx, || services.saved_count() == 1);
        assert_eq!(
            services.saved_text_setting("query_prefix").as_deref(),
            Some("Batch release")
        );

        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
        });
        shell.input(cx, "Video release");
        assert_eq!(services.settings_writes_started(), 1);
        shell.click(cx, "extension-number-limit");
        wait_for_setting_saves(cx, || services.saved_count() == 2);
        assert_eq!(
            services.saved_text_setting("query_prefix").as_deref(),
            Some("Video release")
        );
    }

    #[gpui_kit::test]
    fn a_secret_field_never_renders_its_value(cx: &mut TestAppContext) {
        const SECRET: &str = "distinctive-token-4826";
        let id = domain::ExtensionId::new("nyaa");
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        services.set_settings(id.clone(), sheet_settings_view());
        let (shell, _store, _runtime) = open_sheet(cx, &services, id);

        shell.act(cx, |window, _| window.activate_window());

        shell.click(cx, "extension-secret-token");
        shell.input(cx, SECRET);
        assert_eq!(
            services.saved_count(),
            0,
            "typing does not write to the keychain"
        );
        let text = rendered_text(&shell, cx);
        assert!(text.contains("Stored in the system keychain"));
        assert!(!text.contains(SECRET));

        shell.press(cx, "enter");
        wait_for_setting_saves(cx, || services.saved_count() == 1);
        shell.click(cx, "extension-number-limit");
        cx.run_until_parked();
        assert_eq!(
            services.saved_count(),
            1,
            "blur does not repeat the Enter save"
        );

        shell.click(cx, "extension-secret-token");
        shell.input(cx, SECRET);
        assert_eq!(services.saved_count(), 1);
        assert!(!rendered_text(&shell, cx).contains(SECRET));
        shell.click(cx, "extension-number-limit");
        wait_for_setting_saves(cx, || services.saved_count() == 2);
        assert!(!rendered_text(&shell, cx).contains(SECRET));
    }

    #[gpui_kit::test]
    fn a_valid_edit_saves_and_an_invalid_one_does_not(cx: &mut TestAppContext) {
        use gpui_kit::component::input::SelectAll;

        let id = domain::ExtensionId::new("nyaa");
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        services.set_settings(id.clone(), sheet_settings_view());
        let (shell, _store, _runtime) = open_sheet(cx, &services, id);

        shell.click(cx, "extension-number-limit");
        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(SelectAll), cx);
        });
        shell.input(cx, "5");
        shell.press(cx, "enter");
        wait_for_setting_saves(cx, || services.saved_count() == 1);
        assert!(!rendered_text(&shell, cx).contains("Enter a whole number from 0 to 10."));

        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(SelectAll), cx);
        });
        shell.input(cx, "999");
        shell.press(cx, "enter");
        cx.run_until_parked();
        assert_eq!(
            services.settings_writes_started(),
            1,
            "an invalid edit does not save"
        );
        assert!(rendered_text(&shell, cx).contains("Enter a whole number from 0 to 10."));

        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(SelectAll), cx);
        });
        shell.press(cx, "backspace");
        shell.press(cx, "enter");
        wait_for_setting_saves(cx, || services.saved_count() == 2);
        assert!(services.saved_setting_was_cleared("limit"));
        assert!(!rendered_text(&shell, cx).contains("Enter a whole number from 0 to 10."));
    }

    #[gpui_kit::test]
    fn missing_settings_end_loading_without_leaking_to_another_sheet(cx: &mut TestAppContext) {
        let configured = domain::ExtensionId::new("configured");
        let missing = domain::ExtensionId::new("missing");
        let services = ui_state::test_support::ExtensionServices::new(vec![
            extension_row("missing"),
            extension_row("configured"),
        ]);
        services.set_settings(configured.clone(), sheet_settings_view());
        let (shell, store, _runtime) = open_installed(cx, &services);

        shell.click(cx, "extension-row-missing");
        settle_extensions(cx, &store, |store| store.settings_error(&missing).is_some());
        let frame = rendered_text(&shell, cx);
        assert!(frame.contains("Settings are unavailable."));
        assert!(!frame.contains("Loading settings"));

        shell.act(cx, |window, cx| {
            window.within("extension-sheet").click("close", cx);
        });
        shell.act(cx, |_, _| {});
        assert!(!shell.shows(cx, "extension-sheet"));
        shell.click(cx, "extension-row-configured");
        settle_extensions(cx, &store, |store| store.settings(&configured).is_some());
        let frame = rendered_text(&shell, cx);
        assert!(frame.contains("API token"));
        assert!(!frame.contains("Settings are unavailable."));
    }

    #[gpui_kit::test]
    fn detail_traceback_can_expand_and_close_restores_history(cx: &mut TestAppContext) {
        let id = domain::ExtensionId::new("nyaa");
        let mut extension = extension_row("nyaa");
        extension.health = domain::ExtensionHealth::Failing(extension_failure());
        extension.traceback = Some("search in nyaa.luau".to_owned());
        let services = ui_state::test_support::ExtensionServices::new(vec![extension]);
        services.set_settings(
            id.clone(),
            ui_state::ExtensionSettingsView::new(vec![], vec![], false),
        );
        let (shell, _store, _runtime) = open_sheet(cx, &services, id);

        assert!(!rendered_text(&shell, cx).contains("search in nyaa.luau"));
        shell.click(cx, "extension-sheet-toggle-traceback");
        assert!(rendered_text(&shell, cx).contains("search in nyaa.luau"));
        shell.click(cx, "extension-sheet-toggle-traceback");
        assert!(!rendered_text(&shell, cx).contains("search in nyaa.luau"));

        shell.act(cx, |window, cx| {
            window.within("extension-sheet").click("close", cx);
        });
        shell.act(cx, |_, _| {});
        assert!(!shell.shows(cx, "extension-sheet"));
        shell.click(cx, "forward");
        shell.act(cx, |_, _| {});
        assert!(
            shell.shows(cx, "extension-sheet"),
            "closing the sheet kept Forward available"
        );
    }

    #[gpui_kit::test]
    fn add_host_shows_the_warning(cx: &mut TestAppContext) {
        let id = domain::ExtensionId::new("nyaa");
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        services.set_settings(id.clone(), sheet_settings_view());
        let (shell, _store, _runtime) = open_sheet(cx, &services, id);

        assert!(
            shell.shows(cx, "extension-sheet-network"),
            "the network section renders"
        );
        shell.click(cx, "extension-lan-add");
        assert!(
            shell.shows(cx, "extension-lan-warning"),
            "Add host… shows the #270 warning"
        );
    }

    #[gpui_kit::test]
    fn a_release_lane_notice_opens_the_detail_sheet_and_back_closes_it(cx: &mut TestAppContext) {
        use ui_state::test_support::{ExtensionServices, release_list_context};

        let services = ExtensionServices::new(vec![extension_row("nyaa")])
            .with_release_lane_failure(domain::ExtensionId::new("nyaa"));
        let (shell, _store, _runtime) = open_installed(cx, &services);
        let release_list = shell.view.update(cx, |shell, cx| {
            let playback = shell.playback_store.clone();
            shell.release_list = cx
                .new(|_| ui_state::ReleaseListStore::new(std::sync::Arc::new(services), playback));
            shell.release_list.clone()
        });
        shell.act(cx, |window, cx| {
            shell.view.update(cx, |shell, cx| {
                shell.open_release_list_for_context(release_list_context(), window, cx);
            });
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while release_list.read_with(cx, |store, _| store.searching()) {
            assert!(
                std::time::Instant::now() < deadline,
                "release search did not finish"
            );
            cx.run_until_parked();
            std::thread::yield_now();
        }
        assert!(rendered_text(&shell, cx).contains("provider did not reply"));
        assert!(shell.shows(cx, "release-list"));
        shell.click(cx, "release-lane-nyaa");
        assert!(shell.shows(cx, "extension-sheet"));
        assert!(!shell.shows(cx, "release-list"));
        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(ui_state::actions::GoBack), cx);
        });
        assert!(!shell.shows(cx, "extension-sheet"));
        assert!(!shell.shows(cx, "release-list"));
    }

    #[gpui_kit::test]
    fn a_failed_refresh_is_surfaced_on_the_extensions_screen(cx: &mut TestAppContext) {
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, store, _runtime) = open_installed(cx, &services);
        services.set_installed_fails(true);
        shell.view.update(cx, |shell, cx| {
            shell
                .extensions
                .update(cx, ui_state::ExtensionsStore::refresh);
        });
        settle_extensions(cx, &store, |store| store.error().is_some());
        shell.act(cx, |_, _| {});
        assert!(
            shell.shows(cx, "extensions-error"),
            "a failed refresh is surfaced"
        );
    }

    #[gpui_kit::test]
    fn clicking_a_row_opens_the_sheet(cx: &mut TestAppContext) {
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, _store, _runtime) = open_installed(cx, &services);
        shell.click(cx, "extension-row-nyaa");
        assert!(
            shell.shows(cx, "extension-sheet"),
            "row click opens the detail sheet"
        );
    }

    #[gpui_kit::test]
    fn a_failed_refresh_clears_after_a_successful_refresh(cx: &mut TestAppContext) {
        let services = ui_state::test_support::ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, store, _runtime) = open_installed(cx, &services);
        services.set_installed_fails(true);
        shell.view.update(cx, |shell, cx| {
            shell
                .extensions
                .update(cx, ui_state::ExtensionsStore::refresh);
        });
        settle_extensions(cx, &store, |store| store.error().is_some());
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "extensions-error"));
        services.set_installed_fails(false);
        shell.view.update(cx, |shell, cx| {
            shell
                .extensions
                .update(cx, ui_state::ExtensionsStore::refresh);
        });
        settle_extensions(cx, &store, |store| store.error().is_none());
        shell.act(cx, |_, _| {});
        assert!(
            !shell.shows(cx, "extensions-error"),
            "banner clears after success"
        );
    }
    // ---- #318 extension Playground ----

    fn wait_for_rendered_text(shell: &Shell, cx: &mut TestAppContext, text: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            let frame = rendered_text(shell, cx);
            if frame.contains(text) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing {text:?} in rendered frame {frame:?}"
            );
            std::thread::yield_now();
        }
    }

    fn open_playground(
        cx: &mut TestAppContext,
        services: &ui_state::test_support::ExtensionServices,
    ) -> (Shell, tokio::runtime::Runtime) {
        let (shell, _, runtime) = open_installed(cx, services);
        shell.act(cx, |window, _| window.activate_window());
        shell.click(cx, "extensions-tab-playground");
        assert!(shell.shows(cx, "extension-playground"));
        (shell, runtime)
    }

    fn type_playground_package(shell: &Shell, cx: &mut TestAppContext, json: &str) {
        shell.click(cx, "playground-editor");
        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(json.to_owned()));
            window.dispatch_action(Box::new(gpui_kit::component::input::Paste), cx);
        });
    }

    fn copy_editor_text(shell: &Shell, cx: &mut TestAppContext, id: &'static str) -> String {
        use gpui_kit::component::input::{Copy, SelectAll};

        shell.click(cx, id);
        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(SelectAll), cx);
            window.dispatch_action(Box::new(Copy), cx);
        });
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap()
    }

    fn type_in_field(
        shell: &Shell,
        cx: &mut TestAppContext,
        id: &'static str,
        value: &'static str,
    ) {
        shell.click(cx, id);
        shell.act(cx, |window, cx| {
            window.dispatch_action(Box::new(gpui_kit::component::input::SelectAll), cx);
        });
        shell.input(cx, value);
    }

    fn scroll_to_playground_output(shell: &Shell, cx: &mut TestAppContext) {
        shell.act(cx, |window, cx| {
            window.scroll(
                "route-view",
                gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-480.))),
                cx,
            );
        });
    }

    #[gpui_kit::test]
    fn playground_retains_the_edited_draft_and_runs_it_after_navigation(cx: &mut TestAppContext) {
        use ui_state::test_support::ExtensionServices;
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, _runtime) = open_playground(cx, &services);
        let json = ui_state::SCRATCH_TEMPLATE.replace("\"Scratch\"", "\"Edited provider\"");
        type_playground_package(&shell, cx, &json);
        wait_for_rendered_text(&shell, cx, "Edited provider");
        type_in_field(&shell, cx, "playground-keyword", "Frieren");
        shell.click(cx, "extensions-tab-installed");
        shell.click(cx, "extensions-tab-playground");
        shell.click(cx, "rail-schedule");
        shell.click(cx, "rail-extensions");
        shell.click(cx, "extensions-tab-playground");
        assert!(rendered_text(&shell, cx).contains("Edited provider"));
        shell.click(cx, "playground-run");
        wait_for_rendered_text(&shell, cx, "Frieren from Edited provider");
    }

    #[gpui_kit::test]
    fn playground_streams_every_log_level_and_can_cancel_then_run_again(cx: &mut TestAppContext) {
        use ui_state::test_support::ExtensionServices;
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        let gate = services.hold_playground_run();
        let (shell, _runtime) = open_playground(cx, &services);
        type_in_field(&shell, cx, "playground-keyword", "first");
        shell.click(cx, "playground-run");
        assert!(shell.shows(cx, "playground-cancel"));
        for line in [
            "debug: live debug",
            "info: live info",
            "warn: live warning",
            "error: live error",
        ] {
            wait_for_rendered_text(&shell, cx, line);
        }
        assert!(shell.shows(cx, "playground-cancel"));
        shell.click(cx, "playground-cancel");
        assert!(shell.shows(cx, "playground-run"));
        wait_for_rendered_text(&shell, cx, "Run cancelled");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !gate.is_disconnected() {
            assert!(
                std::time::Instant::now() < deadline,
                "the first worker was not cancelled"
            );
            cx.run_until_parked();
            std::thread::yield_now();
        }
        wait_for_rendered_text(&shell, cx, "Cancelled · Wall 31 ms");
        type_in_field(&shell, cx, "playground-keyword", "second");
        shell.click(cx, "playground-run");
        wait_for_rendered_text(&shell, cx, "second from Scratch");
        assert_eq!(services.playground_run_count(), 2);
    }

    #[gpui_kit::test]
    fn playground_reports_results_raw_json_and_runtime_failures(cx: &mut TestAppContext) {
        use ui_state::test_support::ExtensionServices;
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, _runtime) = open_playground(cx, &services);
        type_in_field(&shell, cx, "playground-keyword", "Frieren");
        shell.click(cx, "playground-run");
        wait_for_rendered_text(&shell, cx, "Frieren from Scratch");
        let frame = rendered_text(&shell, cx);
        for text in [
            "Wall 10050 ms",
            "CPU 22 / 1000 ms",
            "10 KiB / 32 MiB",
            "1 / 8 requests",
            "would time out in Search",
            "missing infohash",
            "tracker.example/releases",
            "512 bytes",
        ] {
            assert!(frame.contains(text), "missing {text}");
        }
        scroll_to_playground_output(&shell, cx);
        shell.click(cx, "playground-raw");
        let frame = rendered_text(&shell, cx);
        assert!(frame.contains("\"name\": \"Decoded provider row\""));
        assert!(!frame.contains("Frieren from Scratch"));
        shell.click(cx, "playground-raw");
        assert!(rendered_text(&shell, cx).contains("Frieren from Scratch"));

        shell.act(cx, |window, cx| {
            window.scroll(
                "route-view",
                gpui_kit::ScrollDelta::Pixels(point(px(0.), px(1400.))),
                cx,
            );
        });
        type_in_field(&shell, cx, "playground-keyword", "crash");
        shell.click(cx, "playground-run");
        wait_for_rendered_text(&shell, cx, "Runtime error · provider failed");
        scroll_to_playground_output(&shell, cx);
        shell.click(cx, "playground-traceback");
        assert!(rendered_text(&shell, cx).contains("search at scratch.luau:4"));
    }

    fn playground_package_with_secret() -> String {
        ui_state::SCRATCH_TEMPLATE.replace(
            "\"settings\": []",
            r#""settings": [{"key":"token","label":"Test token","type":"secret"}]"#,
        )
    }

    #[gpui_kit::test]
    fn playground_fills_a_structured_run_and_uses_session_settings(cx: &mut TestAppContext) {
        use ui_state::test_support::ExtensionServices;
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, _runtime) = open_playground(cx, &services);
        type_playground_package(&shell, cx, &playground_package_with_secret());
        wait_for_rendered_text(&shell, cx, "Test token");
        type_in_field(&shell, cx, "playground-episode", "2");
        shell.click(cx, "playground-fill-media");
        type_in_field(&shell, cx, "playground-media-query", "Frieren");
        shell.click(cx, "playground-search-media");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !shell.shows(cx, "playground-media-0") {
            assert!(
                std::time::Instant::now() < deadline,
                "the media picker returned no rendered match"
            );
            cx.run_until_parked();
            shell.act(cx, |_, _| {});
            std::thread::yield_now();
        }
        shell.click(cx, "playground-media-0");
        wait_for_rendered_text(&shell, cx, "Filled from media");
        type_in_field(&shell, cx, "playground-season", "1");
        type_in_field(&shell, cx, "playground-absolute", "7");
        type_in_field(&shell, cx, "playground-lan", "indexer.local:8080");
        type_in_field(&shell, cx, "playground-setting-token", "secret-run-token");
        assert!(!rendered_text(&shell, cx).contains("secret-run-token"));
        shell.click(cx, "playground-run");
        wait_for_rendered_text(&shell, cx, "Frieren from Scratch");
        assert!(services.playground_received_structured_request());
    }

    #[gpui_kit::test]
    fn playground_exports_and_copies_validated_json_and_loads_drafts_without_secrets(
        cx: &mut TestAppContext,
    ) {
        use ui_state::test_support::ExtensionServices;
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, _runtime) = open_playground(cx, &services);
        type_playground_package(&shell, cx, &playground_package_with_secret());
        wait_for_rendered_text(&shell, cx, "Test token");
        type_in_field(&shell, cx, "playground-setting-token", "secret-run-token");
        type_in_field(&shell, cx, "playground-keyword", "export-check");
        shell.click(cx, "playground-run");
        wait_for_rendered_text(&shell, cx, "export-check from Scratch");
        assert!(services.playground_received_test_secret());
        shell.click(cx, "playground-copy");
        wait_for_rendered_text(&shell, cx, "Copied JSON");
        let clipboard = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        assert!(clipboard.contains("Test token"));
        assert!(!clipboard.contains("secret-run-token"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scratch.json");
        shell.click(cx, "playground-export");
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|directory| {
            assert_eq!(
                directory,
                std::env::home_dir().unwrap_or_else(std::env::temp_dir)
            );
            Some(path.clone())
        });
        wait_for_rendered_text(&shell, cx, "Exported JSON");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), clipboard);

        let loaded = clipboard.replace("\"Scratch\"", "\"Imported package\"");
        std::fs::write(&path, loaded).unwrap();
        shell.click(cx, "playground-load");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        wait_for_rendered_text(&shell, cx, "Loaded JSON");
        wait_for_rendered_text(&shell, cx, "Imported package");
        assert_eq!(services.calls(), []);

        std::fs::write(&path, "broken JSON").unwrap();
        shell.click(cx, "playground-load");
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        wait_for_rendered_text(&shell, cx, "Enter valid package JSON");
        assert_eq!(
            copy_editor_text(&shell, cx, "playground-editor"),
            "broken JSON"
        );
        let before = cx.read_from_clipboard().and_then(|item| item.text());
        shell.click(cx, "playground-copy");
        wait_for_rendered_text(&shell, cx, "expected value");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            before
        );
    }

    #[gpui_kit::test]
    fn playground_choosing_the_keychain_clears_the_masked_input(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::ExtensionServices;

        let id = ExtensionId::new("nyaa");
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        services.set_playground_package(id.clone(), playground_package_with_secret());
        let mut token = ui_state::SettingFieldView::new(
            "token",
            "Test token",
            ui_state::SettingKindView::Secret,
            ui_state::SettingValueView::Unset,
        );
        token.secret_set = true;
        services.set_settings(
            id,
            ui_state::ExtensionSettingsView::new(vec![token], vec![], false),
        );
        let (shell, _, _runtime) = open_installed(cx, &services);
        shell.act(cx, |window, _| window.activate_window());
        shell.click(cx, "extension-more-nyaa");
        shell.pick(cx, 1);
        wait_for_rendered_text(&shell, cx, "Test token");

        type_in_field(&shell, cx, "playground-setting-token", "obsolete-token");
        shell.click(cx, "playground-keychain-token");
        shell.click(cx, "playground-setting-token");
        shell.input(cx, "secret-run-token");
        type_in_field(&shell, cx, "playground-keyword", "keychain-check");
        shell.click(cx, "playground-run");
        wait_for_rendered_text(&shell, cx, "keychain-check from Scratch");
        assert!(services.playground_received_test_secret());
    }

    #[gpui_kit::test]
    fn playground_opens_the_selected_installed_package_from_each_entry_point(
        cx: &mut TestAppContext,
    ) {
        use domain::{ExtensionHealth, ExtensionId};
        use ui_state::test_support::ExtensionServices;

        let mut broken = extension_row("broken");
        broken.health = ExtensionHealth::Failing(extension_failure());
        let services = ExtensionServices::new(vec![extension_row("nyaa"), broken]);
        for (id, marker) in [
            ("nyaa", "nyaa_copy_marker"),
            ("broken", "broken_copy_marker"),
        ] {
            services.set_playground_package(
                ExtensionId::new(id),
                ui_state::SCRATCH_TEMPLATE
                    .replace("\"scratch\"", &format!("\"{id}\""))
                    .replace("return {}", &format!("local {marker} = true; return {{}}")),
            );
        }
        let (shell, _, _runtime) = open_installed(cx, &services);
        shell.click(cx, "extension-more-nyaa");
        shell.pick(cx, 1);
        wait_for_rendered_text(&shell, cx, "nyaa · Scratch");
        assert!(copy_editor_text(&shell, cx, "playground-editor").contains("nyaa_copy_marker"));
        shell.click(cx, "extensions-tab-installed");
        shell.click(cx, "extension-details-broken");
        shell.click(cx, "extension-error-playground-broken");
        wait_for_rendered_text(&shell, cx, "broken · Scratch");
        assert!(copy_editor_text(&shell, cx, "playground-editor").contains("broken_copy_marker"));
        shell.click(cx, "extensions-tab-installed");
        shell.click(cx, "extension-row-nyaa");
        shell.click(cx, "extension-sheet-playground-nyaa");
        wait_for_rendered_text(&shell, cx, "nyaa · Scratch");
        assert!(copy_editor_text(&shell, cx, "playground-editor").contains("nyaa_copy_marker"));
        assert!(!shell.shows(cx, "extension-sheet"));
    }

    #[gpui_kit::test]
    fn playground_opens_the_bundled_host_api_reference(cx: &mut TestAppContext) {
        use ui_state::test_support::ExtensionServices;
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        let (shell, _runtime) = open_playground(cx, &services);
        shell.click(cx, "playground-reference");
        shell.act(cx, |window, cx| assert!(window.has_active_sheet(cx)));
        assert!(rendered_text(&shell, cx).contains("autumn.d.luau"));
        assert!(
            copy_editor_text(&shell, cx, "playground-reference-text").contains("Autumn host API")
        );
    }

    fn open_extensions_tab(
        cx: &mut TestAppContext,
        services: &ui_state::test_support::ExtensionServices,
        tab: Option<ui_state::ExtensionsTab>,
        ready: impl Fn(&ui_state::ExtensionsStore) -> bool,
    ) -> (
        Shell,
        Entity<ui_state::ExtensionsStore>,
        tokio::runtime::Runtime,
    ) {
        let shell = Shell::open(cx);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| ui_state::bridge::init(cx, runtime.handle().clone()));
        let store =
            cx.new(|_| ui_state::ExtensionsStore::new(std::sync::Arc::new(services.clone())));
        shell.view.update(cx, |shell, cx| {
            shell.attach_extensions(store.clone(), cx);
            shell.navigate(
                Route::Extensions {
                    tab,
                    extension: None,
                },
                cx,
            );
        });
        settle_extensions(cx, &store, ready);
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "extensions-screen"));
        (shell, store, runtime)
    }

    #[gpui_kit::test]
    fn extensions_header_uses_singular_for_one_repository(cx: &mut TestAppContext) {
        use ui_state::{RepositoryInfo, test_support::ExtensionServices};

        let services = ExtensionServices::new(vec![extension_row("nyaa")]).with_repositories(vec![
            RepositoryInfo::new(
                "https://repo.test/index.json",
                Some("Community Repo".to_owned()),
            ),
        ]);
        let (shell, _, _runtime) =
            open_extensions_tab(cx, &services, None, |store| store.repositories().len() == 1);
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(
                texts.iter().any(|t| t == "1 repository"),
                "expected singular '1 repository', got {texts:?}"
            );
            assert!(
                !texts.iter().any(|t| t == "1 repositories"),
                "must not say '1 repositories'"
            );
        });
    }

    #[gpui_kit::test]
    fn the_extensions_header_and_a_card_state_are_rendered(cx: &mut TestAppContext) {
        use domain::ExtensionHealth;
        use ui_state::test_support::ExtensionServices;

        let mut failing = extension_row("M-failing");
        failing.health = ExtensionHealth::Failing(extension_failure());
        let services = ExtensionServices::new(vec![failing]);
        let (shell, _, _runtime) = open_installed(cx, &services);

        shell.act(cx, |window, _| {
            assert!(window.try_find("extensions-screen").is_some());
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|text| text.text().to_string())
                .collect();
            assert!(
                texts.iter().any(|text| text == "Extensions"),
                "the header names the screen: {texts:?}"
            );
            for tab in [
                "extensions-tab-installed",
                "extensions-tab-marketplace",
                "extensions-tab-repositories",
                "extensions-tab-playground",
            ] {
                assert!(window.try_find(tab).is_some(), "the toolbar shows {tab}");
            }
            let row = gpui_kit::SharedString::from("extension-row-M-failing");
            assert!(window.find(row.clone()).visible(), "the card is rendered");
            let within = window.within(row);
            assert!(
                within.try_find("extension-pill-failing").is_some(),
                "the card shows its failing state"
            );
            assert!(
                texts.iter().any(|text| text.starts_with("Failing · ")),
                "the failing state is readable: {texts:?}"
            );
        });
    }

    #[gpui_kit::test]
    #[expect(
        clippy::too_many_lines,
        reason = "exercises all Marketplace entry states and filter chips in one rendered screen"
    )]
    fn marketplace_renders_button_per_entry_state_and_hides_invalid(cx: &mut TestAppContext) {
        use ui_state::{
            MarketplaceItem, MarketplaceItemState, RepositoryInfo, test_support::ExtensionServices,
        };

        let repo_a = "https://repo-a.test/index.json";
        let repo_b = "https://repo-b.test/index.json";
        let services = ExtensionServices::new(Vec::new())
            .with_repositories(vec![
                RepositoryInfo::new(repo_a, Some("Community Repo".to_owned())).with_entries(5),
                RepositoryInfo::new(repo_b, Some("Mirror Repo".to_owned())).with_entries(1),
            ])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo_a,
                    Some("neko".to_owned()),
                    Some("Nekoindex".to_owned()),
                    MarketplaceItemState::Installable,
                )
                .with_repository_name(Some("Community Repo".to_owned()))
                .with_version(Some("0.3.0".to_owned()))
                .with_author(Some("mio".to_owned()))
                .with_runtime(Some("declarative".to_owned())),
                MarketplaceItem::new(
                    repo_a,
                    Some("tokyo".to_owned()),
                    Some("Tokyo Index".to_owned()),
                    MarketplaceItemState::UpdateAvailable {
                        installed: "0.9.1".to_owned(),
                    },
                )
                .with_repository_name(Some("Community Repo".to_owned()))
                .with_version(Some("0.9.2".to_owned())),
                MarketplaceItem::new(
                    repo_b,
                    Some("relay".to_owned()),
                    Some("AnimeRelay".to_owned()),
                    MarketplaceItemState::OtherOrigin {
                        origin: repo_a.to_owned(),
                    },
                )
                .with_repository_name(Some("Mirror Repo".to_owned()))
                .with_version(Some("1.3.1".to_owned())),
                MarketplaceItem::new(
                    repo_a,
                    Some("nyaa".to_owned()),
                    Some("Nyaa".to_owned()),
                    MarketplaceItemState::Installed {
                        version: "1.0.0".to_owned(),
                    },
                )
                .with_repository_name(Some("Community Repo".to_owned()))
                .with_version(Some("1.0.0".to_owned())),
                MarketplaceItem::new(
                    repo_a,
                    Some("manga-thing".to_owned()),
                    Some("MangaThing".to_owned()),
                    MarketplaceItemState::Incompatible {
                        reason: "type “manga-provider” isn’t supported".to_owned(),
                    },
                )
                .with_repository_name(Some("Community Repo".to_owned())),
                MarketplaceItem::new(
                    repo_a,
                    Some("broken-entry".to_owned()),
                    Some("BrokenInvalid".to_owned()),
                    MarketplaceItemState::Invalid {
                        reason: "id: invalid".to_owned(),
                    },
                ),
            ]);
        services.set_offers(vec![(
            domain::ExtensionId::new("tokyo"),
            "0.9.2".to_owned(),
        )]);

        let (shell, _, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Marketplace),
            |store| !store.marketplace().is_empty() && !store.marketplace_loading(),
        );

        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(window.try_find("marketplace-install-0").is_some());
            assert!(window.try_find("marketplace-review-update-1").is_some());
            assert!(window.try_find("marketplace-pill-installed-1").is_some());
            assert!(window.try_find("marketplace-replace-2").is_some());
            assert!(window.try_find("marketplace-pill-other-origin-2").is_some());
            assert!(
                texts.iter().any(|t| t == "Installed from Community Repo"),
                "OtherOrigin pill names installed repository: {texts:?}"
            );
            assert!(window.try_find("marketplace-pill-installed-3").is_some());
            assert!(window.try_find("marketplace-install-3").is_none());
            assert!(window.try_find("marketplace-pill-incompatible-4").is_some());
            assert!(window.try_find("marketplace-install-4").is_some());
            assert!(
                texts
                    .iter()
                    .any(|t| t.contains("type “manga-provider” isn’t supported")),
                "incompatible reason shown: {texts:?}"
            );
            assert!(
                !texts.iter().any(|t| t == "BrokenInvalid"),
                "invalid entries must stay hidden"
            );
        });

        // Repository filter chips narrow the list; All repositories restores it.
        shell.click(cx, "marketplace-filter-repo-1");
        assert!(!shell.shows(cx, "marketplace-row-0"));
        assert!(shell.shows(cx, "marketplace-row-2"));
        shell.click(cx, "marketplace-filter-all");
        assert!(shell.shows(cx, "marketplace-row-0"));
    }

    #[gpui_kit::test]
    fn marketplace_search_filters_rendered_listings(cx: &mut TestAppContext) {
        use ui_state::{
            MarketplaceItem, MarketplaceItemState, RepositoryInfo, test_support::ExtensionServices,
        };

        let url = "https://repo.test/index.json";
        let services = ExtensionServices::new(Vec::new())
            .with_repositories(vec![RepositoryInfo::new(url, None)])
            .with_marketplace(
                ["Neko", "Tokyo"]
                    .into_iter()
                    .map(|name| {
                        MarketplaceItem::new(
                            url,
                            Some(name.to_lowercase()),
                            Some(name.to_owned()),
                            MarketplaceItemState::Installable,
                        )
                    })
                    .collect(),
            );
        let (shell, _, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Marketplace),
            |store| store.has_repositories() && store.marketplace().len() == 2,
        );
        assert!(shell.shows(cx, "marketplace-row-0"));
        assert!(shell.shows(cx, "marketplace-row-1"));

        shell.click(cx, "marketplace-search");
        shell.input(cx, "tOkYo");
        shell.act(cx, |_, _| {});
        assert!(!shell.shows(cx, "marketplace-row-0"));
        assert!(shell.shows(cx, "marketplace-row-1"));
    }

    #[gpui_kit::test]
    fn marketplace_global_refresh_fetches_shown_repositories(cx: &mut TestAppContext) {
        use ui_state::{
            MarketplaceItem, MarketplaceItemState, RepositoryInfo,
            test_support::{ExtensionServices, RepositoryCommand},
        };

        let shown = "https://shown.test/index.json";
        let services = ExtensionServices::new(Vec::new()).with_repositories(vec![
            RepositoryInfo::new(shown, None),
            RepositoryInfo::new("https://hidden.test/index.json", None).hidden(),
        ]);
        let (shell, store, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Marketplace),
            |store| store.repositories().len() == 2 && !store.marketplace_loading(),
        );
        services.set_marketplace(vec![MarketplaceItem::new(
            shown,
            Some("new-entry".to_owned()),
            Some("New entry".to_owned()),
            MarketplaceItemState::Installable,
        )]);

        shell.click(cx, "marketplace-refresh");
        settle_extensions(cx, &store, |store| store.marketplace().len() == 1);
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "marketplace-install-0"));
        assert_eq!(
            services.repo_calls(),
            [RepositoryCommand::Refresh(shown.to_owned())]
        );
    }

    #[gpui_kit::test]
    fn marketplace_global_refresh_displays_all_failures_and_keeps_refreshing(
        cx: &mut TestAppContext,
    ) {
        use ui_state::{
            MarketplaceItem, MarketplaceItemState, RepositoryInfo,
            test_support::{ExtensionServices, RepositoryCommand},
        };

        let first = "https://broken.test/index.json";
        let second = "https://down.test/index.json";
        let working = "https://working.test/index.json";
        let services = ExtensionServices::new(Vec::new()).with_repositories(
            [first, second, working]
                .map(|url| RepositoryInfo::new(url, None))
                .into(),
        );
        services.fail_repository_refresh(first, "connection refused");
        services.fail_repository_refresh(second, "gateway unavailable");
        let (shell, store, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Marketplace),
            |store| store.repositories().len() == 3 && !store.marketplace_loading(),
        );
        services.set_marketplace(vec![MarketplaceItem::new(
            working,
            Some("new-entry".to_owned()),
            Some("New entry".to_owned()),
            MarketplaceItemState::Installable,
        )]);

        shell.click(cx, "marketplace-refresh");
        settle_extensions(cx, &store, |store| {
            !store.marketplace_loading() && store.marketplace().len() == 1
        });
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "marketplace-load-error"));
        assert!(shell.shows(cx, "marketplace-install-0"));
        shell.act(cx, |window, _| {
            let texts = gpui_kit::base::test_support::texts(window);
            for reason in ["connection refused", "gateway unavailable"] {
                assert!(texts.iter().any(|text| text.text().contains(reason)));
            }
        });
        assert_eq!(
            services.repo_calls(),
            [first, second, working].map(|url| RepositoryCommand::Refresh(url.to_owned())),
        );
    }

    #[gpui_kit::test]
    fn marketplace_stale_banner_shows_reason_and_links_to_repositories(cx: &mut TestAppContext) {
        use ui_state::{
            MarketplaceItem, MarketplaceItemState, RepositoryInfo, test_support::ExtensionServices,
        };

        let repo_url = "https://mirror.test/index.json";
        let services = ExtensionServices::new(Vec::new())
            .with_repositories(vec![
                RepositoryInfo::new(repo_url, Some("Mirror Repo".to_owned()))
                    .with_refreshed_at(Some(std::time::SystemTime::UNIX_EPOCH))
                    .with_error(Some("timed out".to_owned()))
                    .with_entries(1),
            ])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo_url,
                    Some("cached-ext".to_owned()),
                    Some("Cached Ext".to_owned()),
                    MarketplaceItemState::Installable,
                )
                .with_stale(Some("timed out".to_owned())),
            ]);

        let (shell, _, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Marketplace),
            |store| !store.marketplace().is_empty() && !store.marketplace_loading(),
        );

        assert!(shell.shows(cx, "marketplace-stale-banner-0"));
        assert!(shell.shows(cx, "marketplace-row-0"), "cached listings stay");
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(
                texts.iter().any(|t| {
                    t.contains(
                        "Mirror Repo could not be refreshed (timed out). Showing listings from",
                    )
                }),
                "unexpected banner texts: {texts:?}"
            );
        });

        shell.click(cx, "marketplace-stale-repos-0");
        assert_eq!(
            shell.route(cx),
            Route::Extensions {
                tab: Some(ui_state::ExtensionsTab::Repositories),
                extension: None,
            }
        );
    }

    #[gpui_kit::test]
    #[expect(
        clippy::too_many_lines,
        reason = "exercises summary contents, sha256 error and required-settings redirect"
    )]
    fn install_summary_shows_details_sha256_errors_and_redirects_for_required_settings(
        cx: &mut TestAppContext,
    ) {
        use domain::ExtensionId;
        use ui_state::{
            InstallOrigin, InstallPreview, InstallSettingField, MarketplaceItem,
            MarketplaceItemState, RepositoryInfo,
            test_support::{ExtensionCommand, ExtensionServices},
        };

        let repo_url = "https://repo.test/index.json";
        let neko_id = ExtensionId::new("nekoindex");
        let broken_id = ExtensionId::new("bad-hash");
        let services = ExtensionServices::new(Vec::new());
        services.set_settings(neko_id.clone(), sheet_settings_view());
        let services = services
            .with_repositories(vec![
                RepositoryInfo::new(repo_url, Some("Community Repo".to_owned())).with_entries(2),
            ])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo_url,
                    Some(neko_id.as_str().to_owned()),
                    Some("Nekoindex".to_owned()),
                    MarketplaceItemState::Installable,
                )
                .with_repository_name(Some("Community Repo".to_owned()))
                .with_version(Some("0.3.0".to_owned()))
                .with_author(Some("mio".to_owned()))
                .with_runtime(Some("declarative".to_owned())),
                MarketplaceItem::new(
                    repo_url,
                    Some(broken_id.as_str().to_owned()),
                    Some("Bad Hash".to_owned()),
                    MarketplaceItemState::Installable,
                )
                .with_repository_name(Some("Community Repo".to_owned())),
            ]);
        services.set_prepare_result(
            &InstallOrigin::repository_entry(repo_url, neko_id.as_str()),
            Ok(InstallPreview::new(
                neko_id.clone(),
                "Nekoindex",
                "0.3.0",
                "mio",
                repo_url,
                Some("Community Repo".to_owned()),
                "torrent-provider",
                "declarative",
                vec![
                    "nekoindex.example".to_owned(),
                    "api.nekoindex.example".to_owned(),
                ],
                vec![
                    InstallSettingField::new("user", "Username"),
                    InstallSettingField::new("passkey", "Passkey")
                        .required()
                        .secret(),
                ],
            )
            .with_needs_configuration()),
        );
        services.set_prepare_result(
            &InstallOrigin::repository_entry(repo_url, broken_id.as_str()),
            Err("payload: sha256 is deadbeef, but the manifest says cafebabe".to_owned()),
        );

        let (shell, store, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Marketplace),
            |store| !store.marketplace().is_empty() && !store.marketplace_loading(),
        );

        // 1. Validation / sha256 failure shows inside the dialog.
        shell.click(cx, "marketplace-install-1");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "install-dialog-error") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "install-dialog-error"));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(texts.iter().any(|t| t.contains("sha256 is deadbeef")));
        });
        shell.click(cx, "install-cancel");
        shell.act(cx, |window, cx| assert!(!window.has_active_dialog(cx)));

        // 2. Successful summary shows metadata, hosts, settings + secret·keychain, notice.
        shell.click(cx, "marketplace-install-0");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "install-summary-dialog") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "install-summary-dialog"));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            for expected in [
                "Install Nekoindex 0.3.0?",
                "nekoindex · by mio · Declarative · torrent-provider",
                "From Community Repo (https://repo.test/index.json)",
                "nekoindex.example · api.nekoindex.example",
                "Username",
                "Passkey",
                "secret · keychain",
                "Autumn doesn’t review third-party extensions",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(expected)),
                    "missing {expected} in {texts:?}"
                );
            }
        });

        // 3. Confirm install -> installs and opens detail sheet route when required settings missing.
        shell.click(cx, "install-confirm");
        settle_extensions(cx, &store, |store| store.extension(&neko_id).is_some());
        for _ in 0..50 {
            cx.run_until_parked();
            if matches!(
                shell.route(cx),
                Route::Extensions {
                    extension: Some(_),
                    ..
                }
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.act(cx, |window, cx| assert!(!window.has_active_dialog(cx)));
        assert_eq!(
            services.calls(),
            [(ExtensionCommand::Install, neko_id.clone())]
        );
        assert_eq!(
            shell.route(cx),
            Route::Extensions {
                tab: None,
                extension: Some(neko_id),
            }
        );
        for _ in 0..100 {
            cx.run_until_parked();
            if shell.shows(cx, "extension-sheet-settings") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            shell.shows(cx, "extension-sheet-settings"),
            "the detail sheet opens on Settings when required settings are missing"
        );
        shell.act(cx, |_, _| {});
    }

    #[gpui_kit::test]
    fn add_repository_rejects_duplicate_normalized_url_and_empty_marketplace_links_add(
        cx: &mut TestAppContext,
    ) {
        use ui_state::{RepositoryInfo, test_support::ExtensionServices};

        let existing = "https://example.org/index.json";
        // Start with no repositories -> Empty Marketplace shows "No repositories yet" + Add repository…
        let services = ExtensionServices::new(Vec::new());
        let (shell, store, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Marketplace),
            |_| true,
        );
        assert!(shell.shows(cx, "marketplace-empty-no-repos"));

        shell.click(cx, "marketplace-empty-add-repository");
        assert!(shell.shows(cx, "add-repository-dialog"));

        // Simulate an equivalent repository being added while the dialog is open.
        services.set_repositories(vec![
            RepositoryInfo::new(existing, Some("Example Repo".to_owned())).with_entries(3),
        ]);
        cx.update(|cx| store.update(cx, ui_state::ExtensionsStore::refresh));
        settle_extensions(cx, &store, |store| store.repositories().len() == 1);

        // Type an equivalent URL differing in host case and trailing slash.
        shell.input(cx, "https://Example.ORG/index.json/");
        shell.click(cx, "add-repo-confirm");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "add-repo-error") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "add-repo-error"));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(
                texts
                    .iter()
                    .any(|t| t == "https://example.org/index.json is already added"),
                "expected normalized duplicate error, got {texts:?}"
            );
        });
    }

    #[gpui_kit::test]
    fn extensions_palette_mode_lists_actions_and_opens_extension_sheet(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::ExtensionServices;

        let mut relay = extension_row("anime-relay");
        relay.name = "AnimeRelay".to_owned();
        let mut nyaa = extension_row("nyaa");
        nyaa.name = "Nyaa".to_owned();
        let services = ExtensionServices::new(vec![relay, nyaa]);
        let (shell, _, _runtime) =
            open_extensions_tab(cx, &services, None, |store| store.installed().len() == 2);

        shell.click(cx, "search-pill");
        assert!(shell.palette_open(cx), "search-pill opens palette");
        shell.input(cx, "/extensions ");
        assert_eq!(shell.mode(cx), Mode::Extensions);
        shell.act(cx, |window, _| {
            let labels: Vec<String> = gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|snap| snap.label().map(ToString::to_string))
                .collect();
            for item in [
                "Check for extension updates",
                "Add extension repository…",
                "Install extension from URL…",
                "Extension playground",
                "AnimeRelay",
                "Nyaa",
            ] {
                assert!(
                    labels.iter().any(|l| l == item),
                    "missing palette item {item} in {labels:?}"
                );
            }
        });

        shell.input(cx, "anim");
        shell.press(cx, "enter");
        cx.run_until_parked();
        assert_eq!(
            shell.route(cx),
            Route::Extensions {
                tab: None,
                extension: Some(ExtensionId::new("anime-relay")),
            }
        );
        assert!(!shell.palette_open(cx));
    }

    #[gpui_kit::test]
    fn install_from_url_dialog_fetches_and_installs(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            InstallOrigin, InstallPreview,
            test_support::{ExtensionCommand, ExtensionServices},
        };

        let manifest_url = "https://sideload.test/ext.json";
        let ext_id = ExtensionId::new("sideloaded");
        let services = ExtensionServices::new(Vec::new());
        services.set_prepare_result(
            &InstallOrigin::manifest_url(manifest_url),
            Ok(InstallPreview::new(
                ext_id.clone(),
                "Sideloaded",
                "1.0.0",
                "dev",
                manifest_url,
                None,
                "torrent-provider",
                "luau",
                vec!["sideload.test".to_owned()],
                Vec::new(),
            )),
        );

        let (shell, store, _runtime) = open_extensions_tab(cx, &services, None, |_| true);
        shell.click(cx, "extensions-install-url");
        assert!(shell.shows(cx, "install-url-dialog"));

        shell.input(cx, manifest_url);
        shell.click(cx, "install-fetch");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "install-summary-dialog") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "install-summary-dialog"));

        shell.click(cx, "install-confirm");
        settle_extensions(cx, &store, |store| store.extension(&ext_id).is_some());
        assert_eq!(services.calls(), [(ExtensionCommand::Install, ext_id)]);
    }

    fn open_paused_install(
        cx: &mut TestAppContext,
        services: &ui_state::test_support::ExtensionServices,
    ) -> (
        Shell,
        Entity<ui_state::ExtensionsStore>,
        tokio::runtime::Runtime,
        domain::ExtensionId,
    ) {
        use ui_state::{InstallOrigin, InstallPreview};

        let url = "https://install.test/manifest.json";
        let id = domain::ExtensionId::new("new-extension");
        services.set_prepare_result(
            &InstallOrigin::manifest_url(url),
            Ok(InstallPreview::new(
                id.clone(),
                "New Extension",
                "1.0.0",
                "dev",
                url,
                None,
                "torrent-provider",
                "luau",
                Vec::new(),
                Vec::new(),
            )),
        );
        let (shell, store, runtime) =
            open_extensions_tab(cx, services, None, |store| !store.installed().is_empty());
        shell.click(cx, "extensions-install-url");
        shell.input(cx, url);
        shell.click(cx, "install-fetch");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "install-summary-dialog") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "install-summary-dialog"));
        (shell, store, runtime, id)
    }

    #[gpui_kit::test]
    fn dismissing_the_dialog_keeps_a_confirmed_install_running(cx: &mut TestAppContext) {
        use ui_state::test_support::{ExtensionCommand, ExtensionServices};

        let services = ExtensionServices::new(vec![extension_row("existing")]);
        let (shell, store, _runtime, id) = open_paused_install(cx, &services);
        let release = services.pause_next_install();
        shell.click(cx, "install-confirm");
        for _ in 0..50 {
            cx.run_until_parked();
            if services
                .calls()
                .contains(&(ExtensionCommand::Install, id.clone()))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(services.calls(), [(ExtensionCommand::Install, id.clone())]);
        shell.act(cx, WindowExt::close_dialog);
        cx.run_until_parked();
        shell.act(cx, |window, cx| assert!(!window.has_active_dialog(cx)));

        release
            .send(())
            .expect("the confirmed install continues after dismissal");
        settle_extensions(cx, &store, |store| store.extension(&id).is_some());
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "extension-row-new-extension"));
    }

    #[gpui_kit::test]
    fn an_older_install_snapshot_cannot_overwrite_a_newer_refresh(cx: &mut TestAppContext) {
        use ui_state::{ExtensionsStore, test_support::ExtensionServices};

        let services = ExtensionServices::new(vec![extension_row("existing")]);
        let (shell, store, _runtime, id) = open_paused_install(cx, &services);
        let release = services.pause_next_installed();
        shell.click(cx, "install-confirm");
        for _ in 0..50 {
            cx.run_until_parked();
            if services.installed_snapshot_started() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(services.installed_snapshot_started());
        let mut updated = extension_row(id.as_str());
        updated.version = "2.0.0".to_owned();
        services.set_installed(vec![updated]);
        store.update(cx, ExtensionsStore::refresh);
        settle_extensions(cx, &store, |store| {
            store
                .extension(&id)
                .is_some_and(|row| row.version == "2.0.0")
        });
        // Observe every publication from the instant the newer snapshot lands.
        let observed_id = id.clone();
        let _subscription = cx.update(|cx| {
            cx.observe(&store, move |store, cx| {
                assert_eq!(
                    store
                        .read(cx)
                        .extension(&observed_id)
                        .map(|row| row.version.as_str()),
                    Some("2.0.0"),
                );
            })
        });
        let _ = release.send(());
        for _ in 0..100 {
            cx.run_until_parked();
            let mut open = false;
            shell.act(cx, |window, cx| open = window.has_active_dialog(cx));
            if !open {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.act(cx, |window, cx| assert!(!window.has_active_dialog(cx)));
    }

    #[gpui_kit::test]
    fn repositories_tab_toggles_visibility_refreshes_and_confirms_removal(cx: &mut TestAppContext) {
        use ui_state::{
            RepositoryInfo,
            test_support::{ExtensionServices, RepositoryCommand},
        };

        let url = "https://community.test/index.json";
        let mut installed = extension_row("nyaa");
        installed.origin_url = url.to_owned();
        let services = ExtensionServices::new(vec![installed]).with_repositories(vec![
            RepositoryInfo::new(url, Some("Community Repo".to_owned()))
                .with_entries(4)
                .with_refreshed_at(Some(std::time::SystemTime::UNIX_EPOCH)),
        ]);

        let (shell, store, _runtime) = open_extensions_tab(
            cx,
            &services,
            Some(ui_state::ExtensionsTab::Repositories),
            |store| store.repositories().len() == 1 && store.installed().len() == 1,
        );
        assert!(shell.shows(cx, "repository-row-0"));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(
                texts.iter().any(|t| t == "4 extensions · 1 installed"),
                "{texts:?}"
            );
        });

        shell.click(cx, "repository-shown-0");
        settle_extensions(cx, &store, |store| {
            store.repositories().first().is_some_and(|r| r.hidden)
        });
        assert!(
            services
                .repo_calls()
                .contains(&RepositoryCommand::SetVisibility(url.to_owned(), false))
        );

        shell.click(cx, "repository-refresh-0");
        for _ in 0..50 {
            cx.run_until_parked();
            if services
                .repo_calls()
                .contains(&RepositoryCommand::Refresh(url.to_owned()))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert!(
            services
                .repo_calls()
                .contains(&RepositoryCommand::Refresh(url.to_owned()))
        );

        shell.click(cx, "repository-remove-0");
        shell.act(cx, |window, cx| {
            assert!(window.has_active_dialog(cx));
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(texts.iter().any(|t| {
                t == "Its listings go away. Installed extensions stay installed and keep working, but stop getting updates until you re-add it."
            }));
        });
        shell.click(cx, "remove-repo-confirm");
        settle_extensions(cx, &store, |store| store.repositories().is_empty());
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "repositories-empty"));
        assert!(
            store.read_with(cx, |store, _| store.installed().len() == 1),
            "installed extension stays installed when repository is removed"
        );
    }

    #[gpui_kit::test]
    #[expect(
        clippy::too_many_lines,
        reason = "tests both minimal clean review and full permission/settings/diff review sheet"
    )]
    fn update_review_omits_unchanged_sections_and_shows_diff_toggle_and_host_relabel(
        cx: &mut TestAppContext,
    ) {
        use domain::ExtensionId;
        use ui_state::{
            HostChanges, PayloadDiffView, SettingsChanges, UpdateReviewView,
            test_support::ExtensionServices,
        };

        let clean_id = ExtensionId::new("clean");
        let dirty_id = ExtensionId::new("dirty");
        let clean_row = extension_row("clean");
        let dirty_row = extension_row("dirty");

        let clean_review = UpdateReviewView::new(clean_id.clone(), "clean name", "1.0.0", "1.1.0")
            .with_origin(
                "https://repo.test/index.json",
                Some("Community Repo".to_owned()),
            )
            .with_payloads("return 1\n", "return 1\n");

        let dirty_review = UpdateReviewView::new(dirty_id.clone(), "dirty name", "1.0.0", "2.0.0")
            .with_origin(
                "https://repo.test/index.json",
                Some("Community Repo".to_owned()),
            )
            .with_api_version(2)
            .with_notes(Some("Adds mirror fallback and extra settings.".to_owned()))
            .with_hosts(HostChanges::new(
                vec!["mirror.example".to_owned()],
                vec![("sub.example".to_owned(), "*.example".to_owned())],
                vec!["legacy.example".to_owned()],
            ))
            .with_settings(
                SettingsChanges::default()
                    .with_added_required(vec!["api_key".to_owned()])
                    .with_removed(vec!["old_flag".to_owned()])
                    .with_retyped(vec!["limit".to_owned()])
                    .with_secrets_cleared(vec!["token".to_owned()]),
            )
            .with_payloads("local a = 1\nreturn a\n", "local a = 2\nreturn a\n")
            .with_diff(PayloadDiffView {
                patch: "--- a/provider.luau\n+++ b/provider.luau\n@@ -1 +1,2 @@\n-local a = 1\n+local a = 2\n return a\n"
                    .to_owned(),
                additions: 1,
                deletions: 1,
                too_large: false,
            });

        let services = ExtensionServices::new(vec![clean_row, dirty_row])
            .with_review(clean_review)
            .with_review(dirty_review);
        services.set_offers(vec![
            (clean_id, "1.1.0".to_owned()),
            (dirty_id, "2.0.0".to_owned()),
        ]);

        let (shell, _store, _runtime) = open_installed(cx, &services);
        assert!(shell.shows(cx, "extensions-updates-banner"));

        // 1. Clean review hides Notes / Origin change / Permission change / Settings
        //    and collapses identical payload to "Code unchanged".
        shell.click(cx, "extension-review-update-clean");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-apply") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "update-review-sheet"));
        assert!(shell.shows(cx, "update-review-code-unchanged"));
        assert!(!shell.shows(cx, "update-review-notes"));
        assert!(!shell.shows(cx, "update-review-origin-change"));
        assert!(!shell.shows(cx, "update-review-permissions"));
        assert!(!shell.shows(cx, "update-review-settings"));
        assert!(!shell.shows(cx, "update-review-diff-unified"));
        shell.act(cx, |window, cx| {
            assert!(window.has_active_sheet(cx));
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            let labels: Vec<String> = gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|snap| snap.label().map(str::to_owned))
                .collect();
            assert!(texts.iter().any(|t| t == "clean name · 1.0.0 → 1.1.0"));
            assert!(texts.iter().any(|t| t == "Code unchanged"));
            assert!(labels.iter().any(|t| t == "Update"));
            assert!(labels.iter().any(|t| t == "Skip 1.1.0"));
            assert!(!labels.iter().any(|t| t == "Allow new hosts and update"));
        });
        shell.click(cx, "update-review-later");
        shell.act(cx, |window, cx| assert!(!window.has_active_sheet(cx)));

        // 2. Dirty review shows all changed sections in order, relabels primary button
        //    when hosts expand/widen, and switches Unified -> Split diff mode.
        shell.click(cx, "extension-review-update-dirty");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-apply") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "update-review-notes"));
        assert!(!shell.shows(cx, "update-review-origin-change"));
        assert!(shell.shows(cx, "update-review-permissions"));
        assert!(shell.shows(cx, "update-review-settings"));
        assert!(shell.shows(cx, "update-review-code"));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            let labels: Vec<String> = gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|snap| snap.label().map(str::to_owned))
                .collect();
            assert!(texts.iter().any(|t| t == "dirty name · 1.0.0 → 2.0.0"));
            assert!(texts.iter().any(|t| t.contains("api_version 2")));
            assert!(
                texts
                    .iter()
                    .any(|t| { t == "Adds mirror fallback and extra settings. — release notes" })
            );
            assert!(texts.iter().any(|t| t == "Permission change"));
            assert!(texts.iter().any(|t| t == "Adds host: mirror.example"));
            assert!(
                texts
                    .iter()
                    .any(|t| t == "Widens host: sub.example → *.example")
            );
            assert!(texts.iter().any(|t| t == "Removes host: legacy.example"));
            assert!(texts.iter().any(|t| t == "Settings"));
            assert!(
                texts
                    .iter()
                    .any(|t| t == "api_key — needs configuration after updating")
            );
            assert!(texts.iter().any(|t| t == "Removes setting: old_flag"));
            assert!(
                texts
                    .iter()
                    .any(|t| t == "Clears setting on type change: limit")
            );
            assert!(texts.iter().any(|t| t == "Keychain secret cleared: token"));
            assert!(texts.iter().any(|t| t == "Code · provider.luau · +1 −1"));
            assert!(labels.iter().any(|t| t == "Allow new hosts and update"));
        });
        shell.click(cx, "update-review-diff-split");
    }

    fn wait_for_update_review_to_close(cx: &mut TestAppContext, shell: &Shell) {
        for _ in 0..100 {
            cx.run_until_parked();
            let mut open = false;
            shell.act(cx, |window, cx| open = window.has_active_sheet(cx));
            if !open {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.act(cx, |window, cx| assert!(!window.has_active_sheet(cx)));
    }

    #[gpui_kit::test]
    fn update_review_queue_walks_one_by_one_and_skip_clears_offer(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            UpdateReviewView,
            test_support::{ExtensionCommand, ExtensionServices},
        };

        let alpha = ExtensionId::new("alpha");
        let beta = ExtensionId::new("beta");
        let services = ExtensionServices::new(vec![extension_row("alpha"), extension_row("beta")])
            .with_review(
                UpdateReviewView::new(alpha.clone(), "alpha name", "1.0.0", "1.1.0")
                    .with_payloads("a\n", "b\n"),
            )
            .with_review(
                UpdateReviewView::new(beta.clone(), "beta name", "1.0.0", "2.0.0")
                    .with_payloads("x\n", "y\n"),
            );
        services.set_offers(vec![
            (alpha.clone(), "1.1.0".to_owned()),
            (beta.clone(), "2.0.0".to_owned()),
        ]);

        let (shell, store, _runtime) = open_installed(cx, &services);
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(texts.iter().any(|t| {
                t == "2 updates ready to review. Updates never install without review."
            }));
        });

        shell.click(cx, "extensions-review-updates");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-skip") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(texts.iter().any(|t| t.contains("Update 1 of 2")));
            assert!(texts.iter().any(|t| t == "alpha name · 1.0.0 → 1.1.0"));
            assert!(!texts.iter().any(|t| t == "Update all"));
        });

        // Hold the post-Skip snapshot so the sheet must wait before it advances.
        let release = services.pause_next_installed();
        shell.click(cx, "update-review-skip");
        for _ in 0..100 {
            cx.run_until_parked();
            if services.installed_snapshot_started() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(services.installed_snapshot_started());
        let on_beta = |cx: &mut TestAppContext| {
            let mut ready = false;
            shell.act(cx, |window, _| {
                ready = gpui_kit::base::test_support::texts(window)
                    .into_iter()
                    .any(|t| t.text() == "beta name · 1.0.0 → 2.0.0");
            });
            ready
        };
        assert!(!on_beta(cx));
        assert!(store.read_with(cx, |store, _| store.offer(&alpha).is_some()));
        let _ = release.send(());
        for _ in 0..100 {
            cx.run_until_parked();
            if store.read_with(cx, |store, _| store.offer(&alpha).is_none()) && on_beta(cx) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(store.read_with(cx, |store, _| store.offer(&alpha).is_none()));
        assert!(on_beta(cx));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(texts.iter().any(|t| t.contains("Update 2 of 2")));
        });

        // Applying the last item closes the sheet and keeps rollback snapshot.
        shell.click(cx, "update-review-apply");
        settle_extensions(cx, &store, |store| {
            store.extension(&beta).is_some_and(|row| {
                row.version == "2.0.0" && row.rollback_version.as_deref() == Some("1.0.0")
            })
        });
        wait_for_update_review_to_close(cx, &shell);
        assert!(!shell.shows(cx, "extensions-updates-banner"));
        assert_eq!(
            services.calls(),
            [
                (ExtensionCommand::SkipUpdate, alpha),
                (ExtensionCommand::ApplyUpdate, beta),
            ]
        );
    }

    #[gpui_kit::test]
    fn the_update_queue_skips_disabled_extensions_and_offers_that_vanish(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::ExtensionServices;

        let mut disabled = extension_row("aardvark");
        disabled.enabled = false;
        let services = ExtensionServices::new(vec![
            disabled,
            extension_row("alpha"),
            extension_row("beta"),
            extension_row("gamma"),
        ]);
        let offers = |ids: &[&str]| {
            ids.iter()
                .map(|id| (ExtensionId::new(*id), "2.0.0".to_owned()))
                .collect()
        };
        services.set_offers(offers(&["aardvark", "alpha", "beta", "gamma"]));
        let (shell, _, _runtime) = open_installed(cx, &services);

        let wait_for_review = |cx: &mut TestAppContext, name: &str, position: &str| {
            let ready = |cx: &mut TestAppContext| {
                let mut found = false;
                shell.act(cx, |window, _| {
                    let texts = gpui_kit::base::test_support::texts(window);
                    found = texts.iter().any(|text| text.text().starts_with(name))
                        && texts.iter().any(|text| text.text().contains(position));
                });
                found
            };
            for _ in 0..100 {
                cx.run_until_parked();
                if ready(cx) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(ready(cx), "expected {name} at {position}");
        };

        shell.click(cx, "extensions-review-updates");
        wait_for_review(cx, "alpha ·", "Update 1 of 3");
        services.set_offers(offers(&["aardvark", "alpha", "gamma"]));
        shell.click(cx, "update-review-skip");
        wait_for_review(cx, "gamma ·", "Update 3 of 3");
        shell.click(cx, "update-review-skip");
        wait_for_update_review_to_close(cx, &shell);
        assert!(!shell.shows(cx, "extensions-updates-banner"));
    }

    #[gpui_kit::test]
    fn check_updates_button_surfaces_incompatible_pill_without_badge(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::ExtensionServices;

        let id = ExtensionId::new("nyaa");
        let services = ExtensionServices::new(vec![extension_row("nyaa")]);
        services.set_incompatible_check(id, "1.0.0", "2.0.0");

        let (shell, store, _runtime) = open_installed(cx, &services);
        assert!(shell.shows(cx, "extensions-updates-toolbar"));

        let release = services.pause_next_installed();
        shell.click(cx, "extensions-check-updates");
        for _ in 0..100 {
            cx.run_until_parked();
            if services.installed_snapshot_started() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(services.installed_snapshot_started());
        let mut newer = extension_row("nyaa");
        newer.version = "1.1.0".to_owned();
        services.set_installed(vec![newer]);
        store.update(cx, ui_state::ExtensionsStore::refresh);
        let newer_visible = |store: &ui_state::ExtensionsStore| {
            store
                .installed()
                .first()
                .is_some_and(|row| row.version == "1.1.0")
        };
        settle_extensions(cx, &store, newer_visible);
        let _subscription = cx.update(|cx| {
            cx.observe(&store, move |store, cx| {
                assert!(newer_visible(store.read(cx)));
            })
        });
        let _ = release.send(());
        settle_extensions(cx, &store, |store| {
            !store.checking_updates() && store.last_update_check().is_some()
        });
        shell.act(cx, |_, _| {});

        assert_eq!(services.check_updates_calls(), 1);
        assert!(shell.shows(cx, "extension-pill-incompatible"));
        assert!(!shell.shows(cx, "extensions-updates-banner"));
        assert!(!shell.shows(cx, "extension-review-update-nyaa"));
        assert_eq!(store.read_with(cx, |s, _| s.badge().0), 0);
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(texts.iter().any(|t| t.starts_with("Checked for updates ")));
            assert!(texts.iter().any(|t| t == "2.0.0 needs a newer Autumn"));
        });
    }

    #[gpui_kit::test]
    fn marketplace_replace_opens_origin_change_review_and_replaces(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            ExtensionsTab, MarketplaceItem, MarketplaceItemState, RepositoryInfo,
            test_support::{ExtensionCommand, ExtensionServices},
        };

        let repo_a = "https://repo-a.test/index.json";
        let repo_b = "https://repo-b.test/index.json";
        let mut installed = extension_row("nyaa");
        installed.origin_url = repo_a.to_owned();
        let id = ExtensionId::new("nyaa");

        let services = ExtensionServices::new(vec![installed])
            .with_repositories(vec![
                RepositoryInfo::new(repo_a, Some("Repo A".to_owned())),
                RepositoryInfo::new(repo_b, Some("Repo B".to_owned())),
            ])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo_b,
                    Some("nyaa".to_owned()),
                    Some("nyaa name".to_owned()),
                    MarketplaceItemState::OtherOrigin {
                        origin: repo_a.to_owned(),
                    },
                )
                .with_repository_name(Some("Repo B".to_owned()))
                .with_version(Some("1.2.0".to_owned())),
            ]);

        let (shell, store, _runtime) =
            open_extensions_tab(cx, &services, Some(ExtensionsTab::Marketplace), |store| {
                !store.marketplace().is_empty() && !store.repositories().is_empty()
            });
        shell.click(cx, "marketplace-replace-0");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-replace") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert!(shell.shows(cx, "update-review-origin-change"));
        assert!(shell.shows(cx, "update-review-cancel"));
        assert!(!shell.shows(cx, "update-review-skip"));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            let labels: Vec<String> = gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|snap| snap.label().map(str::to_owned))
                .collect();
            assert!(texts.iter().any(|t| t == "Origin change"));
            assert!(
                texts
                    .iter()
                    .any(|t| t.contains("Future updates come from Repo B only."))
            );
            assert!(labels.iter().any(|t| t == "Replace"));
        });

        shell.click(cx, "update-review-replace");
        settle_extensions(cx, &store, |store| {
            store
                .extension(&id)
                .is_some_and(|row| row.origin_url == repo_b && row.version == "1.2.0")
        });
        shell.act(cx, |window, cx| assert!(!window.has_active_sheet(cx)));
        assert_eq!(services.calls(), [(ExtensionCommand::ApplyUpdate, id)]);
    }

    #[gpui_kit::test]
    fn rollback_menu_item_only_shows_when_snapshot_exists_and_confirms_rollback(
        cx: &mut TestAppContext,
    ) {
        use domain::ExtensionId;
        use ui_state::test_support::{ExtensionCommand, ExtensionServices};

        let has_snap = ExtensionId::new("has-snap");
        let row_without = extension_row("no-snap");
        let mut row_with = extension_row("has-snap");
        row_with.version = "1.1.0".to_owned();
        row_with.rollback_version = Some("1.0.0".to_owned());

        let services = ExtensionServices::new(vec![row_without, row_with]);
        let (shell, _store, _runtime) = open_installed(cx, &services);

        // Extension without rollback snapshot omits "Roll back to ..." from `⋯`.
        shell.click(cx, "extension-more-no-snap");
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(!texts.iter().any(|t| t.starts_with("Roll back to ")));
        });

        // Open row menu for extension WITH rollback snapshot, pick "Roll back to 1.0.0" (index 2).
        let (shell2, store2, _runtime2) = open_installed(cx, &services);
        shell2.click(cx, "extension-more-has-snap");
        shell2.pick(cx, 2);
        shell2.act(cx, |window, cx| {
            assert!(window.has_active_dialog(cx));
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(
                texts.iter().any(|t| t == "Roll back has-snap to 1.0.0?"),
                "missing rollback title in {texts:?}"
            );
            assert!(
                texts.iter().any(|t| {
                    t == "1.1.0 is replaced by the copy kept on update. Settings migrate the same way as an update; you may need to re-enter a secret."
                }),
                "missing rollback body in {texts:?}"
            );
        });
        assert!(!shell2.shows(cx, "update-review-code"));

        shell2.click(cx, "extension-rollback-confirm");
        settle_extensions(cx, &store2, |store| {
            store
                .extension(&has_snap)
                .is_some_and(|row| row.version == "1.0.0" && row.rollback_version.is_none())
        });
        assert_eq!(services.calls(), [(ExtensionCommand::Rollback, has_snap)]);
    }

    #[gpui_kit::test]
    fn marketplace_review_update_opens_update_review_sheet(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            ExtensionsTab, MarketplaceItem, MarketplaceItemState, PayloadDiffView, RepositoryInfo,
            UpdateReviewView, test_support::ExtensionServices,
        };

        let repo = "https://community.test/index.json";
        let id = ExtensionId::new("nyaa");
        let services = ExtensionServices::new(vec![extension_row("nyaa")])
            .with_repositories(vec![RepositoryInfo::new(
                repo,
                Some("Community Repo".to_owned()),
            )])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo,
                    Some("nyaa".to_owned()),
                    Some("nyaa".to_owned()),
                    MarketplaceItemState::UpdateAvailable {
                        installed: "1.0.0".to_owned(),
                    },
                )
                .with_repository_name(Some("Community Repo".to_owned()))
                .with_version(Some("1.2.0".to_owned())),
            ])
            .with_review(
                UpdateReviewView::new(id, "nyaa", "1.0.0", "1.2.0")
                    .with_origin(repo, Some("Community Repo".to_owned()))
                    .with_payloads("old()\n", "new()\n")
                    .with_diff(PayloadDiffView {
                        patch: "--- a/provider.luau\n+++ b/provider.luau\n@@ -1 +1 @@\n-old()\n+new()\n"
                            .to_owned(),
                        additions: 1,
                        deletions: 1,
                        too_large: false,
                    }),
            );
        services.set_offers(vec![(ExtensionId::new("nyaa"), "1.2.0".to_owned())]);

        let (shell, _store, _runtime) =
            open_extensions_tab(cx, &services, Some(ExtensionsTab::Marketplace), |store| {
                !store.marketplace().is_empty()
                    && store.offer(&domain::ExtensionId::new("nyaa")) == Some("1.2.0")
            });
        shell.click(cx, "marketplace-review-update-0");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-apply") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "update-review-sheet"));
        assert!(shell.shows(cx, "update-review-code"));
    }

    #[gpui_kit::test]
    fn later_closes_the_review_without_calling_the_engine(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{UpdateReviewView, test_support::ExtensionServices};

        let id = ExtensionId::new("later-ext");
        let services = ExtensionServices::new(vec![extension_row("later-ext")]).with_review(
            UpdateReviewView::new(id.clone(), "Later", "1.0.0", "1.1.0")
                .with_payloads("a\n", "b\n"),
        );
        services.set_offers(vec![(id, "1.1.0".to_owned())]);
        let (shell, _, _runtime) = open_installed(cx, &services);
        shell.click(cx, "extension-review-update-later-ext");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-later") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.click(cx, "update-review-later");
        shell.act(cx, |window, cx| assert!(!window.has_active_sheet(cx)));
        assert_eq!(services.calls(), Vec::new());
    }

    #[gpui_kit::test]
    fn an_offer_changed_while_the_sheet_is_open_is_refused(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{ExtensionsStore, UpdateReviewView, test_support::ExtensionServices};

        let id = ExtensionId::new("changed-ext");
        let services = ExtensionServices::new(vec![extension_row("changed-ext")]).with_review(
            UpdateReviewView::new(id.clone(), "Changed", "1.0.0", "1.1.0")
                .with_payloads("a\n", "b\n"),
        );
        services.set_offers(vec![(id.clone(), "1.1.0".to_owned())]);
        let (shell, store, _runtime) = open_installed(cx, &services);
        shell.click(cx, "extension-review-update-changed-ext");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-apply") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        // A background check replaces the offer while the sheet is open.
        services.set_offers(vec![(id.clone(), "1.2.0".to_owned())]);
        cx.update(|cx| store.update(cx, ExtensionsStore::refresh));
        settle_extensions(cx, &store, |store| store.offer(&id) == Some("1.2.0"));
        shell.click(cx, "update-review-apply");
        for _ in 0..50 {
            cx.run_until_parked();
            let mut shown = false;
            shell.act(cx, |window, _| {
                shown = gpui_kit::base::test_support::texts(window)
                    .into_iter()
                    .any(|t| t.text().contains("offer changed"));
            });
            if shown {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(
                texts.iter().any(|t| t.contains("offer changed")),
                "the refusal is visible: {texts:?}"
            );
        });
        assert_eq!(services.calls(), Vec::new(), "nothing was applied");
    }

    #[gpui_kit::test]
    fn a_large_review_payload_shows_the_count_only_fallback(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{PayloadDiffView, UpdateReviewView, test_support::ExtensionServices};

        let id = ExtensionId::new("large-ext");
        let review = UpdateReviewView::new(id.clone(), "Large", "1.0.0", "1.1.0")
            .with_payloads("old()\n", "new()\n")
            .with_diff(PayloadDiffView {
                patch: String::new(),
                additions: 9_000,
                deletions: 0,
                too_large: true,
            });
        let services = ExtensionServices::new(vec![extension_row("large-ext")]).with_review(review);
        services.set_offers(vec![(id, "1.1.0".to_owned())]);
        let (shell, _, _runtime) = open_installed(cx, &services);
        shell.click(cx, "extension-review-update-large-ext");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-apply") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "update-review-diff-too-large"));
        shell.act(cx, |window, _| {
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|t| t.text().to_string())
                .collect();
            assert!(
                texts
                    .iter()
                    .any(|t| { t == "Diff too large to show; 9000 lines changed" }),
                "{texts:?}"
            );
        });
    }

    #[gpui_kit::test]
    fn split_changes_the_rendered_diff_layout(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{PayloadDiffView, UpdateReviewView, test_support::ExtensionServices};

        let id = ExtensionId::new("split-ext");
        let patch = "--- a/provider.luau\n+++ b/provider.luau\n@@ -1 +1 @@\n-old()\n+new()\n";
        let review = UpdateReviewView::new(id.clone(), "Split", "1.0.0", "1.1.0")
            .with_payloads("old()\n", "new()\n")
            .with_diff(PayloadDiffView {
                patch: patch.to_owned(),
                additions: 1,
                deletions: 1,
                too_large: false,
            });
        let services = ExtensionServices::new(vec![extension_row("split-ext")]).with_review(review);
        services.set_offers(vec![(id, "1.1.0".to_owned())]);
        let (shell, _, _runtime) = open_installed(cx, &services);
        shell.click(cx, "extension-review-update-split-ext");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-diff-split") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let modified_x = |shell: &Shell, cx: &mut TestAppContext| {
            let mut x = None;
            shell.act(cx, |window, _| {
                x = gpui_kit::base::test_support::snapshots(window)
                    .into_iter()
                    .find(|snap| snap.label() == Some("new()"))
                    .map(|snap| snap.bounds().origin.x);
            });
            x
        };
        let before = modified_x(&shell, cx);
        shell.click(cx, "update-review-diff-split");
        shell.act(cx, |_, _| {});
        let after = modified_x(&shell, cx);
        assert_ne!(
            before, after,
            "Split moved the modified line into its own lane"
        );
    }

    #[gpui_kit::test]
    fn marketplace_review_action_needs_a_matching_offer(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            ExtensionsTab, MarketplaceItem, MarketplaceItemState, RepositoryInfo,
            test_support::ExtensionServices,
        };

        let repo = "https://offers.test/index.json";
        let id = ExtensionId::new("offered");
        let services = ExtensionServices::new(vec![extension_row("offered")])
            .with_repositories(vec![RepositoryInfo::new(repo, None)])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo,
                    Some("offered".to_owned()),
                    Some("Offered".to_owned()),
                    MarketplaceItemState::UpdateAvailable {
                        installed: "1.0.0".to_owned(),
                    },
                )
                .with_version(Some("1.1.0".to_owned())),
            ]);
        let (shell, store, _runtime) =
            open_extensions_tab(cx, &services, Some(ExtensionsTab::Marketplace), |store| {
                !store.marketplace().is_empty() && !store.marketplace_loading()
            });
        assert!(!shell.shows(cx, "marketplace-review-update-0"));
        shell.act(cx, |window, cx| assert!(!window.has_active_sheet(cx)));

        services.set_offers(vec![(id, "1.1.0".to_owned())]);
        cx.update(|cx| store.update(cx, ui_state::ExtensionsStore::refresh));
        settle_extensions(cx, &store, |store| {
            store.offer(&domain::ExtensionId::new("offered")) == Some("1.1.0")
        });
        shell.act(cx, |_, _| {});
        assert!(shell.shows(cx, "marketplace-review-update-0"));
    }

    #[gpui_kit::test]
    fn marketplace_review_action_disappears_after_skip(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            ExtensionsTab, MarketplaceItem, MarketplaceItemState, RepositoryInfo,
            test_support::ExtensionServices,
        };

        let repo = "https://skip.test/index.json";
        let id = ExtensionId::new("skipped");
        let services = ExtensionServices::new(vec![extension_row("skipped")])
            .with_repositories(vec![RepositoryInfo::new(repo, None)])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo,
                    Some("skipped".to_owned()),
                    Some("Skipped".to_owned()),
                    MarketplaceItemState::UpdateAvailable {
                        installed: "1.0.0".to_owned(),
                    },
                )
                .with_version(Some("1.1.0".to_owned())),
            ]);
        services.set_offers(vec![(id, "1.1.0".to_owned())]);
        let (shell, store, _runtime) =
            open_extensions_tab(cx, &services, Some(ExtensionsTab::Marketplace), |store| {
                !store.marketplace().is_empty()
                    && store.offer(&domain::ExtensionId::new("skipped")) == Some("1.1.0")
            });
        assert!(shell.shows(cx, "marketplace-review-update-0"));
        shell.click(cx, "marketplace-review-update-0");
        for _ in 0..100 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-skip") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(shell.shows(cx, "update-review-skip"));
        shell.click(cx, "update-review-skip");
        settle_extensions(cx, &store, |store| {
            store.offer(&domain::ExtensionId::new("skipped")).is_none()
        });
        wait_for_update_review_to_close(cx, &shell);
        assert!(!shell.shows(cx, "marketplace-review-update-0"));
    }

    #[gpui_kit::test]
    fn cancel_on_replace_leaves_the_offer_queue_untouched(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            ExtensionsTab, MarketplaceItem, MarketplaceItemState, RepositoryInfo,
            test_support::ExtensionServices,
        };

        let repo_a = "https://cancel-a.test/index.json";
        let repo_b = "https://cancel-b.test/index.json";
        let id = ExtensionId::new("cancel-ext");
        let mut installed = extension_row("cancel-ext");
        installed.origin_url = repo_a.to_owned();
        let services = ExtensionServices::new(vec![installed])
            .with_repositories(vec![
                RepositoryInfo::new(repo_a, None),
                RepositoryInfo::new(repo_b, None),
            ])
            .with_marketplace(vec![
                MarketplaceItem::new(
                    repo_b,
                    Some("cancel-ext".to_owned()),
                    Some("Cancel".to_owned()),
                    MarketplaceItemState::OtherOrigin {
                        origin: repo_a.to_owned(),
                    },
                )
                .with_version(Some("1.2.0".to_owned())),
            ]);
        let (shell, _, _runtime) =
            open_extensions_tab(cx, &services, Some(ExtensionsTab::Marketplace), |store| {
                !store.marketplace().is_empty() && !store.repositories().is_empty()
            });
        for close in ["Cancel", "Escape", "programmatic"] {
            shell.click(cx, "marketplace-replace-0");
            for _ in 0..100 {
                cx.run_until_parked();
                if shell.shows(cx, "update-review-cancel") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(services.has_pending_replace(&id));
            match close {
                "Cancel" => shell.click(cx, "update-review-cancel"),
                "Escape" => shell.press(cx, "escape"),
                _ => shell.act(cx, WindowExt::close_sheet),
            }
            for _ in 0..100 {
                cx.run_until_parked();
                shell.act(cx, |_, _| {});
                if !services.has_pending_replace(&id) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!services.has_pending_replace(&id), "{close}");
        }
        assert_eq!(services.calls(), Vec::new(), "no queued update was applied");
    }

    #[gpui_kit::test]
    fn closing_the_sheet_during_a_confirmed_update_keeps_the_apply(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::{
            UpdateReviewView,
            test_support::{ExtensionCommand, ExtensionServices},
        };

        let id = ExtensionId::new("durable-ext");
        let services = ExtensionServices::new(vec![extension_row("durable-ext")]).with_review(
            UpdateReviewView::new(id.clone(), "Durable", "1.0.0", "1.1.0")
                .with_payloads("a\n", "b\n"),
        );
        services.set_offers(vec![(id.clone(), "1.1.0".to_owned())]);
        let (shell, store, _runtime) = open_installed(cx, &services);
        shell.click(cx, "extension-review-update-durable-ext");
        for _ in 0..50 {
            cx.run_until_parked();
            if shell.shows(cx, "update-review-apply") {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let release = services.pause_next_apply();
        shell.click(cx, "update-review-apply");
        for _ in 0..50 {
            cx.run_until_parked();
            if services
                .calls()
                .contains(&(ExtensionCommand::ApplyUpdate, id.clone()))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.act(cx, |window, cx| {
            assert!(window.has_active_sheet(cx));
            window.close_sheet(cx);
        });
        let _ = release.send(());
        settle_extensions(cx, &store, |store| {
            store
                .extension(&id)
                .is_some_and(|row| row.version == "1.1.0")
        });
        assert_eq!(services.calls(), [(ExtensionCommand::ApplyUpdate, id)]);
    }

    #[gpui_kit::test]
    fn an_orphan_sheet_readds_its_repository(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::{ExtensionServices, RepositoryCommand};

        let url = "https://gone.example/index.json";
        let id = ExtensionId::new("orphan");
        let mut row = extension_row(id.as_str());
        row.removed_origin = Some(url.to_owned());
        row.origin_url = url.to_owned();
        let services = ExtensionServices::new(vec![row]);
        services.set_settings(id.clone(), sheet_settings_view());
        let (shell, store, _runtime) = open_sheet(cx, &services, id);

        assert!(shell.shows(cx, "extension-sheet-source"));
        assert!(rendered_text(&shell, cx).contains("origin repository removed"));
        assert!(shell.shows(cx, "extension-sheet-readd"));
        cx.run_until_parked();
        shell.act(cx, |_, _| {});

        shell.click(cx, "extension-sheet-readd");
        settle_extensions(cx, &store, |store| store.has_repository(url));
        assert_eq!(
            services.repo_calls(),
            [RepositoryCommand::Add(url.to_owned())]
        );
    }

    #[gpui_kit::test]
    fn the_sheet_footer_rolls_back_with_the_confirm_dialog(cx: &mut TestAppContext) {
        use domain::ExtensionId;
        use ui_state::test_support::{ExtensionCommand, ExtensionServices};

        let id = ExtensionId::new("rollback-sheet");
        let mut row = extension_row(id.as_str());
        row.version = "1.0.0".to_owned();
        row.rollback_version = Some("0.9.0".to_owned());
        let services = ExtensionServices::new(vec![row]);
        services.set_settings(id.clone(), sheet_settings_view());
        let (shell, store, _runtime) = open_sheet(cx, &services, id.clone());

        assert!(shell.shows(cx, "extension-sheet-rollback"));
        cx.run_until_parked();
        shell.act(cx, |_, _| {});

        shell.click(cx, "extension-sheet-rollback");
        shell.act(cx, |window, cx| assert!(window.has_active_dialog(cx)));
        assert!(rendered_text(&shell, cx).contains("Roll back rollback-sheet to 0.9.0?"));

        shell.click(cx, "extension-rollback-confirm");
        settle_extensions(cx, &store, |store| {
            store
                .extension(&id)
                .is_some_and(|row| row.version == "0.9.0" && row.rollback_version.is_none())
        });
        shell.act(cx, |window, cx| assert!(!window.has_active_dialog(cx)));
        assert_eq!(services.calls(), [(ExtensionCommand::Rollback, id)]);
    }
}
