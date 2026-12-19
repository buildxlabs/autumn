//! The command palette: route navigation and slash modes. See ARCHITECTURE §5.
//!
//! Search modes show Local platform list entries first, then AniList results.
//! Navigate mode opens with a Navigation group for Back and Forward; its
//! items are indexed by section and row.

use db::Db;
use domain::{ExtensionId, ListStatus, MediaKind};
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Styled, Task, TestSupportExt, Window,
    assets::IconName,
    component::{
        ActiveTheme,
        command::{Command, CommandGroup, CommandItem, CommandState},
        dialog::Cancel,
    },
    div,
};
use metadata::{AniList, MediaSummary, PageRequest, SearchFilters};
use ui_state::{
    ExtensionSummary, ExtensionsStore, ExtensionsTab, ListTab, PlatformGateway, Route,
    actions::COMMAND_PALETTE, bridge,
};

use crate::{
    palette_search::{
        DEBOUNCE, MAX_RESULTS, display_label, local_matches, local_summary, merge, needs_remote,
        remember,
    },
    shell::{icon, title},
};

/// The Local platform's anime entries as palette rows. Manga is on the
/// ROADMAP Backlog (#185), so its entries are not loaded.
async fn local_anime(db: Db, gateway: PlatformGateway) -> Vec<MediaSummary> {
    let mut summaries = Vec::new();
    if let Ok(entries) = gateway.entries(MediaKind::Anime).await {
        for entry in entries {
            if let Ok(ids) = db.media().external_ids(entry.media).await {
                summaries.push(local_summary(MediaKind::Anime, &ids));
            }
        }
    }
    summaries
}

/// Routes the palette offers with no query, in order. Every route, unlike
/// the rail, which shows only some.
const ROUTES: [Route; 8] = [
    Route::Home,
    Route::Discover,
    Route::Search(ui_state::SearchFilters::EMPTY),
    Route::Lists {
        status: ListTab::Status(ListStatus::Current),
    },
    Route::Schedule,
    Route::Torrents,
    Route::ScanSummaries,
    Route::Extensions {
        tab: None,
        extension: None,
    },
];

/// What the palette lists, chosen by a slash command at the start of the query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// No slash command: routes, the slash commands or recent searches.
    Navigate,
    /// `/search`: anime only.
    Search,
    /// `/anime`.
    Anime,
    /// `/library scan`.
    Library,
    /// `/magnet`: paste a v1 magnet link (#223, #209 Q1).
    Magnet,
    /// `/droptorrent`: open a `.torrent`-filtered native picker (#223, #209 Q1).
    DropTorrent,
    /// `/extensions`: extension commands and installed extensions (#315).
    Extensions,
}

impl Mode {
    /// The modes a slash command selects, in the order they are listed.
    const SLASH: [Self; 6] = [
        Self::Search,
        Self::Anime,
        Self::Library,
        Self::Magnet,
        Self::DropTorrent,
        Self::Extensions,
    ];

    /// The slash command that selects this mode; empty for [`Self::Navigate`].
    fn command(self) -> &'static str {
        match self {
            Self::Navigate => "",
            Self::Search => "/search",
            Self::Anime => "/anime",
            Self::Library => "/library",
            Self::Magnet => "/magnet",
            Self::DropTorrent => "/droptorrent",
            Self::Extensions => "/extensions",
        }
    }

    /// The query that opens the palette in this mode, ready for typing.
    fn prefix(self) -> SharedString {
        match self {
            Self::Navigate => SharedString::default(),
            Self::Library => "/library scan ".into(),
            Self::DropTorrent => self.command().into(),
            Self::Search | Self::Anime | Self::Magnet | Self::Extensions => {
                format!("{} ", self.command()).into()
            }
        }
    }

    /// The media kinds this mode lists, or none for navigation.
    fn kinds(self) -> &'static [MediaKind] {
        match self {
            Self::Navigate
            | Self::Library
            | Self::Magnet
            | Self::DropTorrent
            | Self::Extensions => &[],
            Self::Anime | Self::Search => &[MediaKind::Anime],
        }
    }

    /// The AniList media type to restrict the remote search to.
    fn kind(self) -> Option<MediaKind> {
        match self {
            Self::Anime | Self::Search => Some(MediaKind::Anime),
            Self::Navigate
            | Self::Library
            | Self::Magnet
            | Self::DropTorrent
            | Self::Extensions => None,
        }
    }

    /// Splits a query into its mode and the text searched in that mode.
    ///
    /// A slash command counts only as a whole first word, so `/animes` stays
    /// a navigation query. Any other plain text searches anime by default
    /// (#355): the app is anime-only, so `frieren` is the same query as
    /// `/anime frieren`. An unknown prefix keeps its own meaning.
    fn parse(query: &str) -> (Self, &str) {
        let trimmed = query.trim();
        let (word, rest) = trimmed.split_once(' ').unwrap_or((trimmed, ""));
        if let Some(mode) = Self::SLASH
            .into_iter()
            .find(|mode| mode.command().eq_ignore_ascii_case(word))
        {
            return (mode, rest.trim());
        }
        if trimmed.is_empty() || trimmed.starts_with('/') {
            return (Self::Navigate, trimmed);
        }
        (Self::Anime, trimmed)
    }
}

/// One row of the palette.
#[derive(Debug, Clone)]
enum Entry {
    /// Returns to the previous route, as the Back keybinding does.
    GoBack,
    /// Redoes the route undone by Back, as the Forward keybinding does.
    GoForward,
    /// Navigates to the route.
    Route(Route),
    /// Switches to the mode.
    Mode(Mode),
    /// A local or AniList search result.
    Media(MediaSummary),
    /// A query used earlier, for the empty-query mode.
    Search(String),
    /// The manual library scan command.
    ScanLibrary,
    /// Opens the Library Explorer sheet.
    OpenExplorer,
    /// A pasted/typed `magnet:` link to review (#223).
    IncomingMagnet(String),
    /// Open a `.torrent`-filtered native file picker (#223).
    DropTorrent,
    /// Check all installed extensions for updates (#315).
    CheckExtensionUpdates,
    /// Open the Add repository dialog (#315).
    AddExtensionRepository,
    /// Open the Install from URL dialog (#315).
    InstallExtensionFromUrl,
    /// Open the Extension playground tab (#315).
    ExtensionPlayground,
    /// Open one installed extension's detail sheet (#315).
    ExtensionDetail {
        /// The extension id.
        id: ExtensionId,
        /// The extension display name.
        name: String,
    },
}

impl Entry {
    fn item(self) -> CommandItem {
        match self {
            Self::GoBack => CommandItem::new()
                .label("Go back")
                .icon(IconName::ChevronLeft)
                .keywords(["back", "previous"]),
            Self::GoForward => CommandItem::new()
                .label("Go forward")
                .icon(IconName::ChevronRight)
                .keywords(["forward", "redo", "next"]),
            Self::Route(route) => CommandItem::new().label(title(&route)).icon(icon(&route)),
            Self::Mode(mode) => CommandItem::new()
                .label(mode.command())
                .icon(IconName::Search),
            Self::Media(media) => CommandItem::new()
                .label(display_label(&media))
                .icon(IconName::Search),
            Self::Search(text) => CommandItem::new()
                .label(format!("Recent: {text}"))
                .icon(IconName::Search),
            Self::ScanLibrary => CommandItem::new()
                .label("/library scan")
                .icon(IconName::RefreshCw),
            Self::OpenExplorer => CommandItem::new()
                .label("/library explorer")
                .icon(IconName::FolderSync),
            Self::IncomingMagnet(_) => CommandItem::new()
                .label("Open magnet link")
                .icon(IconName::Search),
            Self::DropTorrent => CommandItem::new()
                .label("/droptorrent")
                .icon(IconName::Search),
            Self::CheckExtensionUpdates => CommandItem::new()
                .label("Check for extension updates")
                .icon(IconName::RefreshCw),
            Self::AddExtensionRepository => CommandItem::new()
                .label("Add extension repository…")
                .icon(IconName::Puzzle),
            Self::InstallExtensionFromUrl => CommandItem::new()
                .label("Install extension from URL…")
                .icon(IconName::Puzzle),
            Self::ExtensionPlayground => CommandItem::new()
                .label("Extension playground")
                .icon(IconName::Puzzle),
            Self::ExtensionDetail { name, .. } => {
                CommandItem::new().label(name).icon(IconName::Puzzle)
            }
        }
    }
}

/// The rows for the whole query: slash commands once it starts with `/`,
/// recent searches plus routes when it is empty, otherwise local matches
/// above remote results (#63).
fn entries_for(
    query: &str,
    local: &[MediaSummary],
    remote: Option<&[MediaSummary]>,
    history: &[String],
    extensions: &[ExtensionSummary],
) -> (Mode, Vec<Entry>) {
    let (mode, text) = Mode::parse(query);
    let rows = match mode {
        Mode::Navigate if query.starts_with('/') => {
            Mode::SLASH.into_iter().map(Entry::Mode).collect()
        }
        Mode::Navigate => history
            .iter()
            .cloned()
            .map(Entry::Search)
            .chain(ROUTES.into_iter().map(Entry::Route))
            .collect(),
        Mode::Library => vec![Entry::ScanLibrary, Entry::OpenExplorer],
        Mode::Magnet => {
            if text.trim_start().starts_with("magnet:?") {
                vec![Entry::IncomingMagnet(text.trim().to_owned())]
            } else {
                Vec::new()
            }
        }
        Mode::DropTorrent => vec![Entry::DropTorrent],
        Mode::Extensions => {
            let filter = text.trim().to_lowercase();
            let mut rows = Vec::new();
            let commands = [
                ("check for extension updates", Entry::CheckExtensionUpdates),
                ("add extension repository…", Entry::AddExtensionRepository),
                (
                    "install extension from url…",
                    Entry::InstallExtensionFromUrl,
                ),
                ("extension playground", Entry::ExtensionPlayground),
            ];
            for (label, entry) in commands {
                if filter.is_empty() || label.contains(&filter) {
                    rows.push(entry);
                }
            }
            for ext in extensions {
                if filter.is_empty()
                    || ext.name.to_lowercase().contains(&filter)
                    || ext.id.as_str().to_lowercase().contains(&filter)
                {
                    rows.push(Entry::ExtensionDetail {
                        id: ext.id.clone(),
                        name: ext.name.clone(),
                    });
                }
            }
            rows
        }
        Mode::Search | Mode::Anime => {
            let kinds = mode.kinds();
            let local: Vec<MediaSummary> = local
                .iter()
                .filter(|media| media.kind.is_some_and(|kind| kinds.contains(&kind)))
                .cloned()
                .collect();
            merge(
                local_matches(text, &local),
                remote.map(<[MediaSummary]>::to_vec),
            )
            .into_iter()
            .map(Entry::Media)
            .collect()
        }
    };
    (mode, rows)
}

/// Which history directions the router can restore. The shell supplies it
/// when it opens the palette.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NavigationHistory {
    /// Whether `GoBack` has a route to restore.
    pub(crate) can_back: bool,
    /// Whether `GoForward` has a route to redo.
    pub(crate) can_forward: bool,
}

/// The Back and Forward actions, when the router has history in that
/// direction. Only shown in Navigate mode with no slash command.
fn navigation(history: NavigationHistory) -> Vec<Entry> {
    let mut rows = Vec::new();
    if history.can_back {
        rows.push(Entry::GoBack);
    }
    if history.can_forward {
        rows.push(Entry::GoForward);
    }
    rows
}

/// What the palette asks its host to do.
#[derive(Debug, Clone)]
pub(crate) enum PaletteEvent {
    /// The user picked Back; the host restores the previous route.
    GoBack,
    /// The user picked Forward; the host redoes that route.
    GoForward,
    /// The user picked a route; the host navigates and closes the palette.
    Navigate(Route),
    /// The user picked `/library scan`; the host starts one scan.
    ScanLibrary,
    /// The user picked `/library explorer`; the host opens the sheet.
    OpenExplorer,
    /// The user confirmed a `magnet:` link in `/magnet` mode (#223).
    IncomingMagnet(String),
    /// The user picked `/droptorrent`; the host opens a `.torrent` picker (#223).
    DropTorrent,
    /// The user picked `Check for extension updates` (#315).
    CheckExtensionUpdates,
    /// The user picked `Add extension repository…` (#315).
    AddExtensionRepository,
    /// The user picked `Install extension from URL…` (#315).
    InstallExtensionFromUrl,
}

/// The palette's view, kept alive between openings by the shell.
///
/// `Command` has no delegate, so the rows are rebuilt from the query on
/// every render.
pub(crate) struct CommandPalette {
    state: Entity<CommandState>,
    /// Attached by the shell once startup has opened the database and built
    /// the shared AniList client.
    db: Option<Db>,
    gateway: Option<PlatformGateway>,
    anilist: Option<AniList>,
    extensions: Option<Entity<ExtensionsStore>>,
    /// Local platform entries of both kinds, loaded when the palette opens.
    local: Vec<MediaSummary>,
    /// Remote rows for the current query; `None` while offline or waiting.
    remote: Option<Vec<MediaSummary>>,
    /// The debounce wait and the search it starts. Replacing it cancels the
    /// older request, so at most one is in flight (#33).
    search: Option<Task<()>>,
    local_load: Option<Task<()>>,
    /// Recent searches, most recent first, for the empty-query mode.
    history: Vec<String>,
    /// Router history available when the palette opened, so stale entries
    /// are never shown.
    nav_history: NavigationHistory,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

impl CommandPalette {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        Self {
            state: cx.new(|cx| CommandState::new(window, cx)),
            db: None,
            gateway: None,
            anilist: None,
            extensions: None,
            local: Vec::new(),
            remote: None,
            search: None,
            local_load: None,
            history: Vec::new(),
            nav_history: NavigationHistory::default(),
        }
    }

    /// Updates the route history the Navigation group may offer. Called by
    /// the shell when it opens the palette, so the entries match that moment.
    pub(crate) fn set_history(&mut self, history: NavigationHistory, cx: &mut Context<'_, Self>) {
        if self.nav_history.can_back != history.can_back
            || self.nav_history.can_forward != history.can_forward
        {
            self.nav_history = history;
            cx.notify();
        }
    }

    /// Gives the palette its account-free list source and catalog client.
    pub(crate) fn attach_sources(&mut self, db: Db, anilist: AniList, gateway: PlatformGateway) {
        self.db = Some(db);
        self.anilist = Some(anilist);
        self.gateway = Some(gateway);
    }

    /// Gives the palette access to installed extensions for `/extensions` mode.
    pub(crate) fn attach_extensions(&mut self, store: Entity<ExtensionsStore>) {
        self.extensions = Some(store);
    }

    /// Opens in `mode`, replaces the query with `query`, focuses it (#223).
    pub(crate) fn open_mode_prefilled(
        &mut self,
        mode: Mode,
        query: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let _ = mode;
        self.state.update(cx, |state, cx| {
            state.set_query(query.into(), window, cx);
            state.focus(window, cx);
        });
        self.search = None;
        self.remote = None;
        self.start_local_load(cx);
        cx.notify();
    }

    /// Starts over in `mode` and focuses the query field.
    pub(crate) fn open(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.state.update(cx, |state, cx| {
            state.set_query(mode.prefix(), window, cx);
            state.focus(window, cx);
        });
        self.search = None;
        self.remote = None;
        self.start_local_load(cx);
        cx.notify();
    }

    /// Focuses the query field without replacing its text (#354).
    pub(crate) fn focus_query(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    /// Whether the query field itself has focus, so a shortcut only acts on
    /// the palette and never steals focus from another open dialog (#354).
    pub(crate) fn query_focused(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let handle = self.state.read(cx).focus_handle(cx);
        window.focused(cx).is_some_and(|focused| focused == handle)
    }

    /// Loads the Local platform's list entries through the bridge. AniList
    /// ids from db let them be de-duplicated against remote results.
    fn start_local_load(&mut self, cx: &mut Context<'_, Self>) {
        let (Some(db), Some(gateway)) = (self.db.clone(), self.gateway.clone()) else {
            return;
        };
        self.local_load = Some(cx.spawn(async move |palette, cx| {
            let load = cx.update(|cx| bridge::run(cx, local_anime(db, gateway)));
            let rows = load.await.unwrap_or_default();
            let _ = palette.update(cx, |palette, cx| {
                palette.local = rows;
                cx.notify();
            });
        }));
    }

    /// A query changed: drop the older search, keep the recent-query list,
    /// then wait out the debounce before asking AniList.
    fn query_changed(&mut self, cx: &mut Context<'_, Self>) {
        let query = self.state.read(cx).query(cx).to_string();
        let (mode, text) = Mode::parse(&query);
        let text = text.to_owned();
        self.search = None;
        self.remote = None;
        if matches!(mode, Mode::Navigate | Mode::Library | Mode::Extensions) || !needs_remote(&text)
        {
            cx.notify();
            return;
        }
        self.history = remember(&self.history, &query);
        let Some(anilist) = self.anilist.clone() else {
            cx.notify();
            return;
        };
        self.search = Some(cx.spawn(async move |palette, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let filters = SearchFilters {
                search: Some(text),
                kind: mode.kind(),
                ..SearchFilters::default()
            };
            let per_page = u32::try_from(MAX_RESULTS).unwrap_or(u32::MAX);
            let fetch = cx.update(|cx| {
                bridge::run(cx, async move {
                    anilist
                        .search(&filters, PageRequest::new(1, per_page))
                        .await
                })
            });
            // An error (including an unavailable AniList) leaves the local
            // matches as the only rows.
            let rows = fetch.await.ok().and_then(Result::ok).map(|page| page.media);
            let _ = palette.update(cx, |palette, cx| {
                palette.remote = rows;
                palette.search = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The query as typed.
    #[cfg(test)]
    pub(crate) fn query(&self, cx: &App) -> SharedString {
        self.state.read(cx).query(cx)
    }

    /// The mode the query selects.
    #[cfg(test)]
    pub(crate) fn mode(&self, cx: &App) -> Mode {
        Mode::parse(&self.query(cx)).0
    }

    fn confirm(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<'_, Self>) {
        match entry {
            Entry::GoBack => cx.emit(PaletteEvent::GoBack),
            Entry::GoForward => cx.emit(PaletteEvent::GoForward),
            Entry::Route(route) => cx.emit(PaletteEvent::Navigate(route)),
            Entry::Mode(mode) => self.open(mode, window, cx),
            // set_query fires the CommandState's on_query callback, which
            // already runs query_changed; calling it twice would start two
            // searches and write the recent-query list twice.
            Entry::Search(text) => {
                self.state
                    .update(cx, |state, cx| state.set_query(text, window, cx));
            }
            // A media row opens its Anime Entry page (#58).
            Entry::Media(media) => cx.emit(PaletteEvent::Navigate(Route::Entry {
                id: media.anilist_id,
                tab: None,
            })),
            Entry::ScanLibrary => cx.emit(PaletteEvent::ScanLibrary),
            Entry::OpenExplorer => cx.emit(PaletteEvent::OpenExplorer),
            Entry::IncomingMagnet(text) => cx.emit(PaletteEvent::IncomingMagnet(text)),
            Entry::DropTorrent => cx.emit(PaletteEvent::DropTorrent),
            Entry::CheckExtensionUpdates => cx.emit(PaletteEvent::CheckExtensionUpdates),
            Entry::AddExtensionRepository => cx.emit(PaletteEvent::AddExtensionRepository),
            Entry::InstallExtensionFromUrl => cx.emit(PaletteEvent::InstallExtensionFromUrl),
            Entry::ExtensionPlayground => cx.emit(PaletteEvent::Navigate(Route::Extensions {
                tab: Some(ExtensionsTab::Playground),
                extension: None,
            })),
            Entry::ExtensionDetail { id, .. } => {
                cx.emit(PaletteEvent::Navigate(Route::Extensions {
                    tab: None,
                    extension: Some(id),
                }));
            }
        }
    }

    /// Escape on a bare slash command, such as the `/search ` that `s`
    /// opens with, closes the palette instead of only clearing the query.
    ///
    /// It runs before the command list's own handler, which closes the
    /// dialog when the query is empty and clears it otherwise.
    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<'_, Self>) {
        let query = self.state.read(cx).query(cx);
        if let (Mode::Search | Mode::Anime | Mode::Library | Mode::Magnet | Mode::Extensions, "") =
            Mode::parse(&query)
        {
            self.state
                .update(cx, |state, cx| state.set_query("", window, cx));
        }
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let query = self.state.read(cx).query(cx);
        let extensions: Vec<ExtensionSummary> = self
            .extensions
            .as_ref()
            .map_or_else(Vec::new, |store| store.read(cx).installed().to_vec());
        let (mode, rows) = entries_for(
            &query,
            &self.local,
            self.remote.as_deref(),
            &self.history,
            &extensions,
        );
        let nav = if mode == Mode::Navigate && !query.starts_with('/') {
            navigation(self.nav_history)
        } else {
            Vec::new()
        };
        let on_query = cx.entity().downgrade();
        let on_confirm = cx.entity().downgrade();
        // The rows on screen, so a pick never lands in a newer query's list.
        // Ungrouped rows occupy section 0; the Navigation group is section 1.
        let picked_rows = rows.clone();
        let picked_nav = nav.clone();
        let mut command = Command::new(&self.state).bordered(false);
        if !nav.is_empty() {
            command = command.group(
                CommandGroup::new()
                    .label("Navigation")
                    .items(nav.into_iter().map(Entry::item)),
            );
        }
        div()
            .key_context(COMMAND_PALETTE)
            .capture_action(cx.listener(Self::cancel))
            .child(
                command
                    .items(rows.into_iter().map(Entry::item))
                    // Search modes get their rows already matched (#63).
                    .filterable(mode == Mode::Navigate)
                    .placeholder("Go to a page or action, or type / for search modes")
                    .empty(move |_, _, cx| empty_state(mode, cx))
                    .on_query(move |_, _, cx| {
                        if let Some(palette) = on_query.upgrade() {
                            palette.update(cx, CommandPalette::query_changed);
                        }
                    })
                    .on_confirm(move |index, window, cx| {
                        let entry = if index.section == 0 {
                            picked_rows.get(index.row)
                        } else {
                            picked_nav.get(index.row)
                        }
                        .cloned();
                        if let (Some(entry), Some(palette)) = (entry, on_confirm.upgrade()) {
                            palette.update(cx, |palette, cx| palette.confirm(entry, window, cx));
                        }
                    }),
            )
    }
}

fn empty_state(mode: Mode, cx: &App) -> impl IntoElement + use<> {
    let message = match mode {
        Mode::Navigate => "No page or mode matches",
        Mode::Search => "No local or AniList matches yet",
        Mode::Anime => "No anime matches yet",
        Mode::Library => "No library command matches",
        Mode::Magnet => "Paste a magnet: link",
        Mode::DropTorrent => "Open a .torrent file",
        Mode::Extensions => "No extension command or installed extension matches",
    };
    div()
        .id("palette-empty")
        .py_6()
        .text_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(message)
        .test_support()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::indexing_slicing,
        reason = "test harness indexes recorded bodies and known rows"
    )]

    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use axum::{Json, Router, extract::State, routing::post};
    use gpui_kit::{TestAppContext, WindowOptions, test::TestWindowExt};
    use serde_json::{Value, json};
    use tokio::{net::TcpListener, runtime::Builder};
    use ui_state::bridge;

    use super::*;

    #[derive(Clone)]
    struct MockState {
        count: Arc<AtomicUsize>,
        searches: Arc<Mutex<Vec<String>>>,
    }

    #[gpui_kit::test]
    fn navigate_mode_shows_a_navigation_group_for_available_history(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, palette) = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| CommandPalette::new(window, cx))
            })
            .unwrap()
        });
        palette.update(cx, |palette, cx| {
            palette.set_history(
                NavigationHistory {
                    can_back: true,
                    ..NavigationHistory::default()
                },
                cx,
            );
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let labels: Vec<String> = gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|snap| snap.label().map(ToString::to_string))
                .collect();
            assert!(
                labels.iter().any(|label| label == "Go back"),
                "Back is offered when history exists: {labels:?}"
            );
            assert!(
                !labels.iter().any(|label| label == "Go forward"),
                "Forward is hidden without redo history: {labels:?}"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn confirming_navigation_emits_back_and_forward(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let recorded = std::rc::Rc::clone(&events);
        let (window, palette) = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| CommandPalette::new(window, cx))
            })
            .unwrap()
        });
        cx.update(|cx| {
            cx.subscribe(&palette, move |_, event: &PaletteEvent, _| {
                recorded.borrow_mut().push(event.clone());
            })
            .detach();
        });
        cx.update_window(window, |_, window, cx| {
            palette.update(cx, |palette, cx| {
                palette.confirm(Entry::GoBack, window, cx);
                palette.confirm(Entry::GoForward, window, cx);
            });
        })
        .unwrap();

        let events = events.borrow();
        assert!(matches!(
            events.as_slice(),
            [PaletteEvent::GoBack, PaletteEvent::GoForward]
        ));
    }

    #[test]
    fn navigation_actions_follow_the_available_history() {
        let none = NavigationHistory::default();
        let back = NavigationHistory {
            can_back: true,
            ..none
        };
        let forward = NavigationHistory {
            can_forward: true,
            ..none
        };
        let both = NavigationHistory {
            can_back: true,
            can_forward: true,
        };
        assert!(navigation(none).is_empty());
        assert!(matches!(navigation(back).as_slice(), [Entry::GoBack]));
        assert!(matches!(
            navigation(forward).as_slice(),
            [Entry::GoForward]
        ));
        assert!(matches!(
            navigation(both).as_slice(),
            [Entry::GoBack, Entry::GoForward]
        ));
    }

    #[test]
    fn search_modes_are_anime_only() {
        assert_eq!(Mode::Search.kinds(), &[MediaKind::Anime]);
        assert_eq!(Mode::Search.kind(), Some(MediaKind::Anime));
        assert_eq!(Mode::Anime.kind(), Some(MediaKind::Anime));
        assert_eq!(
            Mode::SLASH,
            [
                Mode::Search,
                Mode::Anime,
                Mode::Library,
                Mode::Magnet,
                Mode::DropTorrent,
                Mode::Extensions,
            ],
            "manga stays hidden; library, magnet, droptorrent and extensions commands follow"
        );
    }

    #[test]
    fn a_plain_query_searches_anime_by_default() {
        assert_eq!(Mode::parse("frieren"), (Mode::Anime, "frieren"));
    }

    #[test]
    fn an_explicit_anime_prefix_keeps_the_text() {
        assert_eq!(Mode::parse("/anime naruto"), (Mode::Anime, "naruto"));
    }

    #[test]
    fn the_anime_prefix_is_case_insensitive_and_tolerates_extra_spaces() {
        assert_eq!(Mode::parse("/ANIME   Frieren"), (Mode::Anime, "Frieren"));
        assert_eq!(Mode::parse("/Anime naruto"), (Mode::Anime, "naruto"));
        assert_eq!(Mode::parse("  /anime   naruto  "), (Mode::Anime, "naruto"));
    }

    #[test]
    fn an_unrelated_prefix_is_not_an_anime_search() {
        assert_eq!(Mode::parse("/torrent abc").0, Mode::Navigate);
        assert_eq!(Mode::parse("/manga").0, Mode::Navigate);
    }

    #[test]
    fn a_plain_query_and_the_anime_prefix_return_the_same_rows() {
        let local = [
            local_summary(MediaKind::Anime, &[domain::ExternalId::AniList(1)]),
            local_summary(MediaKind::Anime, &[domain::ExternalId::AniList(2)]),
        ];
        let (plain_mode, plain) = entries_for("frieren", &local, None, &[], &[]);
        let (prefixed_mode, prefixed) = entries_for("/anime frieren", &local, None, &[], &[]);
        assert_eq!(plain_mode, Mode::Anime);
        assert_eq!(prefixed_mode, Mode::Anime);
        let ids = |rows: Vec<Entry>| {
            rows.into_iter()
                .filter_map(|row| match row {
                    Entry::Media(media) => Some(media.anilist_id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let plain_ids = ids(plain);
        let prefixed_ids = ids(prefixed);
        assert_eq!(
            plain_ids, prefixed_ids,
            "plain text and the prefix search the same media"
        );
        assert!(!prefixed_ids.is_empty(), "the fixture has matching rows");
    }

    #[tokio::test]
    async fn local_rows_are_anime_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("autumn.db")).await.unwrap();
        for (kind, anilist_id) in [(MediaKind::Anime, 1), (MediaKind::Manga, 2)] {
            let minted = db
                .media()
                .find_or_mint(kind, &[domain::ExternalId::AniList(anilist_id)])
                .await
                .unwrap();
            db.local_list()
                .save(&crate::lists_source::tests::entry(
                    minted.media,
                    ListStatus::Current,
                    0,
                ))
                .await
                .unwrap();
        }

        let rows = local_anime(db.clone(), PlatformGateway::local(db)).await;

        let ids: Vec<u32> = rows.iter().map(|row| row.anilist_id).collect();
        assert_eq!(ids, [1], "only the anime entry is a palette row");
    }

    #[gpui_kit::test]
    async fn a_newer_query_cancels_the_older_request(cx: &mut TestAppContext) {
        let state = MockState {
            count: Arc::new(AtomicUsize::new(0)),
            searches: Arc::new(Mutex::new(Vec::new())),
        };
        let app = Router::new()
            .route(
                "/",
                post(
                    move |State(state): State<MockState>, Json(body): Json<Value>| async move {
                        state.count.fetch_add(1, Ordering::SeqCst);
                        state.searches.lock().unwrap().push(
                            body["variables"]["search"]
                                .as_str()
                                .unwrap_or_default()
                                .to_owned(),
                        );
                        Json(json!({"data": {"Page": {"pageInfo": {"hasNextPage": false}, "media": []}}}))
                    },
                ),
            )
            .with_state(state.clone());
        let runtime = Builder::new_multi_thread()
            .enable_all()
            .worker_threads(1)
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));
        let (window, palette) = cx.update(|cx| {
            gpui_kit::init(cx);
            ui_theme::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| CommandPalette::new(window, cx))
            })
            .unwrap()
        });
        let http = net::Client::new().unwrap();
        palette.update(cx, |palette, _| {
            palette.anilist = Some(AniList::with_endpoint(http, format!("http://{address}/")));
        });

        // Two keystroke pauses in quick succession: the first wait must be
        // dropped, so only the last query reaches AniList.
        for text in ["/anime ab", "/anime abc"] {
            cx.update_window(window, |_, window, cx| {
                palette.update(cx, |palette, cx| {
                    palette
                        .state
                        .update(cx, |state, cx| state.set_query(text, window, cx));
                    palette.query_changed(cx);
                });
            })
            .unwrap();
        }
        // The timer runs on the background executor, so let real time pass
        // before draining the foreground tasks.
        tokio::time::sleep(DEBOUNCE / 2).await;
        cx.run_until_parked();
        assert_eq!(
            state.count.load(Ordering::SeqCst),
            0,
            "no request before the debounce elapses"
        );
        tokio::time::sleep(DEBOUNCE * 2).await;
        cx.run_until_parked();

        assert_eq!(
            state.count.load(Ordering::SeqCst),
            1,
            "one request per pause"
        );
        assert_eq!(*state.searches.lock().unwrap(), ["abc"]);
    }
}
