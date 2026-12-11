//! The Schedule route: a local-time week view of airing episodes (#360).
//!
//! The airing data comes from the Discover store's Airing Schedule section,
//! which is loaded from AniList through the bridge. No fixture rows are
//! rendered in a normal build.

#[cfg(test)]
use std::cell::RefCell;
use std::{
    rc::Rc,
    time::{Duration as StdDuration, Instant},
};

use gpui_kit::{
    App, Context, Entity, ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    Resource, SharedString, Styled, StyledImage as _, Subscription, Task, TestSupportExt as _,
    Window,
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

/// Everything about a feed entry that can change how its row renders.
#[derive(Clone, PartialEq, Eq)]
struct RowInput {
    id: u32,
    airing_at: i32,
    title: String,
    poster: Option<String>,
    episode: u32,
}

/// One airing whose local broadcast offset is resolved only when its input changes.
#[derive(Clone)]
struct ResolvedAiring {
    input: RowInput,
    local: OffsetDateTime,
}

/// The selected day and the clock snapshot the visible labels were built from.
pub(crate) struct ScheduleUi {
    selected_day: usize,
    on_open: OpenAction,
    now: OffsetDateTime,
    tick: Instant,
    today: Date,
    week: [Date; 7],
    rows: Vec<ResolvedAiring>,
    refresh: Option<Task<()>>,
    _discover_events: Subscription,
    /// A controlled clock; production reads the wall clock on every refresh.
    #[cfg(test)]
    clock: Rc<RefCell<OffsetDateTime>>,
}

impl std::fmt::Debug for ScheduleUi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleUi")
            .field("selected_day", &self.selected_day)
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl ScheduleUi {
    pub(crate) fn new(
        discover: &Entity<DiscoverView>,
        on_open: impl Fn(u32, &mut Window, &mut App) + 'static,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let now = OffsetDateTime::now_utc();
        let tick = cx.background_executor().now();
        let today = local_time(now).date();
        let mut ui = Self {
            selected_day: 0,
            on_open: Rc::new(on_open),
            now,
            tick,
            today,
            week: days(today),
            rows: Vec::new(),
            refresh: None,
            _discover_events: cx.observe(discover, |ui, discover, cx| ui.sync(&discover, cx)),
            #[cfg(test)]
            clock: Rc::new(RefCell::new(now)),
        };
        ui.sync(discover, cx);
        ui
    }

    fn select(&mut self, day: usize, cx: &mut Context<'_, Self>) {
        self.selected_day = day;
        // Re-read the clock before rearming, so a newly shown empty day cannot
        // inherit an old snapshot's long wait.
        self.refresh_snapshot(cx);
    }

    /// Compares row inputs first; only new or changed rows resolve an offset.
    fn sync(&mut self, discover: &Entity<DiscoverView>, cx: &mut Context<'_, Self>) {
        let inputs: Vec<RowInput> = {
            let discover = discover.read(cx);
            schedule_entries(discover).iter().map(row_input).collect()
        };
        let unchanged = inputs.len() == self.rows.len()
            && inputs
                .iter()
                .zip(&self.rows)
                .all(|(input, row)| input == &row.input);
        if !unchanged {
            let mut rows = Vec::with_capacity(inputs.len());
            for input in inputs {
                if let Some(existing) = self.rows.iter().find(|row| row.input == input) {
                    rows.push(existing.clone());
                } else if let Some(instant) = airing_instant(input.airing_at) {
                    rows.push(ResolvedAiring {
                        input,
                        local: local_time(instant),
                    });
                }
            }
            rows.sort_by_key(|row| (row.local.time(), row.local.unix_timestamp()));
            self.rows = rows;
        }
        self.refresh_snapshot(cx);
    }

    /// Samples the clock, then arms the next visible label or date change.
    fn refresh_snapshot(&mut self, cx: &mut Context<'_, Self>) {
        self.now = self.sample_now();
        self.tick = cx.background_executor().now();
        self.today = local_time(self.now).date();
        self.week = days(self.today);
        self.schedule_refresh(cx);
        cx.notify();
    }

    #[cfg(not(test))]
    #[expect(
        clippy::unused_self,
        reason = "the test build reads the injected clock through self"
    )]
    fn sample_now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }

    #[cfg(test)]
    fn sample_now(&self) -> OffsetDateTime {
        *self.clock.borrow()
    }

    #[cfg(test)]
    pub(crate) fn seed_clock_for_test(&mut self, now: OffsetDateTime, cx: &mut Context<'_, Self>) {
        *self.clock.borrow_mut() = now;
        self.refresh_snapshot(cx);
    }

    #[cfg(test)]
    pub(crate) fn set_now_for_test(&self, now: OffsetDateTime) {
        *self.clock.borrow_mut() = now;
    }

    /// Replacing the task drops and cancels the older pending redraw.
    fn schedule_refresh(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh = None;
        let selected = self.selected_day.min(self.week.len().saturating_sub(1));
        let day = self.week.get(selected).copied().unwrap_or(self.today);
        let visible: Vec<_> = self
            .rows
            .iter()
            .filter(|row| row.local.date() == day)
            .cloned()
            .collect();
        let Some(deadline) = next_label_change(self.now, self.tick, local_offset, &visible) else {
            return;
        };
        let delay = deadline.saturating_duration_since(cx.background_executor().now());
        let ui = cx.entity().downgrade();
        self.refresh = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(delay).await;
            let _ = ui.update(cx, ScheduleUi::refresh_snapshot);
        }));
    }
}

/// Builds the feed signature without resolving any broadcast offset.
fn row_input(entry: &AiringEpisode) -> RowInput {
    RowInput {
        id: entry.media.anilist_id,
        airing_at: entry.airing_at,
        title: title_of(&entry.media),
        poster: entry.media.poster.clone(),
        episode: entry.episode,
    }
}

fn schedule_entries(discover: &DiscoverView) -> &[AiringEpisode] {
    discover
        .sections()
        .iter()
        .find_map(|section| match &section.entries {
            SectionEntries::Schedule(entries)
                if section.kind == DiscoverSection::AiringSchedule =>
            {
                Some(entries.as_slice())
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// Use the offset at the broadcast instant, which may differ from today's.
fn local_time(instant: OffsetDateTime) -> OffsetDateTime {
    instant.to_offset(local_offset(instant))
}

fn local_offset(instant: OffsetDateTime) -> UtcOffset {
    UtcOffset::local_offset_at(instant).unwrap_or(UtcOffset::UTC)
}

/// Earliest local time at which the date changes, using the offset at that boundary.
fn next_local_midnight(
    now: OffsetDateTime,
    offset_at: impl Fn(OffsetDateTime) -> UtcOffset,
) -> Option<OffsetDateTime> {
    let today_offset = offset_at(now);
    let today = now.to_offset(today_offset).date();
    for ahead in 1..=2 {
        let midnight = (today + TimeDuration::days(ahead)).midnight();
        let estimate = midnight.assume_offset(today_offset);
        let boundary = midnight.assume_offset(offset_at(estimate));
        if boundary > now {
            return Some(boundary);
        }
    }
    None
}

fn push_label_change(candidates: &mut Vec<i64>, now_s: i64, start: i64, at: i64) {
    if at > now_s && status_label(start - at) != status_label(start - now_s) {
        candidates.push(at);
    }
}

/// The earliest clock instant at which a visible label, status or date changes.
///
/// `tick` is the executor's fakeable clock; the returned instant is on that
/// clock, so a caller can arm one cancellable timer for it.
fn next_label_change(
    now: OffsetDateTime,
    tick: Instant,
    offset_at: impl Fn(OffsetDateTime) -> UtcOffset,
    visible: &[ResolvedAiring],
) -> Option<Instant> {
    let now_s = now.unix_timestamp();
    let mut candidates = Vec::new();

    if let Some(midnight) = next_local_midnight(now, &offset_at) {
        candidates.push(midnight.unix_timestamp());
    }

    for row in visible {
        let start = row.local.unix_timestamp();
        let remaining = start - now_s;
        if remaining >= 3600 {
            let hours = remaining / 3600;
            push_label_change(&mut candidates, now_s, start, start - 3600 * hours + 1);
        } else if remaining >= 60 {
            let minutes = remaining / 60;
            push_label_change(&mut candidates, now_s, start, start - 60 * minutes + 1);
        }
        push_label_change(&mut candidates, now_s, start, start);
        push_label_change(&mut candidates, now_s, start, start + 60);
    }

    let next = candidates.into_iter().min()?;
    let seconds = u64::try_from(next - now_s).unwrap_or(u64::MAX);
    tick.checked_add(StdDuration::from_secs(seconds))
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

#[cfg(test)]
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
            Self::Aired => status_label(-60),
            Self::AiringNow => status_label(0),
            Self::Upcoming(seconds) => status_label(seconds),
        }
    }
}

/// The chip label for a number of seconds until (or since) the broadcast.
fn status_label(seconds: i64) -> SharedString {
    match seconds {
        ..=-60 => "Aired".into(),
        -59..=0 => "Airing now".into(),
        1..=59 => "In <1m".into(),
        60..=3599 => format!("In {}m", seconds / 60).into(),
        _ => format!("In {}h", seconds / 3600).into(),
    }
}

fn clock_label(time: Time) -> String {
    format!("{:02}:{:02}", time.hour(), time.minute())
}

/// Renders the week view for the selected day from the state's clock snapshot.
pub(crate) fn render(ui: &Entity<ScheduleUi>, cx: &mut Context<'_, AppShell>) -> impl IntoElement {
    let colors = cx.theme().colors;
    let state = ui.read(cx);
    let now = state.now;
    let today = state.today;
    let week = state.week;
    let selected = state.selected_day.min(week.len().saturating_sub(1));
    let selected_date = week.get(selected).copied().unwrap_or(today);
    let on_open = Rc::clone(&state.on_open);
    let rows: Vec<_> = state
        .rows
        .iter()
        .filter(|row| row.local.date() == selected_date)
        .collect();
    let header = week_header(ui, week, selected, cx);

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

    view.when(rows.is_empty(), |view| {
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
    .children(rows.into_iter().enumerate().map(|(index, row)| {
        let status = AiringStatus::from_seconds(row.local.unix_timestamp() - now.unix_timestamp());
        airing_row(index, row, status, Rc::clone(&on_open), cx)
    }))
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
    row: &ResolvedAiring,
    status: AiringStatus,
    on_open: OpenAction,
    cx: &App,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let id = row.input.id;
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
        .children(row.input.poster.as_ref().map(|url| {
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
                    Label::new(clock_label(row.local.time()))
                        .text_sm()
                        .text_color(colors.foreground),
                ),
        )
        .child(poster)
        .child(
            Label::new(row.input.title.clone())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_semibold(),
        )
        .child(
            Label::new(format!("EP {}", row.input.episode))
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
    fn next_label_change_hits_sub_minute_hour_and_start_boundaries() {
        let tick = Instant::now();
        for (now, start, expected_secs) in [
            // "In 1m" lasts until one second before the broadcast, not the
            // wall-clock minute; the hour label flips one second in as well.
            (
                time::macros::datetime!(2026-06-15 10:00:00 UTC),
                time::macros::datetime!(2026-06-15 10:01:00 UTC),
                1,
            ),
            (
                time::macros::datetime!(2026-06-15 10:00:00 UTC),
                time::macros::datetime!(2026-06-15 12:00:00 UTC),
                1,
            ),
            (
                time::macros::datetime!(2026-06-15 10:00:30 UTC),
                time::macros::datetime!(2026-06-15 12:00:00 UTC),
                3571,
            ),
            (
                time::macros::datetime!(2026-06-15 10:00:00 UTC),
                time::macros::datetime!(2026-06-15 10:00:30 UTC),
                30,
            ),
        ] {
            let rows = [row_at(start)];
            let deadline = next_label_change(now, tick, |_| UtcOffset::UTC, &rows).unwrap();
            assert_eq!(
                deadline.saturating_duration_since(tick),
                StdDuration::from_secs(expected_secs),
                "now {now}, start {start}",
            );
        }
    }

    #[test]
    fn next_label_change_uses_the_offset_at_local_midnight() {
        // Spring-forward at 07:00 UTC on March 8: midnight local is 07:00 UTC,
        // not 08:00 UTC computed with yesterday's offset.
        let transition = time::macros::datetime!(2026-03-08 07:00 UTC);
        let offset_at = |at: OffsetDateTime| {
            if at < transition {
                UtcOffset::from_hms(-8, 0, 0).unwrap()
            } else {
                UtcOffset::from_hms(-7, 0, 0).unwrap()
            }
        };
        let tick = Instant::now();
        let now = time::macros::datetime!(2026-03-07 20:00 UTC);
        let deadline = next_label_change(now, tick, offset_at, &[]).unwrap();
        assert_eq!(
            deadline.saturating_duration_since(tick),
            StdDuration::from_hours(11),
        );
    }

    fn row_at(at: OffsetDateTime) -> ResolvedAiring {
        ResolvedAiring {
            input: RowInput {
                id: 1,
                airing_at: i32::try_from(at.unix_timestamp()).unwrap_or_default(),
                title: "Airing media".to_owned(),
                poster: None,
                episode: 23,
            },
            local: at,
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
