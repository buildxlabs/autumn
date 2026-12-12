//! The media card: a poster, title, badges, a hover popup with more detail,
//! a context menu and a skeleton while the poster loads.
//! See ARCHITECTURE §2 (ui-components) and the ticket's acceptance criteria.

use std::{rc::Rc, time::Duration};

use gpui_kit::{
    AnimationExt as _, App, Div, ElementId, ImageSource, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, Pixels, RenderOnce, Resource, SharedString, Size, SpringAnimation,
    SpringConfig, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, StyledImage,
    TestSupportExt, Window,
    base::TestTextExt as _,
    component::{
        ActiveTheme, Sizable as _,
        button::{Button, ButtonVariants as _},
        hover_card::HoverCard,
        menu::{ContextMenuExt, PopupMenuItem},
        skeleton::Skeleton,
        tag::Tag,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, size,
};

use crate::POSTER_WIDTH;

const POSTER_HEIGHT_PER_WIDTH: f32 = 1.5;
const CARD_BORDER: f32 = 1.;
const TITLE_LINE_HEIGHT: f32 = 18.;
// Two title lines, a compact pill row and spacing around them.
const CAPTION_HEIGHT: f32 = 68.;
const HOVER_BORDER_SPRING: SpringConfig = SpringConfig::new(900., 60., 1.);

/// The poster area's height at the default card width.
pub const MEDIA_POSTER_HEIGHT: f32 = (POSTER_WIDTH - 2. * CARD_BORDER) * POSTER_HEIGHT_PER_WIDTH;
/// The card's height at the default width used by carousels.
pub const MEDIA_CARD_HEIGHT: f32 = MEDIA_POSTER_HEIGHT + CAPTION_HEIGHT + 2. * CARD_BORDER;

/// The media kind a card can distinguish.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaFormat {
    /// An anime: series, film, OVA and the like.
    Anime,
    /// A manga, manhwa, manhua or light novel.
    Manga,
}

impl MediaFormat {
    /// The badge's label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Anime => "Anime",
            Self::Manga => "Manga",
        }
    }
}

/// One media as a grid card shows it: plain view-model data; the card
/// renders it.
#[derive(Debug, Clone, Default)]
pub struct MediaCardView {
    /// The poster to show through the grid's image cache. `None` draws the
    /// card's skeleton poster.
    pub poster: Option<Resource>,
    /// The title under the poster.
    pub title: SharedString,
    /// The media kind, when known. The default anime kind needs no pill.
    pub format: Option<MediaFormat>,
    /// Score on a ten-point scale, e.g. 8.7; `None` means unscored.
    pub score: Option<f32>,
    /// Episodes watched or chapters read; 0 shows no progress.
    pub progress: u32,
    /// Episodes or chapters the media has, shown beside the progress.
    pub total: Option<u32>,
    /// Short metadata for the hover popup, separate from the title.
    pub detail: SharedString,
}

/// One media card. Callers set [`MediaCard::width`] to the column width;
/// the context menu offers Open and Add to list, with the matching
/// [`MediaCard::on_open`] / [`MediaCard::on_add_to_list`] callbacks.
#[derive(IntoElement)]
pub struct MediaCard {
    view: MediaCardView,
    id: ElementId,
    width: Pixels,
    add_label: SharedString,
    on_open: Option<CardAction>,
    on_add_to_list: Option<CardAction>,
}

/// An action run when the card's context menu item is clicked.
type CardAction = Rc<dyn Fn(&mut Window, &mut App)>;

impl std::fmt::Debug for MediaCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaCard")
            .field("view", &self.view)
            .field("id", &self.id)
            .field("width", &self.width)
            .finish_non_exhaustive()
    }
}

impl MediaCard {
    /// A card for `view` with `id`.
    pub fn new(view: MediaCardView, id: impl Into<ElementId>) -> Self {
        Self {
            view,
            id: id.into(),
            width: px(POSTER_WIDTH),
            add_label: "Add to list".into(),
            on_open: None,
            on_add_to_list: None,
        }
    }

    /// Sets the card's width; the grid passes its column width.
    #[must_use]
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// Opens this media from the card, its hover popup or its context menu.
    #[must_use]
    pub fn on_open(mut self, on_open: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open = Some(Rc::new(on_open));
        self
    }

    /// Renames the context-menu action for entries already on a list.
    #[must_use]
    pub fn add_to_list_label(mut self, label: impl Into<SharedString>) -> Self {
        self.add_label = label.into();
        self
    }

    /// Adds the context menu's Add to list action.
    #[must_use]
    pub fn on_add_to_list(
        mut self,
        on_add_to_list: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_add_to_list = Some(Rc::new(on_add_to_list));
        self
    }
    /// Test-only: fires the card's Open action, as the context menu does.
    #[cfg(test)]
    pub(crate) fn fire_open(&self, window: &mut Window, cx: &mut App) {
        if let Some(on_open) = &self.on_open {
            on_open(window, cx);
        }
    }

    /// Test-only: fires the card's Add to list action.
    #[cfg(test)]
    pub(crate) fn fire_add_to_list(&self, window: &mut Window, cx: &mut App) {
        if let Some(on_add_to_list) = &self.on_add_to_list {
            on_add_to_list(window, cx);
        }
    }
}

impl RenderOnce for MediaCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let MediaCard {
            view,
            id,
            width,
            add_label,
            on_open,
            on_add_to_list,
        } = self;
        let theme = cx.theme();
        let colors = theme.colors;
        let radius = theme.radius;
        let height = media_card_height(width);
        let hovered = window.use_keyed_state((id.clone(), "hover-border"), cx, |_, _| false);
        let hover_target = f32::from(*hovered.read(cx));
        let poster = poster_art(view.poster.as_ref(), poster_size(width)).debug_selector(|| {
            if view.poster.is_some() {
                "media-card-poster".into()
            } else {
                "media-card-skeleton".into()
            }
        });
        // A plain click opens the detail view, and the card is focusable so
        // Enter/Space reach the same callback through GPUI's button-like
        // activation. The context menu keeps its Open item as well.
        let open = on_open.clone();
        let card = div()
            .id(id.clone())
            .test_support()
            .focusable()
            .tab_stop(true)
            .on_hover(move |is_hovered, _, cx| {
                hovered.update(cx, |hovered, cx| {
                    *hovered = *is_hovered;
                    cx.notify();
                });
            })
            .on_click(move |_, window, cx| {
                if let Some(on_open) = &open {
                    on_open(window, cx);
                }
            })
            .rounded(radius)
            .border(px(CARD_BORDER))
            .focus_visible(|style| style.border_color(colors.ring))
            .flex()
            .flex_col()
            .w(width)
            .h(height)
            .overflow_hidden()
            .child(poster)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .child(
                        title_line(view.title.clone())
                            .debug_selector(|| "media-card-title".into())
                            .flex_none()
                            .h(px(2. * TITLE_LINE_HEIGHT))
                            .text_color(colors.foreground),
                    )
                    .child(badge_row(&view, cx)),
            );

        let popup_open = on_open.clone();
        let popup_content_id = ElementId::Name(format!("media-card-hover-content-{id}").into());
        let trigger = card.context_menu(move |mut menu, _, _| {
            if let Some(on_open) = on_open.clone() {
                menu = menu.item(PopupMenuItem::new("Open").on_click(move |_, window, cx| {
                    on_open(window, cx);
                }));
            }
            if let Some(on_add_to_list) = on_add_to_list.clone() {
                menu = menu.item(
                    PopupMenuItem::new(add_label.clone())
                        .on_click(move |_, window, cx| on_add_to_list(window, cx)),
                );
            }
            menu
        });
        HoverCard::new(id)
            .trigger_style(StyleRefinement::default().flex_none().w(width).h(height))
            .trigger(trigger.with_spring(
                "media-card-hover-border",
                SpringAnimation::new(HOVER_BORDER_SPRING).to(hover_target),
                move |card, amount| {
                    card.border_color(
                        colors
                            .border
                            .blend(colors.list_active_border.opacity(0.5 * amount)),
                    )
                },
            ))
            .open_delay(Duration::from_millis(350))
            .w(px(184.))
            .p_2()
            .content(move |_, _, cx| {
                hover_content(popup_content_id.clone(), &view, popup_open.clone(), cx)
            })
    }
}

pub(crate) fn media_card_height(width: Pixels) -> Pixels {
    poster_size(width).height + px(CAPTION_HEIGHT + 2. * CARD_BORDER)
}

fn poster_size(width: Pixels) -> Size<Pixels> {
    let width = (width - px(2. * CARD_BORDER)).max(px(0.));
    size(width, width * POSTER_HEIGHT_PER_WIDTH)
}

fn title_line(title: SharedString) -> Div {
    div()
        .text_sm()
        .line_height(px(TITLE_LINE_HEIGHT))
        .line_clamp(2)
        .text_ellipsis()
        .child(title.clone().test_text(title))
}

fn poster_art(poster: Option<&Resource>, dimensions: Size<Pixels>) -> Div {
    div()
        .w(dimensions.width)
        .h(dimensions.height)
        .flex_none()
        .overflow_hidden()
        .map(|frame| match poster {
            Some(poster) => frame.child(
                img(ImageSource::Resource(poster.clone()))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_loading(|| Skeleton::new().size_full().into_any_element())
                    .with_fallback(|| Skeleton::new().size_full().into_any_element()),
            ),
            None => frame.child(Skeleton::new().size_full()),
        })
}

fn hover_content(
    id: ElementId,
    view: &MediaCardView,
    on_open: Option<CardAction>,
    cx: &App,
) -> Stateful<Div> {
    let colors = cx.theme().colors;
    div()
        .id(id)
        .flex()
        .items_start()
        .gap_2()
        .child(
            poster_art(view.poster.as_ref(), size(px(36.), px(54.)))
                .rounded_sm()
                .debug_selector(|| "media-card-hover-poster".into()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_start()
                .min_w_0()
                .flex_1()
                .gap_1()
                .child(title_line(view.title.clone()).max_w_full())
                .when_some(hover_metadata(view), |column, metadata| {
                    column.child(
                        div()
                            .max_w_full()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .truncate()
                            .line_clamp(1)
                            .child(metadata.clone().test_text(metadata)),
                    )
                })
                .when_some(on_open, |column, on_open| {
                    column.child(
                        Button::new("media-card-open-details")
                            .primary()
                            .small()
                            .label("Open details")
                            .on_click(move |_, window, cx| on_open(window, cx)),
                    )
                }),
        )
}

fn hover_metadata(view: &MediaCardView) -> Option<SharedString> {
    let detail = view.detail.trim();
    if !detail.is_empty() && detail != view.title.as_str() {
        return Some(view.detail.clone());
    }
    if let Some(total) = view.total.filter(|&total| total > 0) {
        let unit = match (view.format, total) {
            (Some(MediaFormat::Manga), 1) => "chapter",
            (Some(MediaFormat::Manga), _) => "chapters",
            (_, 1) => "episode",
            _ => "episodes",
        };
        return Some(format!("{total} {unit}").into());
    }
    view.format.map(|format| format.label().into())
}

fn badge_row(view: &MediaCardView, cx: &App) -> Div {
    let colors = cx.theme().colors;
    let pill = |selector, tag: Tag, text: SharedString| {
        div()
            .debug_selector(move || String::from(selector))
            .flex_none()
            .child(
                tag.small()
                    .rounded_full()
                    .child(text.clone().test_text(text)),
            )
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .overflow_hidden()
        .when(view.format == Some(MediaFormat::Manga), |row| {
            row.child(pill(
                "media-card-format",
                Tag::secondary().outline(),
                MediaFormat::Manga.label().into(),
            ))
        })
        .when_some(view.score, |row, score| {
            row.child(pill(
                "media-card-score",
                Tag::custom(
                    colors.list_hover,
                    colors.list_highlight_foreground,
                    colors.border,
                ),
                format!("{score:.1} ★").into(),
            ))
        })
        .when(view.progress > 0, |row| {
            let text = match view.total {
                Some(total) => format!("{}/{total}", view.progress),
                None => view.progress.to_string(),
            };
            row.child(pill(
                "media-card-progress",
                Tag::secondary().outline(),
                text.into(),
            ))
        })
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui_kit::{
        Context, IntoElement, Render, TestAppContext, Window,
        base::test_support::{begin_frame, texts},
        test::{ElementSnapshot, TestWindowExt as _},
    };

    use super::*;

    fn view() -> MediaCardView {
        MediaCardView {
            poster: Some(Resource::Embedded("missing-test-poster.jpg".into())),
            title: "Frieren: Beyond Journey's End".into(),
            format: Some(MediaFormat::Anime),
            score: Some(6.3),
            progress: 5,
            total: Some(12),
            detail: "A girl who reforms slimes...".into(),
        }
    }

    /// A window root that shows the card.
    struct CardView {
        view: MediaCardView,
        id: &'static str,
        width: Pixels,
        on_open: Option<CardAction>,
    }

    impl Render for CardView {
        fn render(&mut self, window: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            begin_frame(window);
            let mut card = MediaCard::new(self.view.clone(), self.id).width(self.width);
            if let Some(on_open) = self.on_open.clone() {
                card = card.on_open(move |window, cx| on_open(window, cx));
            }
            div().size_full().child(card)
        }
    }

    #[gpui_kit::test]
    fn card_keeps_the_poster_ratio_and_lays_out_compact_pills(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_root, cx) = cx.add_window_view(move |_, _| CardView {
            view: MediaCardView {
                format: Some(MediaFormat::Manga),
                ..view()
            },
            id: "media-card-test",
            width: px(144.),
            on_open: None,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let poster = cx.debug_bounds("media-card-poster").expect("poster");
        let title = cx.debug_bounds("media-card-title").expect("title");
        let format = cx.debug_bounds("media-card-format").expect("format pill");
        let score = cx.debug_bounds("media-card-score").expect("score pill");
        let progress = cx
            .debug_bounds("media-card-progress")
            .expect("progress pill");

        assert!(
            format.size.width < title.size.width,
            "format is content-sized"
        );
        assert!(
            format.right() <= score.left() && score.right() <= progress.left(),
            "the pills sit next to each other"
        );
        assert_eq!(
            format.center().y,
            score.center().y,
            "format and score share a row"
        );
        assert_eq!(
            score.center().y,
            progress.center().y,
            "score and progress share a row"
        );
        assert_eq!(
            poster.size.width * 1.5,
            poster.size.height,
            "poster stays 2:3"
        );
        assert!(
            poster.bottom() <= title.top() && title.bottom() <= format.top(),
            "the caption sits between the poster and pills"
        );
        cx.update(|window, _| {
            let text = texts(window);
            for label in ["Manga", "6.3 ★", "5/12"] {
                assert!(
                    text.iter()
                        .any(|entry| entry.visible() && entry.text() == label),
                    "missing visible pill: {label}"
                );
            }
        });
    }

    #[gpui_kit::test]
    fn card_omits_the_generic_anime_format_pill(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_root, cx) = cx.add_window_view(move |_, _| CardView {
            view: view(),
            id: "media-card-anime-test",
            width: px(160.),
            on_open: None,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            cx.debug_bounds("media-card-format").is_none(),
            "Anime is the default kind"
        );
    }

    #[gpui_kit::test]
    fn hover_popup_shows_one_title_and_one_open_details_action(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let opens = Rc::new(Cell::new(0));
        let opened = Rc::clone(&opens);
        let title = view().title;
        let repeated_title = title.clone();
        let (_root, cx) = cx.add_window_view(move |_, _| CardView {
            view: MediaCardView {
                detail: repeated_title,
                ..view()
            },
            id: "media-card-hover-test",
            width: px(160.),
            on_open: Some(Rc::new(move |_, _| opened.set(opened.get() + 1))),
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.find_all("media-card-open-details").is_empty(),
                "the action starts hidden"
            );
            window.hover("media-card-hover-test", cx);
        });
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();

        cx.update(|window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let text = texts(window);
            let in_popup = |entry: &gpui_kit::base::test_support::TextSnapshot| {
                entry
                    .path()
                    .iter()
                    .any(|id| id.to_string().starts_with("media-card-hover-content"))
            };
            // The title appears once on the card and exactly once inside the
            // popup, even when the caller passed it as the old detail line.
            assert_eq!(
                text.iter()
                    .filter(|entry| {
                        entry.visible() && entry.text() == title.as_str() && in_popup(entry)
                    })
                    .count(),
                1,
                "show the title exactly once in the popup"
            );
            assert_eq!(
                text.iter()
                    .filter(|entry| entry.visible() && entry.text() == title.as_str())
                    .count(),
                2,
                "show the title on the card and in the popup"
            );
            assert!(
                text.iter()
                    .any(|entry| entry.visible() && entry.text() == "12 episodes"),
                "show episode count when the supplied detail repeats the title"
            );
            for pill in ["6.3 ★", "5/12"] {
                assert_eq!(
                    text.iter()
                        .filter(|entry| entry.visible() && entry.text() == pill)
                        .count(),
                    1,
                    "show {pill} only on the card"
                );
            }
            let actions = window.find_all("media-card-open-details");
            assert_eq!(actions.len(), 1, "the popup has one action");
            assert_eq!(
                actions.first().and_then(ElementSnapshot::label),
                Some("Open details"),
                "the button is labeled"
            );
        });
        let thumbnail = cx
            .debug_bounds("media-card-hover-poster")
            .expect("popup thumbnail");
        assert_eq!(
            thumbnail.size,
            size(px(36.), px(54.)),
            "the popup uses a small 2:3 thumbnail"
        );
        cx.update(|window, cx| window.click("media-card-open-details", cx));
        assert_eq!(opens.get(), 1, "the popup action opens the same media once");
    }

    #[gpui_kit::test]
    fn card_without_a_poster_draws_the_skeleton(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_root, cx) = cx.add_window_view(move |_, _| CardView {
            view: MediaCardView {
                poster: None,
                ..view()
            },
            id: "media-card-skeleton-test",
            width: px(160.),
            on_open: None,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            cx.debug_bounds("media-card-skeleton").is_some(),
            "the skeleton draws without a poster"
        );
        assert!(
            cx.debug_bounds("media-card-title").is_some(),
            "the title still draws"
        );
        assert!(
            cx.debug_bounds("media-card-poster").is_none(),
            "no poster area draws without a poster"
        );
    }

    #[gpui_kit::test]
    fn clicking_a_card_opens_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let opens = Rc::new(Cell::new(0));
        let opened = Rc::clone(&opens);
        let (_root, cx) = cx.add_window_view(move |_, _| CardView {
            view: view(),
            id: "media-card-click-test",
            width: px(160.),
            on_open: Some(Rc::new(move |_, _| opened.set(opened.get() + 1))),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.update(|window, cx| window.click("media-card-click-test", cx));

        assert_eq!(opens.get(), 1, "a plain click runs Open");
    }

    #[gpui_kit::test]
    fn enter_and_space_on_a_focused_card_open_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let opens = Rc::new(Cell::new(0));
        let opened = Rc::clone(&opens);
        let (_root, cx) = cx.add_window_view(move |_, _| CardView {
            view: view(),
            id: "media-card-key-test",
            width: px(160.),
            on_open: Some(Rc::new(move |_, _| opened.set(opened.get() + 1))),
        });
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.focus_next(cx);
            window.render_frame(cx);
        });
        assert_eq!(
            opens.get(),
            0,
            "moving keyboard focus does not open the card"
        );

        for key in ["enter", "space"] {
            cx.update(|window, cx| window.press(key, cx));
        }
        assert_eq!(opens.get(), 2, "Enter and Space each open the card once");
        cx.update(|window, cx| {
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == cx.theme().colors.ring),
                "the focused card paints the theme's focus border"
            );
        });
    }
}
