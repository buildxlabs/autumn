//! The Schedule route: a local-time week view of airing episodes (#360).
//!
//! The airing data comes from the Discover store's Airing Schedule section,
//! which is loaded from AniList through the bridge. No fixture rows are
//! rendered in a normal build.

use std::rc::Rc;

use gpui_kit::{
    App, Context, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, Window,
    component::{ActiveTheme, Selectable as _, button::Button, label::Label},
    div, px,
};
use time::{Date, Duration as TimeDuration, OffsetDateTime, UtcOffset};
use ui_components::MediaCard;

use crate::discover::{DiscoverSection, DiscoverView, SectionEntries, media_card};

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

/// The local UTC offset, falling back to UTC where the OS cannot report it.
fn local_offset() -> UtcOffset {
    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC)
}

/// The seven days starting with today, in local time.
fn days(offset: UtcOffset) -> [Date; 7] {
    let today = OffsetDateTime::now_utc().to_offset(offset).date();
    std::array::from_fn(|index| {
        today + TimeDuration::days(i64::try_from(index).unwrap_or_default())
    })
}

/// The index of an episode's local airing day within `days`, if it is shown.
fn day_index(airing_at: i32, days: &[Date; 7], offset: UtcOffset) -> Option<usize> {
    let local = OffsetDateTime::from_unix_timestamp(i64::from(airing_at))
        .ok()?
        .to_offset(offset);
    days.iter().position(|day| *day == local.date())
}

/// How far along the airing is: upcoming time, or `Aired` once it passed.
/// `AiringEpisode` does not carry watch progress, so this is the schedule's
/// own progress field (#360).
fn airing_status(time_until_airing: i32) -> String {
    if time_until_airing <= 0 {
        "Aired".to_owned()
    } else if time_until_airing >= 3600 {
        format!("in {}h", time_until_airing / 3600)
    } else {
        format!("in {}m", time_until_airing / 60)
    }
}

/// The airing time as `HH:MM` in local time.
fn air_time(airing_at: i32, offset: UtcOffset) -> Option<String> {
    let local = OffsetDateTime::from_unix_timestamp(i64::from(airing_at))
        .ok()?
        .to_offset(offset);
    Some(format!("{:02}:{:02}", local.hour(), local.minute()))
}

/// Renders the week view for the selected day.
#[expect(
    clippy::too_many_lines,
    reason = "one method builds the day strip and each airing row"
)]
pub(crate) fn render(
    ui: &Entity<ScheduleUi>,
    discover: &Entity<DiscoverView>,
    cx: &mut Context<'_, AppShell>,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let offset = local_offset();
    let week = days(offset);
    let selected = ui.read(cx).selected_day.min(week.len() - 1);
    let day_ui = ui.clone();

    let discover = discover.read(cx);
    let schedule = discover.sections().iter().find_map(|section| {
        if section.kind == DiscoverSection::AiringSchedule {
            match &section.entries {
                SectionEntries::Schedule(entries) => Some(entries.as_slice()),
                _ => None,
            }
        } else {
            None
        }
    });

    let mut view = div()
        .id("schedule-screen")
        .size_full()
        .flex()
        .flex_col()
        .gap_4()
        .p_6()
        .bg(colors.background)
        .child(Label::new("Schedule").text_xl())
        .child(
            div()
                .id("schedule-days")
                .flex()
                .gap_2()
                .children(week.iter().enumerate().map(|(index, day)| {
                    let day_ui = day_ui.clone();
                    let active = index == selected;
                    Button::new(ElementId::Name(format!("schedule-day-{index}").into()))
                        .label(SharedString::from(format!(
                            "{} {}",
                            day.weekday(),
                            day.day()
                        )))
                        .selected(active)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            day_ui.update(cx, |ui, cx| ui.select(index, cx));
                        }))
                })),
        );

    let episodes: Vec<_> = schedule
        .unwrap_or_default()
        .iter()
        .filter(|episode| day_index(episode.airing_at, &week, offset) == Some(selected))
        .collect();

    if episodes.is_empty() {
        view = view.child(
            div()
                .id("schedule-empty")
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Label::new("Nothing airing on this day.").text_color(colors.muted_foreground),
                ),
        );
    } else {
        view = view.children(episodes.into_iter().enumerate().map(|(index, episode)| {
            let id = episode.media.anilist_id;
            let on_open = Rc::clone(&ui.read(cx).on_open);
            div()
                .id(ElementId::Name(format!("schedule-episode-{index}").into()))
                .flex()
                .items_center()
                .gap_4()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .p_3()
                .child(
                    MediaCard::new(
                        media_card(&episode.media),
                        ElementId::Name(format!("schedule-poster-{index}").into()),
                    )
                    .width(px(96.)),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Label::new(
                            episode
                                .media
                                .title
                                .english
                                .clone()
                                .or_else(|| episode.media.title.romaji.clone())
                                .unwrap_or_default(),
                        ))
                        .child(
                            Label::new(format!(
                                "EP {} · {}",
                                episode.episode,
                                air_time(episode.airing_at, offset).unwrap_or_default()
                            ))
                            .text_color(colors.muted_foreground),
                        )
                        .child(
                            Label::new(airing_status(episode.time_until_airing))
                                .text_color(colors.muted_foreground),
                        ),
                )
                .child(
                    Button::new(ElementId::Name(format!("schedule-open-{index}").into()))
                        .label("Open")
                        .on_click(move |_, window, cx| on_open(id, window, cx)),
                )
        }));
    }
    view
}

use crate::shell::AppShell;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airing_day_and_time_use_the_local_offset() {
        // 2026-01-01 00:30 UTC is 06:00 on 2026-01-01 at UTC+05:30.
        let offset = UtcOffset::from_hms(5, 30, 0).expect("a valid test offset");
        let at = 1_767_227_400;
        let week = days_for_test(
            offset,
            Date::from_calendar_date(2026, time::Month::January, 1).expect("a valid test date"),
        );
        assert_eq!(day_index(at, &week, offset), Some(0));
        assert_eq!(air_time(at, offset).as_deref(), Some("06:00"));
    }

    #[test]
    fn airing_status_shows_upcoming_or_aired_progress() {
        assert_eq!(airing_status(3600), "in 1h");
        assert_eq!(airing_status(900), "in 15m");
        assert_eq!(airing_status(-30), "Aired");
    }

    #[test]
    fn an_episode_outside_the_week_has_no_day() {
        let offset = UtcOffset::UTC;
        let week = days_for_test(
            offset,
            Date::from_calendar_date(2026, time::Month::January, 1).expect("a valid test date"),
        );
        assert_eq!(day_index(1_800_000_000, &week, offset), None);
    }

    fn days_for_test(_offset: UtcOffset, today: Date) -> [Date; 7] {
        std::array::from_fn(|index| {
            today + TimeDuration::days(i64::try_from(index).unwrap_or_default())
        })
    }
}
