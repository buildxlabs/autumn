//! The Schedule route: a local-time week view of airing episodes (#360).
//!
//! The airing data comes from the Discover store's Airing Schedule section,
//! which is loaded from AniList through the bridge. No fixture rows are
//! rendered in a normal build.

use std::rc::Rc;

use gpui_kit::{
    App, Context, Entity, ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    Resource, SharedString, Styled, StyledImage as _, TestSupportExt as _, Window,
    base::StyledExt as _,
    component::{
        ActiveTheme, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        label::Label,
    },
    div, img,
    prelude::FluentBuilder as _,
    px,
};
use metadata::AiringEpisode;
use time::{Date, Duration as TimeDuration, OffsetDateTime, Time, UtcOffset};

use crate::{
    discover::{DiscoverSection, DiscoverView, SectionEntries, title_of},
    shell::AppShell,
};

/// Opens an anime entry from a schedule row.
type OpenAction = Rc<dyn Fn(u32, &mut Window, &mut App) + 'static>;

/// The user's selected day, as an index into the seven days starting today.
pub(crate) struct ScheduleUi {
    selected_day: usize,
    on_open: OpenAction,
}

impl std::fmt::Debug for ScheduleUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleUi")
            .field("selected_day", &self.selected_day)
            .finish_non_exhaustive()
    }
}

impl ScheduleUi {
    pub(crate) fn new(on_open: impl Fn(u32, &mut Window, &mut App) + 'static) -> Self {
        Self {
            selected_day: 0,
            on_open: Rc::new(on_open),
        }
    }

    fn select(&mut self, day: usize, cx: &mut Context<'_, Self>) {
        self.selected_day = day;
        cx.notify();
    }
}

/// Use the offset at the broadcast instant, which may differ from today's.
fn local_time(instant: OffsetDateTime) -> OffsetDateTime {
    let offset = UtcOffset::local_offset_at(instant).unwrap_or(UtcOffset::UTC);
    instant.to_offset(offset)
}

/// The seven days starting with today, in local time.
fn days(today: Date) -> [Date; 7] {
    std::array::from_fn(|index| {
        today + TimeDuration::days(i64::try_from(index).unwrap_or_default())
    })
}

/// Missing and invalid airing data cannot be placed on a calendar day.
fn airing_instant(airing_at: i32) -> Option<OffsetDateTime> {
    if airing_at <= 0 {
        return None;
    }
    OffsetDateTime::from_unix_timestamp(i64::from(airing_at)).ok()
}

fn episodes_on_day(
    episodes: &[AiringEpisode],
    day: Date,
    to_local: impl Fn(OffsetDateTime) -> OffsetDateTime,
) -> Vec<(&AiringEpisode, OffsetDateTime)> {
    let mut rows: Vec<_> = episodes
        .iter()
        .filter_map(|episode| {
            let local = to_local(airing_instant(episode.airing_at)?);
            (local.date() == day).then_some((episode, local))
        })
        .collect();
    rows.sort_by_key(|(episode, local)| (local.time(), episode.airing_at));
    rows
}

enum AiringStatus {
    Aired,
    AiringNow,
    Upcoming(i64),
}

impl AiringStatus {
    fn from_seconds(seconds: i64) -> Self {
        match seconds {
            ..=-60 => Self::Aired,
            // The feed has a start time but no broadcast duration.
            -59..=0 => Self::AiringNow,
            _ => Self::Upcoming(seconds),
        }
    }

    fn label(self) -> SharedString {
        match self {
            Self::Aired => "Aired".into(),
            Self::AiringNow => "Airing now".into(),
            Self::Upcoming(seconds) if seconds >= 3600 => format!("In {}h", seconds / 3600).into(),
            Self::Upcoming(seconds) if seconds >= 60 => format!("In {}m", seconds / 60).into(),
            Self::Upcoming(_) => "In <1m".into(),
        }
    }
}

fn clock_label(time: Time) -> String {
    format!("{:02}:{:02}", time.hour(), time.minute())
}

/// Renders the week view for the selected day.
pub(crate) fn render(
    ui: &Entity<ScheduleUi>,
    discover: &Entity<DiscoverView>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let now = OffsetDateTime::now_utc();
    let today = local_time(now).date();
    let week = days(today);
    let selected = ui.read(cx).selected_day;
    let selected_date = week.get(selected).copied().unwrap_or(today);
    let header = week_header(ui, week, selected, cx);
    let schedule = discover
        .read(cx)
        .sections()
        .iter()
        .find_map(|section| match &section.entries {
            SectionEntries::Schedule(entries)
                if section.kind == DiscoverSection::AiringSchedule =>
            {
                Some(entries.as_slice())
            }
            _ => None,
        });
    let episodes = episodes_on_day(schedule.unwrap_or_default(), selected_date, local_time);

    let view = div()
        .id("schedule-screen")
        .size_full()
        .flex()
        .flex_col()
        .gap_4()
        .p_6()
        .bg(colors.background)
        .child(
            div()
                .flex()
                .flex_none()
                .flex_col()
                .gap_1()
                .child(Label::new("Schedule").text_xl().font_semibold())
                .child(
                    Label::new(format!(
                        "Today · {}, {} {}",
                        today.weekday(),
                        today.month(),
                        today.day()
                    ))
                    .text_sm()
                    .text_color(colors.muted_foreground),
                ),
        )
        .child(header);

    let on_open = &ui.read(cx).on_open;
    view.when(episodes.is_empty(), |view| {
        view.child(
            div()
                .id("schedule-empty")
                .py_8()
                .flex()
                .justify_center()
                .child(
                    Label::new("Nothing airing on this day.").text_color(colors.muted_foreground),
                ),
        )
    })
    .children(
        episodes
            .into_iter()
            .enumerate()
            .map(|(index, (episode, local))| {
                let status =
                    AiringStatus::from_seconds(local.unix_timestamp() - now.unix_timestamp());
                airing_row(index, episode, local.time(), status, Rc::clone(on_open), cx)
            }),
    )
}

fn week_header(
    ui: &Entity<ScheduleUi>,
    week: [Date; 7],
    selected: usize,
    cx: &Context<'_, AppShell>,
) -> impl IntoElement {
    div()
        .id("schedule-days")
        .flex()
        .flex_none()
        .gap_2()
        .children(week.into_iter().enumerate().map(|(index, day)| {
            let ui = ui.clone();
            let active = index == selected;
            let weekday = day.weekday().to_string();
            let short_day: String = weekday.chars().take(3).collect();
            let button = Button::new(format!("schedule-day-{index}"))
                .w_full()
                .secondary()
                .when(active, Button::primary)
                .selected(active)
                .label(format!("{short_day} {}", day.day()))
                .accessibility_label(format!("{weekday}, {} {}", day.month(), day.day()))
                .on_click(cx.listener(move |_, _, _, cx| {
                    ui.update(cx, |ui, cx| ui.select(index, cx));
                }));
            div()
                .flex_1()
                .min_w_0()
                .when(active, |day| {
                    day.debug_selector(|| "schedule-day-active".into())
                })
                .child(button)
        }))
}

fn airing_row(
    index: usize,
    episode: &AiringEpisode,
    time: Time,
    status: AiringStatus,
    on_open: OpenAction,
    cx: &App,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let id = episode.media.anilist_id;
    let (status_background, status_foreground) = match status {
        AiringStatus::Aired => (colors.list_hover, colors.foreground),
        AiringStatus::AiringNow => (colors.accent, colors.accent_foreground),
        AiringStatus::Upcoming(_) => (colors.list_hover, colors.list_highlight_foreground),
    };
    let poster = div()
        .id(format!("schedule-poster-{index}"))
        .test_support()
        .flex_none()
        .w(px(36.))
        .h(px(50.))
        .rounded_sm()
        .overflow_hidden()
        .bg(colors.sidebar)
        .children(episode.media.poster.as_ref().map(|url| {
            img(ImageSource::Resource(Resource::Uri(url.clone().into())))
                .size_full()
                .object_fit(ObjectFit::Cover)
        }));

    div()
        .id(format!("schedule-episode-{index}"))
        .test_support()
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .rounded_md()
        .border_b_1()
        .border_color(colors.border)
        .px_3()
        .py_2()
        .hover(move |row| row.bg(colors.list_hover))
        .child(
            div()
                .flex()
                .flex_none()
                .w(px(62.))
                .items_center()
                .gap_2()
                .child(div().size(px(6.)).rounded_full().bg(colors.accent))
                .child(
                    Label::new(clock_label(time))
                        .text_sm()
                        .text_color(colors.foreground),
                ),
        )
        .child(poster)
        .child(
            Label::new(title_of(&episode.media))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_semibold(),
        )
        .child(
            Label::new(format!("EP {}", episode.episode))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(colors.border)
                .px_2()
                .text_xs(),
        )
        .child(
            Label::new(status.label())
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(colors.list_active_border.opacity(0.3))
                .px_2()
                .text_xs()
                .bg(status_background)
                .text_color(status_foreground),
        )
        .child(
            Button::new(format!("schedule-open-{index}"))
                .small()
                .secondary()
                .label("Open details")
                .on_click(move |_, window, cx| on_open(id, window, cx)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airing_day_and_time_use_the_local_offset() {
        // December 31 at 23:30 UTC is January 1 at 05:00 in UTC+05:30.
        let offset = UtcOffset::from_hms(5, 30, 0).expect("a valid test offset");
        let date = time::macros::date!(2026 - 01 - 01);
        let episode = episode_at(time::macros::datetime!(2025-12-31 23:30 UTC));
        let schedule = [episode];
        let rows = episodes_on_day(&schedule, date, |instant| instant.to_offset(offset));
        let labels: Vec<_> = rows
            .into_iter()
            .map(|(_, local)| clock_label(local.time()))
            .collect();
        assert_eq!(labels, ["05:00"]);
    }

    #[test]
    fn rows_follow_local_clock_order_across_a_fall_back() {
        let before = time::macros::datetime!(2026-11-01 01:45 -07:00);
        let after = time::macros::datetime!(2026-11-01 01:15 -08:00);
        let later = time::macros::datetime!(2026-11-01 01:45 -08:00);
        let schedule = [episode_at(later), episode_at(before), episode_at(after)];
        let rows = episodes_on_day(&schedule, before.date(), |instant| {
            let offset = if instant < after {
                before.offset()
            } else {
                after.offset()
            };
            instant.to_offset(offset)
        });
        let times: Vec<_> = rows.into_iter().map(|(_, local)| local).collect();
        assert_eq!(times, [after, before, later]);
    }

    #[test]
    fn airing_status_shows_the_countdown_and_broadcast_start() {
        for (seconds, label) in [
            (7200, "In 2h"),
            (900, "In 15m"),
            (1, "In <1m"),
            (0, "Airing now"),
            (-59, "Airing now"),
            (-60, "Aired"),
        ] {
            assert_eq!(AiringStatus::from_seconds(seconds).label().as_ref(), label);
        }
    }

    #[test]
    fn invalid_airing_timestamps_have_no_time() {
        assert_eq!(airing_instant(0), None);
        assert_eq!(airing_instant(-1), None);
    }

    #[test]
    fn an_episode_outside_the_week_has_no_day() {
        let schedule = [episode_at(time::macros::datetime!(2026-01-08 12:00 UTC))];
        for day in days(time::macros::date!(2026 - 01 - 01)) {
            assert_eq!(episodes_on_day(&schedule, day, |instant| instant), []);
        }
    }

    fn episode_at(at: OffsetDateTime) -> AiringEpisode {
        AiringEpisode {
            media: crate::discover::test_media("Airing media"),
            episode: 23,
            airing_at: i32::try_from(at.unix_timestamp()).unwrap(),
            time_until_airing: 0,
        }
    }
}
