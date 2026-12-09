//! The Anime Entry route (#58): the hero header with the artwork and the
//! short synopsis, the metadata strip, the local list editor, Characters & VA,
//! Relations/Recommendations carousels and the Local library episode list.

use std::rc::Rc;

use domain::FuzzyDate;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, Subscription, TestSupportExt, Window,
    assets::IconName,
    component::{
        ActiveTheme, Sizable as _,
        button::{Button, ButtonVariants as _},
        carousel::CarouselState,
        input::InputState,
        label::Label,
        popover::Popover,
        tab::{Tab, TabBar},
    },
    div, px,
};
use metadata::{Character, MediaSummary};
use ui_components::{
    CarouselWheel, LruImageCache, MediaCard, MediaCardView, MediaCarousel, MediaFormat,
    fetch_status::{FetchError, error_card, fetch_loader},
    hero::{HeroBannerData, hero_banner},
};
use ui_state::{
    EntryLibraryStore, EntryTab, ExtensionsTab, PlaybackStore, Route,
    actions::OpenLibraryExplorer,
    entry_store::{EntryDraft, EntryState, EntryStore},
    missing_label,
};

use crate::{
    entry_library::{PlayLabels, play, render as library_tab},
    entry_torrent::render as torrents_tab,
    shell::AppShell,
};

/// The Entry editor's local UI state: the notes input and the Entry it was
/// last loaded for.
pub(crate) struct EntryEditor {
    notes: Entity<InputState>,
    /// Paging state for the two carousels, owned here so it survives redraws.
    relations: Entity<CarouselState>,
    recommendations: Entity<CarouselState>,
    relations_wheel: CarouselWheel,
    recommendations_wheel: CarouselWheel,
    synced_for: Option<u32>,
}

impl EntryEditor {
    /// Creates the editor's notes input.
    pub(crate) fn new(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let notes = cx.new(|cx| InputState::new(window, cx).placeholder("Notes"));
        let relations = cx.new(|_| CarouselState::new(0));
        let recommendations = cx.new(|_| CarouselState::new(0));
        cx.new(|_| Self {
            notes,
            relations,
            recommendations,
            relations_wheel: CarouselWheel::default(),
            recommendations_wheel: CarouselWheel::default(),
            synced_for: None,
        })
    }

    /// The value currently in the notes input.
    fn notes(&self, cx: &App) -> String {
        self.notes.read(cx).value().to_string()
    }

    /// Loads the draft's notes into the input and sizes the carousels once
    /// per opened Entry, so a render caused by another field edit never
    /// overwrites what the user typed or resets a carousel's page.
    fn sync(
        &mut self,
        id: u32,
        notes: &str,
        relations: usize,
        recommendations: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.synced_for == Some(id) {
            return;
        }
        self.synced_for = Some(id);
        self.notes.update(cx, |input, cx| {
            input.set_value(notes.to_owned(), window, cx);
        });
        self.relations
            .update(cx, |state, cx| state.set_item_count(relations, cx));
        self.recommendations
            .update(cx, |state, cx| state.set_item_count(recommendations, cx));
    }
}

/// Loads the editor's notes and the carousels' item counts whenever the store
/// finishes opening an Entry. `render` stays pure: the only entity writes are
/// here, in a notification callback that also has a `Window` for the input.
pub(crate) fn observe(
    store: &Entity<EntryStore>,
    editor: &Entity<EntryEditor>,
    window: &mut Window,
    cx: &mut Context<'_, AppShell>,
) -> Subscription {
    let editor = editor.clone();
    cx.observe_in(store, window, move |_, store, window, cx| {
        let ready = match store.read(cx).state() {
            EntryState::Ready { detail, draft, .. } => (
                detail.summary.anilist_id,
                draft.notes.clone(),
                detail.relations.len(),
                detail.recommendations.len(),
            ),
            EntryState::Loading => {
                // A reopened Entry loads the stored notes again, dropping
                // text typed but never saved.
                editor.update(cx, |editor, _| editor.synced_for = None);
                return;
            }
            EntryState::Failed(_) => return,
        };
        let (id, notes, relations, recommendations) = ready;
        editor.update(cx, |editor, cx| {
            editor.sync(id, &notes, relations, recommendations, window, cx);
        });
    })
}

/// The shell's entities the Entry route draws from.
pub(crate) struct EntryScreen<'a> {
    /// The detail, list entry and editor draft.
    pub(crate) store: &'a Entity<EntryStore>,
    /// The editor's notes input and carousel state.
    pub(crate) editor: &'a Entity<EntryEditor>,
    /// The Library tab's files and selection.
    pub(crate) library: &'a Entity<EntryLibraryStore>,
    /// Where the Library tab sends play requests.
    pub(crate) playback: &'a Entity<PlaybackStore>,
    /// The Torrents tab's store (#220).
    pub(crate) torrents: &'a Entity<ui_state::EntryTorrentStore>,
    /// The bounded cache for the banner, carousels and thumbnails.
    pub(crate) cache: &'a Entity<LruImageCache>,
    /// Installed extensions, so stream actions exist only with a source.
    pub(crate) extensions: &'a Entity<ui_state::ExtensionsStore>,
    /// Whether the "no sources yet" prompt was dismissed (#357).
    pub(crate) source_prompt_dismissed: bool,
}

/// Renders the Entry route from the store's current state.
pub(crate) fn render(
    screen: &EntryScreen<'_>,
    id: u32,
    tab: Option<EntryTab>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let entry_store = screen.store;
    let state = entry_store.read(cx).state().clone();
    let save_error = entry_store.read(cx).save_error().map(str::to_owned);
    match state {
        EntryState::Loading => div().child(fetch_loader()).into_any_element(),
        EntryState::Failed(message) => {
            let store = entry_store.clone();
            div()
                .px_8()
                .child(error_card(
                    "entry-error",
                    FetchError::Request(&message),
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                        store.update(cx, |store, cx| store.open(id, cx));
                    },
                ))
                .into_any_element()
        }
        EntryState::Ready {
            detail,
            entry,
            draft,
        } => render_ready(
            screen,
            id,
            tab,
            &detail,
            if entry.is_some() {
                "On your Local list"
            } else {
                "Not on your Local list yet"
            },
            &draft,
            save_error.as_deref(),
            cx,
        )
        .into_any_element(),
    }
}

/// The open Entry: hero, info box, poster, carousels and list editor.
#[expect(
    clippy::too_many_arguments,
    reason = "the route view hands the shell's collaborators to one renderer"
)]
fn render_ready(
    screen: &EntryScreen<'_>,
    id: u32,
    tab: Option<EntryTab>,
    detail: &metadata::MediaDetail,
    list_label: &str,
    draft: &EntryDraft,
    save_error: Option<&str>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let (entry_store, editor, cache) = (screen.store, screen.editor, screen.cache);
    let relations = detail
        .relations
        .iter()
        .map(|relation| &relation.media)
        .collect::<Vec<_>>();
    let recommendations = detail.recommendations.iter().collect::<Vec<_>>();
    let colors = cx.theme().colors;
    let summary = &detail.summary;
    let title = title_of(summary).to_owned();
    let hero = hero(screen, detail, cx);
    let info = info_box(
        summary,
        list_label,
        &detail.studios,
        detail.duration,
        colors.background,
        colors.muted_foreground,
    );
    let card = MediaCard::new(
        MediaCardView {
            poster: summary
                .poster
                .clone()
                .map(|url| gpui_kit::Resource::Uri(url.into())),
            title: title.clone().into(),
            format: card_format(summary.format.clone()),
            score: draft.score.to_point_10_decimal(),
            progress: draft.progress,
            total: summary.episodes.or(summary.chapters),
            detail: title.into(),
        },
        format!("entry-card-{id}"),
    );
    let labels = PlayLabels {
        title: title_of(summary).to_owned(),
        poster: summary.poster.clone(),
    };
    let has_files = screen.library.read(cx).has_files();
    let torrents_enabled = screen.torrents.read(cx).torrents_enabled();
    let has_extension = screen
        .extensions
        .read(cx)
        .installed()
        .iter()
        .any(|row| row.enabled);
    let source_prompt_dismissed = screen.source_prompt_dismissed;
    let no_sources = !has_files && !has_extension && !source_prompt_dismissed;
    // The tab bar rules (#182 Q1); the default tab is unchanged.
    let tab = EntryTab::resolve(tab, has_files, torrents_enabled);
    let page = div()
        .flex()
        .flex_col()
        .gap_6()
        .p_6()
        .child(hero)
        .child(actions_bar(screen, &labels, cx))
        .children(no_sources.then(|| source_empty_state(cx)))
        .child(tab_bar(tab, has_files, torrents_enabled, cx));
    if tab == EntryTab::Library {
        return page
            .child(library_tab(
                screen,
                &labels,
                missing_banner(screen, summary, cx),
                cx,
            ))
            .into_any_element();
    }
    if tab == EntryTab::Torrents {
        return page
            .child(torrents_tab(screen, &labels, id, cx))
            .into_any_element();
    }
    let [relations_carousel, recommendations_carousel] =
        carousels(&relations, &recommendations, editor, cache, cx);
    page.child(info)
        .children((!detail.characters.is_empty()).then(|| characters_section(&detail.characters)))
        .child(div().flex().gap_6().child(card))
        .child(carousel_section("Relations", relations_carousel))
        .child(carousel_section(
            "Recommendations",
            recommendations_carousel,
        ))
        .children(save_error.map(|message| {
            let store = entry_store.clone();
            div().px_1().child(error_card(
                "entry-save-error",
                FetchError::Request(message),
                move |_, _, cx: &mut App| {
                    store.update(cx, EntryStore::save);
                },
            ))
        }))
        .into_any_element()
}

/// The banner with the synopsis and the Save button.
fn hero(
    screen: &EntryScreen<'_>,
    detail: &metadata::MediaDetail,
    cx: &mut Context<'_, AppShell>,
) -> AnyElement {
    let colors = cx.theme().colors;
    let store = screen.store.clone();
    let editor = screen.editor.clone();
    let save = Button::new("entry-save")
        .label("Save to Local list")
        .on_click(move |_, _, cx| {
            store.update(cx, |store, cx| {
                if let Some(draft) = store.draft_mut() {
                    draft.notes = editor.read(cx).notes(cx);
                }
                cx.notify();
            });
            store.update(cx, EntryStore::save);
        });
    let labels = PlayLabels {
        title: title_of(&detail.summary).to_owned(),
        poster: detail.summary.poster.clone(),
    };
    let actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(save)
        .children(
            screen
                .library
                .read(cx)
                .has_files()
                .then(|| local_files_popover(screen, &labels, cx)),
        );
    hero_banner(
        "entry-hero",
        HeroBannerData {
            title: title_of(&detail.summary).to_owned().into(),
            synopsis: detail.description.clone().unwrap_or_default().into(),
            banner: detail.summary.banner.clone(),
            poster: detail.summary.poster.clone(),
        },
        screen.cache,
        colors.accent,
        colors.background,
        actions,
    )
    .into_any_element()
}

/// A compact header icon that opens the local files of the open anime (#365).
/// `Popover` handles Escape and outside clicks.
fn local_files_popover(
    screen: &EntryScreen<'_>,
    labels: &PlayLabels,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let library = screen.library.clone();
    let playback = screen.playback.clone();
    let labels = labels.clone();
    let muted = cx.theme().colors.muted_foreground;
    Popover::new("entry-local-files-popover")
        .trigger(
            Button::new("entry-local-list-icon")
                .icon(IconName::Folder)
                .label("Local files")
                .small(),
        )
        .content(move |_, _, cx| {
            let episodes = library.read(cx).all_episodes();
            if episodes.is_empty() {
                return div()
                    .id("entry-local-empty")
                    .test_support()
                    .p_4()
                    .child(Label::new("No local files match this anime yet."))
                    .into_any_element();
            }
            let mut list = div()
                .id("entry-local-popup")
                .test_support()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .max_w(px(460.));
            for episode in episodes {
                let play_library = library.clone();
                let play_playback = playback.clone();
                let play_episode = episode.clone();
                let play_labels = labels.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!(
                            "entry-local-row-{}",
                            episode.path.display()
                        )))
                        .test_support()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Label::new(format!("Episode {}", episode.number)).text_sm())
                        .child(Label::new(episode.title).text_xs().text_color(muted))
                        .child(
                            Label::new(episode.group.unwrap_or_else(|| "Unknown group".to_owned()))
                                .text_xs()
                                .text_color(muted),
                        )
                        .child(Label::new(file_size_label(episode.size)).text_xs())
                        .child(
                            Button::new(format!("entry-local-play-{}", episode.path.display()))
                                .label("Play")
                                .on_click(move |_, _, cx| {
                                    play(
                                        &play_library,
                                        &play_playback,
                                        &play_episode,
                                        &play_labels,
                                        cx,
                                    );
                                }),
                        ),
                );
            }
            list.into_any_element()
        })
}

/// A decimal byte size, as the Library tab shows it.
fn file_size_label(bytes: i64) -> String {
    const UNITS: [(i64, &str); 3] = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1_000, "KB")];
    for (unit, name) in UNITS {
        if bytes >= unit {
            let tenths = bytes.saturating_mul(10) / unit;
            return format!("{}.{} {name}", tenths / 10, tenths % 10);
        }
    }
    format!("{bytes} bytes")
}

/// The missing-episodes text, from AniList's status and episode count and
/// `AniZip`'s air dates.
fn missing_banner(
    screen: &EntryScreen<'_>,
    summary: &MediaSummary,
    cx: &mut Context<'_, AppShell>,
) -> Option<String> {
    let today = today();
    let iso = match (today.year(), today.month(), today.day()) {
        (Some(year), Some(month), Some(day)) => format!("{year:04}-{month:02}-{day:02}"),
        _ => return None,
    };
    let missing = screen
        .library
        .read(cx)
        .missing(summary.status.as_ref(), summary.episodes, &iso);
    missing_label(&missing)
}

/// The empty state shown when neither local files nor an extension can
/// provide a source. Both actions stay visible and optional (#357).
fn source_empty_state(cx: &mut Context<'_, AppShell>) -> impl IntoElement {
    let colors = cx.theme().colors;
    let add_shell = cx.entity().downgrade();
    let skip_shell = cx.entity().downgrade();
    div()
        .id("entry-no-sources")
        .test_support()
        .flex()
        .flex_col()
        .gap_3()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .p_4()
        .child(Label::new("No sources yet"))
        .child(
            Label::new(
                "Title and artwork come from AniList. Add an extension repository to stream torrent, debrid or online sources, or skip — extensions are optional.",
            )
            .text_color(colors.muted_foreground),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("entry-add-repository")
                        .label("Add repository")
                        .on_click(move |_, _, cx| {
                            let _ = add_shell.update(cx, |shell, cx| {
                                shell.navigate(
                                    Route::Extensions {
                                        tab: Some(ExtensionsTab::Repositories),
                                        extension: None,
                                    },
                                    cx,
                                );
                            });
                        }),
                )
                .child(
                    Button::new("entry-skip-sources").label("Skip")
                        .on_click(move |_, _, cx| {
                            let _ = skip_shell.update(cx, |shell, cx| {
                                shell.source_prompt_dismissed = true;
                                cx.notify();
                            });
                        }),
                ),
        )
}

/// Play next, Open local folder and Browse library files.
fn actions_bar(
    screen: &EntryScreen<'_>,
    labels: &PlayLabels,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let has_extension = screen
        .extensions
        .read(cx)
        .installed()
        .iter()
        .any(|row| row.enabled);
    let library = screen.library.read(cx);
    let next = library.next_episode().cloned();
    let folder = library.folder();
    let play_next = next.map(|episode| {
        let label = if episode.progress.is_some() {
            format!("Resume episode {}", episode.number)
        } else {
            format!("Play episode {}", episode.number)
        };
        let (library, playback) = (screen.library.clone(), screen.playback.clone());
        let labels = labels.clone();
        Button::new("entry-play-next")
            .primary()
            .label(label)
            .on_click(move |_, _, cx| play(&library, &playback, &episode, &labels, cx))
    });
    let open_folder = folder.map(|folder| {
        Button::new("entry-open-folder")
            .label("Open local folder")
            .on_click(move |_, _, cx| cx.open_with_system(&folder))
    });
    // No stream button without an installed extension: no source can
    // actually produce a stream yet (#357).
    let next_streamable = if has_extension {
        screen.torrents.read(cx).next_streamable().cloned()
    } else {
        None
    };
    let stream_episode = next_streamable.map(|episode| {
        let number = episode.number;
        let torrents = screen.torrents.clone();
        Button::new("entry-stream-episode")
            .primary()
            .label(format!("Stream episode {number}"))
            .on_click(move |_, _, cx| torrents.update(cx, |store, cx| store.stream(number, cx)))
    });
    div()
        .flex()
        .justify_end()
        .gap_2()
        .children(stream_episode)
        .children(play_next)
        .children(open_folder)
        .child(
            Button::new("entry-library-explorer")
                .label("Browse library files")
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(OpenLibraryExplorer), cx);
                }),
        )
}

/// `Overview · Library (only with files) · Torrents` (#182 Q1).
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "two independent tab conditions"
)]
fn tab_bar(
    tab: EntryTab,
    has_files: bool,
    torrents_enabled: bool,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let tabs = EntryTab::visible(has_files, torrents_enabled);
    let selected = tabs
        .iter()
        .position(|candidate| *candidate == tab)
        .unwrap_or(0);
    let mut bar = TabBar::new("entry-tabs")
        .underline()
        .selected_index(selected);
    for candidate in &tabs {
        let (id, label) = match candidate {
            EntryTab::Overview => ("entry-tab-overview", "Overview"),
            EntryTab::Library => ("entry-tab-library", "Library"),
            EntryTab::Torrents => ("entry-tab-torrents", "Torrents"),
        };
        bar = bar.child(Tab::new().child(div().id(id).test_support().child(label)));
    }
    bar.on_click(cx.listener(move |shell, index: &usize, _, cx| {
        if let Some(&tab) = tabs.get(*index) {
            shell.select_entry_tab(tab, cx);
        }
    }))
}

/// The Relations and Recommendations carousels. Clicking a card opens that
/// media's Entry, using the AniList id carried by its card view model.
fn carousels(
    relations: &[&MediaSummary],
    recommendations: &[&MediaSummary],
    editor: &Entity<EntryEditor>,
    cache: &Entity<LruImageCache>,
    cx: &mut Context<'_, AppShell>,
) -> [MediaCarousel; 2] {
    let relation_ids = relations.iter().map(|media| media.anilist_id).collect();
    let recommendation_ids = recommendations
        .iter()
        .map(|media| media.anilist_id)
        .collect();
    [
        MediaCarousel::new(
            "entry-relations",
            editor.read(cx).relations.clone(),
            card_views(relations),
            cache.clone(),
            editor.read(cx).relations_wheel.clone(),
        )
        .on_open(open_entry(relation_ids, cx)),
        MediaCarousel::new(
            "entry-recommendations",
            editor.read(cx).recommendations.clone(),
            card_views(recommendations),
            cache.clone(),
            editor.read(cx).recommendations_wheel.clone(),
        )
        .on_open(open_entry(recommendation_ids, cx)),
    ]
}

/// The metadata strip under the hero: format, episode count, season/year,
/// runtime, status, studios, mean score and the Local list label.
fn info_box(
    summary: &MediaSummary,
    list_label: &str,
    studios: &[String],
    duration: Option<u32>,
    surface: Hsla,
    muted: Hsla,
) -> impl IntoElement {
    let mut chips = vec![summary.format.as_ref().map_or_else(
        || "Format unknown".to_owned(),
        |format| format!("{format:?}"),
    )];
    if let Some(episodes) = summary.episodes {
        chips.push(format!("{episodes} episodes"));
    }
    if let Some(season) = &summary.season {
        chips.push(format!(
            "{season:?} {}",
            summary
                .season_year
                .map_or_else(|| "?".to_owned(), |year| year.to_string())
        ));
    }
    if let Some(duration) = duration {
        chips.push(format!("{duration}m"));
    }
    if let Some(status) = &summary.status {
        chips.push(media_status_label(status).to_owned());
    }
    chips.extend(studios.iter().cloned());
    if let Some(score) = summary.mean_score {
        chips.push(format!("{:.1}", f32::from(score) / 10.0));
    }
    chips.push(list_label.to_owned());
    div()
        .id("entry-info")
        .test_support()
        .flex()
        .flex_wrap()
        .gap_2()
        .children(chips.into_iter().map(|chip| {
            div()
                .rounded_full()
                .bg(surface)
                .px_3()
                .py_1()
                .child(Label::new(chip).text_sm().text_color(muted))
        }))
}

/// A readable label for a media's release status.
fn media_status_label(status: &metadata::MediaStatus) -> &'static str {
    match status {
        metadata::MediaStatus::Finished => "Finished",
        metadata::MediaStatus::Releasing => "Airing",
        metadata::MediaStatus::NotYetReleased => "Not yet released",
        metadata::MediaStatus::Cancelled => "Cancelled",
        metadata::MediaStatus::Hiatus => "Hiatus",
        _ => "Unknown",
    }
}

/// A titled carousel row.
fn carousel_section(title: &'static str, carousel: MediaCarousel) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            Label::new(title)
                .id(format!("entry-{title}-label"))
                .text_lg(),
        )
        .child(carousel)
}

/// Opens the Entry of the media at a carousel card's index.
fn open_entry(
    ids: Vec<u32>,
    cx: &mut Context<'_, AppShell>,
) -> impl Fn(usize, &mut Window, &mut App) + 'static {
    let shell = cx.entity().downgrade();
    move |index, _, cx| {
        if let Some(id) = ids.get(index).copied() {
            let _ = shell.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id, tab: None }, cx);
            });
        }
    }
}

/// The main cast and their Japanese voice actors, as listed by AniList.
fn characters_section(characters: &[Character]) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            Label::new("Characters & VA")
                .id("entry-characters-label")
                .text_lg(),
        )
        .children(characters.iter().map(|character| {
            let name = character
                .name
                .clone()
                .unwrap_or_else(|| "Unknown character".to_owned());
            let actors = character
                .voice_actors
                .iter()
                .filter_map(|actor| actor.name.as_deref())
                .collect::<Vec<_>>()
                .join(", ");
            let line = if actors.is_empty() {
                name
            } else {
                format!("{name} — {actors}")
            };
            Label::new(line)
                .id(format!("entry-character-{}", character.anilist_id))
                .text_sm()
        }))
}

/// Cards for the related and recommended media.
fn card_views(items: &[&MediaSummary]) -> Rc<[MediaCardView]> {
    items
        .iter()
        .map(|item| MediaCardView {
            poster: item
                .poster
                .clone()
                .map(|url| gpui_kit::Resource::Uri(url.into())),
            title: title_of(item).into(),
            format: card_format(item.format.clone()),
            score: item.mean_score.map(|score| f32::from(score) / 10.0),
            progress: 0,
            total: item.episodes.or(item.chapters),
            detail: format!(
                "{} · {}",
                title_of(item),
                item.format.as_ref().map_or_else(
                    || "Unknown format".to_owned(),
                    |format| format!("{format:?}"),
                )
            )
            .into(),
        })
        .collect()
}

fn title_of(summary: &MediaSummary) -> &str {
    summary
        .title
        .english
        .as_deref()
        .or(summary.title.romaji.as_deref())
        .or(summary.title.native.as_deref())
        .unwrap_or("Untitled")
}

fn card_format(format: Option<metadata::MediaFormat>) -> Option<MediaFormat> {
    format.map(|format| match format {
        metadata::MediaFormat::Manga
        | metadata::MediaFormat::Novel
        | metadata::MediaFormat::OneShot => MediaFormat::Manga,
        _ => MediaFormat::Anime,
    })
}

/// Today as `YYYY-MM-DD` in UTC.
pub(crate) fn iso_today() -> String {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    format!(
        "{:04}-{:02}-{:02}",
        now.year(),
        u8::from(now.month()),
        now.day()
    )
}

/// Today's date in the user's local time. AniList accepts a partial date, but
/// a full one is what the Today shortcut means here.
fn today() -> FuzzyDate {
    // The local UTC offset can be indeterminate; UTC is still a full date.
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let Ok(year) = u16::try_from(now.year()) else {
        return FuzzyDate::UNKNOWN;
    };
    FuzzyDate::new(Some(year), Some(u8::from(now.month())), Some(now.day()))
        .unwrap_or(FuzzyDate::UNKNOWN)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::clone_on_ref_ptr,
        reason = "the screen test keeps a concrete handle to the canned fake"
    )]
    #![expect(
        clippy::indexing_slicing,
        reason = "the screen test checks the one recorded save"
    )]

    use std::{rc::Rc, sync::Arc, time::Duration};

    use domain::{ExtensionId, FuzzyDate, ListStatus, MediaKind};
    use gpui_kit::{
        App, AppContext, Bounds, Task, TestAppContext, WindowBounds, WindowOptions,
        base::Root,
        point, px, size,
        test::{TestEventExt, TestWindowExt},
    };
    use metadata::{MediaDetail, MediaSummary, MediaTitle, Relation};
    use tokio::runtime::Builder;
    use ui_state::{
        EntryTab, ExtensionSummary, Route,
        bridge::{self, BridgeError},
        entry_store::EntryStore,
        home_store::HomeStore,
        test_support::{
            CannedServices, EntryLibraryCommand, EntryLibraryServices, PlaybackCall,
            PlaybackServices, library_file, pending_services,
        },
    };

    use crate::{
        discover::DiscoverUpdate,
        shell::{AppShell, RailPrefs},
    };

    use super::today;

    fn format_fuzzy_date(date: domain::FuzzyDate) -> String {
        match (date.year(), date.month(), date.day()) {
            (Some(year), Some(month), Some(day)) => format!("{year:04}-{month:02}-{day:02}"),
            (Some(year), Some(month), None) => format!("{year:04}-{month:02}"),
            (Some(year), None, None) => format!("{year:04}"),
            _ => "–".to_owned(),
        }
    }

    #[test]
    fn a_fuzzy_date_shows_only_its_known_parts() {
        let full = domain::FuzzyDate::new(Some(2024), Some(3), Some(9));
        let month = domain::FuzzyDate::new(Some(2024), Some(3), None);
        let year = domain::FuzzyDate::new(Some(2024), None, None);
        assert_eq!(format_fuzzy_date(full.expect("a valid date")), "2024-03-09");
        assert_eq!(format_fuzzy_date(month.expect("a valid date")), "2024-03");
        assert_eq!(format_fuzzy_date(year.expect("a valid date")), "2024");
        assert_eq!(format_fuzzy_date(domain::FuzzyDate::UNKNOWN), "–");
    }

    #[test]
    fn today_is_a_full_valid_date() {
        let date = today();
        assert!(date.year().is_some_and(|year| year >= 2026));
        assert!(date.month().is_some_and(|month| (1..=12).contains(&month)));
        assert!(date.day().is_some_and(|day| (1..=31).contains(&day)));
    }

    fn summary(id: u32, title: &str) -> MediaSummary {
        MediaSummary {
            anilist_id: id,
            mal_id: None,
            kind: Some(MediaKind::Anime),
            title: MediaTitle {
                romaji: Some(title.to_owned()),
                ..MediaTitle::default()
            },
            poster: None,
            banner: None,
            format: None,
            status: None,
            season: None,
            season_year: None,
            episodes: Some(12),
            chapters: None,
            mean_score: None,
            genres: Vec::new(),
            is_adult: false,
        }
    }

    fn detail() -> MediaDetail {
        MediaDetail {
            summary: summary(100, "An Entry"),
            description: Some("A synopsis.".to_owned()),
            start_date: FuzzyDate::UNKNOWN,
            end_date: FuzzyDate::UNKNOWN,
            duration: None,
            studios: Vec::new(),
            popularity: None,
            characters: Vec::new(),
            relations: vec![Relation {
                relation: None,
                media: summary(200, "A Relation"),
            }],
            recommendations: vec![summary(300, "A Recommendation")],
        }
    }

    #[gpui_kit::test]
    #[expect(
        clippy::too_many_lines,
        reason = "one screen test covers rendering, saving and carousel navigation"
    )]
    async fn the_entry_screen_renders_saves_and_opens_a_related_entry(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let services = Arc::new(CannedServices::new(detail()));
        let (window, view) = cx
            .update(|cx| {
                gpui_kit::init(cx);
                ui_theme::init(cx);
                cx.set_reduce_motion(true);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1280.), px(2200.)),
                    })),
                    ..WindowOptions::default()
                };
                gpui_kit::open_window(options, cx, |window, cx| {
                    let entry_store = cx.new(|_| EntryStore::new(services.clone()));
                    let home_store = cx.new(|_| HomeStore::new(services.clone()));
                    cx.new(|cx| {
                        AppShell::new(
                            RailPrefs::default(),
                            settings::PlaybackSettings::default(),
                            crate::shell::PlaybackServices::inert(),
                            settings::NetworkSettings::default(),
                            crate::shell::NetworkServices::inert(),
                            settings::LibrarySettings::default(),
                            crate::shell::LibraryServices::inert(),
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
                            cx.new(|_| ui_state::fetch_status::FetchStatus::default()),
                            cx.new(|_| ui_state::account::AccountStore::default()),
                            "https://example.test/login".to_owned(),
                            |_, _| Task::ready(()),
                            |_, _| Task::ready(Ok(0)),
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
                            cx.new(|_| {
                                ui_state::PlaybackStore::new(
                                    ui_state::test_support::pending_services(),
                                )
                            }),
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
            })
            .expect("a test window");
        let window = window.downcast::<Root>().expect("the root window");

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let hero = window.find("entry-hero-banner").bounds();
            assert!(
                hero.size.width > px(0.) && hero.size.height > px(0.),
                "the Entry hero has real bounds"
            );
            assert!(
                window.try_find("entry-status-Current").is_none(),
                "the bottom Local list editor block is gone (#365)"
            );
        })
        .expect("the rendered Entry");

        let relation_carousel = cx
            .update(|cx| {
                view.update(cx, |shell, cx| {
                    let store = shell.entry_store().clone();
                    let editor = shell.entry_editor().clone();
                    let cache = shell.banner_cache().clone();
                    let (relations, recommendations) = match store.read(cx).state() {
                        super::EntryState::Ready { detail, .. } => (
                            detail
                                .relations
                                .iter()
                                .map(|relation| relation.media.clone())
                                .collect::<Vec<_>>(),
                            detail.recommendations.clone(),
                        ),
                        _ => return None,
                    };
                    let relation_refs = relations.iter().collect::<Vec<_>>();
                    let recommendation_refs = recommendations.iter().collect::<Vec<_>>();
                    let [relations, _] =
                        super::carousels(&relation_refs, &recommendation_refs, &editor, &cache, cx);
                    Some(relations)
                })
            })
            .expect("the Relations carousel");
        cx.update_window(window.into(), |_, window, cx| {
            relation_carousel.fire_open(0, window, cx);
            window.render_frame(cx);
        })
        .expect("the carousel Open action");
        assert_eq!(
            view.read_with(cx, |shell, _| shell.route()),
            Route::Entry { id: 200, tab: None },
            "Open on a relation card navigated to its Entry"
        );
    }

    /// Opens a shell on the Entry of [`detail`] with these engine fakes for
    /// the Library tab and playback.
    #[gpui_kit::test]
    async fn no_source_shows_an_empty_state_that_can_be_skipped(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let (window, view) = library_shell(
            cx,
            detail(),
            EntryLibraryServices::new(domain::MediaId::new(5), Vec::new()),
            PlaybackServices::default(),
        );
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(80)).await;
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let texts = gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|text| text.text().to_string())
                .collect::<Vec<_>>();
            assert!(
                window.try_find("entry-no-sources").is_some(),
                "no local file and no extension shows the empty state: {texts:?}"
            );
            assert!(
                window.try_find("entry-stream-episode").is_none(),
                "no stream button without a source"
            );
            window.click("entry-skip-sources", cx);
        })
        .expect("skip");
        tokio::time::sleep(Duration::from_millis(80)).await;
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("entry-no-sources").is_none(),
                "Skip dismisses the prompt"
            );
        })
        .expect("dismissed");
    }

    #[gpui_kit::test]
    async fn stream_button_appears_with_an_extension_and_an_aired_episode(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let (window, view) = library_shell(
            cx,
            detail(),
            EntryLibraryServices::new(domain::MediaId::new(5), Vec::new()),
            PlaybackServices::default(),
        );
        view.update(cx, |app, cx| {
            app.navigate(Route::Entry { id: 100, tab: None }, cx);
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        cx.run_until_parked();
        // `show` opens the torrent store asynchronously and clears its rows,
        // so seed the fixture only after that load has landed.
        view.update(cx, |app, cx| {
            app.extensions.update(cx, |store, cx| {
                store.set_installed_for_test(
                    vec![ExtensionSummary::new(
                        ExtensionId::new("subsplease"),
                        "SubsPlease",
                        "1.0.0",
                        "luau",
                    )],
                    cx,
                );
            });
            app.entry_torrents.update(cx, |store, cx| {
                store.set_episodes_for_test([3], cx);
            });
        });
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let route = view.read_with(cx, |shell, _| shell.route());
            let texts = gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|text| text.text().to_string())
                .collect::<Vec<_>>();
            assert!(
                window.try_find("entry-stream-episode").is_some(),
                "an enabled extension and an aired episode show Stream: {route:?} {texts:?}"
            );
        })
        .expect("stream button");
    }

    /// The redesigned Entry page: hero with the artwork and the short
    /// synopsis, the metadata strip, the save action, then Back closes it.
    #[gpui_kit::test]
    async fn the_entry_page_shows_its_sections_and_closes_back(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let (window, view) = library_shell(
            cx,
            detail(),
            EntryLibraryServices::new(domain::MediaId::new(5), Vec::new()),
            PlaybackServices::default(),
        );
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("entry-hero-banner").is_some(),
                "the redesigned hero is on screen"
            );
            assert!(
                window.try_find("entry-info").is_some(),
                "the metadata strip is on screen"
            );
            assert!(
                window.try_find("entry-save").is_some(),
                "the save action is on screen"
            );
            assert!(
                window.try_find("entry-local-list-icon").is_none(),
                "the local files icon is hidden without matched files"
            );
            let hero = window.find("entry-hero-banner").bounds();
            assert!(
                hero.size.width > px(0.) && hero.size.height > px(0.),
                "the Entry hero has real bounds"
            );
            let texts = gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|text| text.text().to_string())
                .collect::<Vec<_>>();
            assert!(
                texts.iter().any(|text| text.contains("12 episodes")),
                "the metadata strip lists the episode count: {texts:?}"
            );
        })
        .expect("the rendered Entry");

        view.update(cx, AppShell::back);
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |shell, _| shell.route()),
            Route::Home,
            "Back closes the Entry back to the previous route"
        );
    }

    /// Clicking **Save to Local list** writes the draft through the engine.
    #[gpui_kit::test]
    async fn clicking_the_save_action_saves_the_draft(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let (window, view, fake) = canned_entry_shell(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("entry-save", cx);
            window.render_frame(cx);
        })
        .expect("the save action");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();
        let saves = fake.saved();
        assert_eq!(
            saves.len(),
            1,
            "clicking Save to Local list saved the draft"
        );
        assert_eq!(saves[0].status, ListStatus::Planning);
    }

    /// Tab to the hero's save control and Enter activates it, so the primary
    /// action is reachable without a mouse and the page is keyboard navigable.
    #[gpui_kit::test]
    async fn enter_on_the_focused_save_action_saves_the_draft(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let (window, view, fake) = canned_entry_shell(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();

        // Tab through the page until the hero's save control holds focus,
        // then Enter activates it: no pointer input is involved.
        let mut tabs = 0;
        loop {
            cx.update_window(window.into(), |_, window, cx| {
                window.focus_next(cx);
                window.render_frame(cx);
            })
            .expect("Tab to the next control");
            tabs += 1;
            let focused = cx
                .update_window(window.into(), |_, window, _| {
                    window.find("entry-save").focused()
                })
                .expect("the save control's focus state");
            if focused == Some(true) {
                break;
            }
            assert!(tabs < 100, "Tab never reached the save action");
        }
        cx.update_window(window.into(), |_, window, cx| {
            window.press("enter", cx);
            window.render_frame(cx);
        })
        .expect("the key press");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();
        let saves = fake.saved();
        assert_eq!(
            saves.len(),
            1,
            "Enter on the focused save control saved it by keyboard alone"
        );
    }

    /// Opens a shell on a window whose Entry store serves `detail` from canned
    /// services, so save actions can be counted.
    fn canned_entry_shell(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::WindowHandle<Root>,
        gpui_kit::Entity<AppShell>,
        Arc<CannedServices>,
    ) {
        let services = Arc::new(CannedServices::new(detail()));
        let fake = Arc::clone(&services);
        let (window, view) = cx
            .update(|cx| {
                gpui_kit::init(cx);
                ui_theme::init(cx);
                cx.set_reduce_motion(true);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1280.), px(2200.)),
                    })),
                    ..WindowOptions::default()
                };
                gpui_kit::open_window(options, cx, |window, cx| {
                    let entry_store = cx.new(|_| EntryStore::new(services.clone()));
                    let home_store = cx.new(|_| HomeStore::new(services.clone()));
                    cx.new(|cx| {
                        AppShell::new(
                            RailPrefs::default(),
                            settings::PlaybackSettings::default(),
                            crate::shell::PlaybackServices::inert(),
                            settings::NetworkSettings::default(),
                            crate::shell::NetworkServices::inert(),
                            settings::LibrarySettings::default(),
                            crate::shell::LibraryServices::inert(),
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
                            cx.new(|_| ui_state::fetch_status::FetchStatus::default()),
                            cx.new(|_| ui_state::account::AccountStore::default()),
                            "https://example.test/login".to_owned(),
                            |_, _| Task::ready(()),
                            |_, _| Task::ready(Ok(0)),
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
                            cx.new(|_| {
                                ui_state::PlaybackStore::new(
                                    ui_state::test_support::pending_services(),
                                )
                            }),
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
            })
            .expect("a test window");
        let window = window.downcast::<Root>().expect("the root window");
        (window, view, fake)
    }

    fn library_shell(
        cx: &mut TestAppContext,
        detail: MediaDetail,
        library: EntryLibraryServices,
        playback: PlaybackServices,
    ) -> (gpui_kit::WindowHandle<Root>, gpui_kit::Entity<AppShell>) {
        let services = Arc::new(CannedServices::new(detail));
        let (window, view) = cx
            .update(|cx| {
                gpui_kit::init(cx);
                ui_theme::init(cx);
                cx.set_reduce_motion(true);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1280.), px(2200.)),
                    })),
                    ..WindowOptions::default()
                };
                gpui_kit::open_window(options, cx, |window, cx| {
                    let entry_store = cx.new(|_| EntryStore::new(services.clone()));
                    let home_store = cx.new(|_| HomeStore::new(services.clone()));
                    cx.new(|cx| {
                        AppShell::new(
                            RailPrefs::default(),
                            settings::PlaybackSettings::default(),
                            crate::shell::PlaybackServices::inert(),
                            settings::NetworkSettings::default(),
                            crate::shell::NetworkServices::inert(),
                            settings::LibrarySettings::default(),
                            crate::shell::LibraryServices::inert(),
                            cx.new(|_| ui_state::LibraryStore::new(pending_services())),
                            cx.new(|_| ui_state::ScanSummariesStore::new(pending_services())),
                            cx.new(|_| ui_state::LibraryExplorerStore::new(pending_services())),
                            cx.new(|_| ui_state::fetch_status::FetchStatus::default()),
                            cx.new(|_| ui_state::account::AccountStore::default()),
                            "https://example.test/login".to_owned(),
                            |_, _| Task::ready(()),
                            |_, _| Task::ready(Ok(0)),
                            |_, _| Task::ready(()),
                            Rc::new(|_: Option<String>, _: &App| {
                                Task::ready(Ok::<_, BridgeError>(DiscoverUpdate::default()))
                            }),
                            entry_store,
                            cx.new(|_| ui_state::EntryLibraryStore::new(Arc::new(library))),
                            home_store,
                            cx.new(|_| ui_state::PlaybackStore::new(Arc::new(playback))),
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
            })
            .expect("a test window");
        let window = window.downcast::<Root>().expect("the root window");
        (window, view)
    }

    #[gpui_kit::test]
    async fn the_local_files_icon_opens_a_popup_that_plays_and_closes(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let media = domain::MediaId::new(5);
        let mut file = library_file("/shows/Frieren - 01 [Group].mkv", media, "episode", Some(1));
        file.group = Some("Group".to_owned());
        file.size = 1_500_000_000;
        let library = EntryLibraryServices::new(media, vec![file]);
        let calls = PlaybackServices::default();
        let playback = calls.clone();
        let (window, view) = library_shell(cx, detail(), library, calls);

        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
            window.render_frame(cx);
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("entry-local-list-icon").is_some(),
                "the icon replaces the bottom Local list block"
            );
            assert!(
                window.try_find("entry-status-Current").is_none(),
                "the bottom editor block is gone"
            );
            window.click("entry-local-list-icon", cx);
            window.render_frame(cx);
        })
        .expect("the popover");
        cx.run_until_parked();

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("entry-local-popup").is_some());
            assert!(
                window
                    .try_find(gpui_kit::SharedString::from(
                        "entry-local-row-/shows/Frieren - 01 [Group].mkv"
                    ))
                    .is_some()
            );
            let texts: Vec<String> = gpui_kit::base::test_support::texts(window)
                .into_iter()
                .map(|text| text.text().to_string())
                .collect();
            for expected in ["Episode 1", "Group", "1.5 GB"] {
                assert!(
                    texts.iter().any(|text| text == expected),
                    "the popup shows {expected:?}: {texts:?}"
                );
            }
            window.click("entry-local-play-/shows/Frieren - 01 [Group].mkv", cx);
        })
        .expect("the play action");
        cx.run_until_parked();
        let played: Vec<_> = playback
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                PlaybackCall::Play(request) => Some((request.episode, request.source)),
                _ => None,
            })
            .collect();
        assert_eq!(
            played,
            [(
                1,
                domain::StreamSource::local("/shows/Frieren - 01 [Group].mkv")
            )],
            "the popup's play button dispatches to playback"
        );

        cx.update_window(window.into(), |_, window, cx| {
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("entry-local-popup").is_none(),
                "Escape closes the popup"
            );
        })
        .expect("Escape closes the popup");
    }

    #[gpui_kit::test]
    async fn the_library_tab_lists_the_files_and_plays_a_clicked_episode(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let media = domain::MediaId::new(5);
        let mut shelved = library_file("/shows/ep4.mkv", media, "episode", Some(4));
        shelved.shelved = true;
        let library = EntryLibraryServices::new(
            media,
            vec![
                library_file("/shows/ep3.mkv", media, "episode", Some(3)),
                shelved,
            ],
        )
        .with_progress(2);
        let playback = PlaybackServices::default();
        let calls = playback.clone();
        let (window, view) = library_shell(cx, detail(), library, playback);

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("entry-library").is_some(),
                "a media with files opens on its Library tab"
            );
            window.click("entry-episode-Episodes-/shows/ep4.mkv", cx);
            window.click("entry-episode-Episodes-/shows/ep3.mkv", cx);
        })
        .expect("the Library tab");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();
        let played: Vec<_> = calls
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                PlaybackCall::Play(request) => Some((request.episode, request.source)),
                _ => None,
            })
            .collect();
        assert_eq!(
            played,
            [(3, domain::StreamSource::local("/shows/ep3.mkv"))],
            "episode 3 played; the shelved episode 4 did not"
        );

        cx.update_window(window.into(), |_, window, cx| {
            window.click("entry-tab-overview", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("entry-library").is_none(),
                "Overview replaces the episode list"
            );
        })
        .expect("the tab switch");
        assert_eq!(
            view.read_with(cx, |shell, _| shell.route()),
            Route::Entry {
                id: 100,
                tab: Some(EntryTab::Overview)
            },
            "the picked tab is part of the route"
        );
    }

    #[gpui_kit::test]
    async fn selected_cards_go_to_the_trash_after_the_confirm(cx: &mut TestAppContext) {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a test runtime");
        let _guard = runtime.enter();
        cx.executor().allow_parking();
        cx.update(|cx| bridge::init(cx, runtime.handle().clone()));

        let media = domain::MediaId::new(6);
        let files = [1, 2, 3, 4, 5, 6, 8]
            .into_iter()
            .map(|number| {
                library_file(
                    &format!("/s/{number:02}.mkv"),
                    media,
                    "episode",
                    Some(number),
                )
            })
            .collect();
        let library = EntryLibraryServices::new(media, files);
        let commands = library.clone();
        let mut finished = detail();
        finished.summary.status = Some(metadata::MediaStatus::Finished);
        let (window, view) = library_shell(cx, finished, library, PlaybackServices::default());

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |shell, cx| {
                shell.navigate(Route::Entry { id: 100, tab: None }, cx);
            });
        })
        .expect("navigation");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("entry-library-missing").is_some(),
                "a finished 12-episode media with 7 files shows the banner"
            );
            window.change_modifiers(gpui_kit::Modifiers::control(), cx);
            window.click("entry-episode-Episodes-/s/02.mkv", cx);
            window.click("entry-episode-Episodes-/s/05.mkv", cx);
            window.change_modifiers(gpui_kit::Modifiers::none(), cx);
            window.render_frame(cx);
            window.click("entry-bulk-trash", cx);
            window.render_frame(cx);
            window.click("confirm-trash", cx);
        })
        .expect("the bulk trash");
        tokio::time::sleep(Duration::from_millis(50)).await;
        cx.run_until_parked();

        assert_eq!(
            commands.commands(),
            [EntryLibraryCommand::Trash(vec![
                "/s/02.mkv".into(),
                "/s/05.mkv".into()
            ])],
            "the confirm trashed exactly the two selected files"
        );
    }
}
