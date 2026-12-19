//! Live counts shown as badges on sidebar items. See ARCHITECTURE §5.

use std::collections::HashMap;

use crate::Route;

/// How a badge is coloured. Ordered by strength, so a pill summing several
/// badges (the rail's "More") takes the strongest tone inside it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the rail draws every tone; a new one must not compile until it does"
)]
pub enum BadgeTone {
    /// Offline sync is active: informational, not a problem.
    Info,
    /// Active torrents are running: healthy activity.
    Success,
    /// Something waits for the user, such as an update to review.
    Accent,
    /// Something is wrong, such as a failing extension. Today's default.
    #[default]
    Danger,
}

/// A count and tone per route, shown as a pill on that route's sidebar item.
///
/// Held as an entity, so the shell redraws when a count changes. Real counts
/// (missing episodes, active torrents, queue size, extensions needing
/// action) come with their features; until then [`RailBadges::placeholder`]
/// fills the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RailBadges {
    counts: HashMap<Route, (u32, BadgeTone)>,
}

impl RailBadges {
    /// Made-up counts, so the badges can be seen before their features exist.
    pub fn placeholder() -> Self {
        let mut badges = Self::default();
        badges.set(Route::Schedule, 3);
        badges
    }

    /// The badge for `route`; `None` when it has no count or the count is 0.
    pub fn count(&self, route: &Route) -> Option<u32> {
        self.badge(route).map(|(count, _)| count)
    }

    /// The badge for `route` with its tone; `None` when it has no count or
    /// the count is 0.
    pub fn badge(&self, route: &Route) -> Option<(u32, BadgeTone)> {
        self.counts
            .get(route)
            .copied()
            .filter(|&(count, _)| count > 0)
    }

    /// Sets the count for `route` in the danger tone; 0 hides its badge.
    pub fn set(&mut self, route: Route, count: u32) {
        self.set_toned(route, count, BadgeTone::Danger);
    }

    /// Sets the count and tone for `route`; 0 hides its badge.
    pub fn set_toned(&mut self, route: Route, count: u32, tone: BadgeTone) {
        self.counts.insert(route, (count, tone));
    }
}

#[cfg(test)]
mod tests {
    use super::{BadgeTone, RailBadges};
    use crate::Route;

    #[test]
    fn a_zero_count_shows_no_badge() {
        let mut badges = RailBadges::default();
        badges.set(Route::Schedule, 2);
        assert_eq!(badges.count(&Route::Schedule), Some(2));

        badges.set(Route::Schedule, 0);
        assert_eq!(badges.count(&Route::Schedule), None);
        assert_eq!(badges.count(&Route::Home), None, "never set");
    }

    #[test]
    fn set_toned_keeps_the_semantic_tones() {
        let mut badges = RailBadges::default();
        badges.set_toned(Route::Sync, 1, BadgeTone::Info);
        badges.set_toned(Route::Torrents, 2, BadgeTone::Success);
        assert_eq!(badges.badge(&Route::Sync), Some((1, BadgeTone::Info)));
        assert_eq!(
            badges.badge(&Route::Torrents),
            Some((2, BadgeTone::Success))
        );
        badges.set_toned(Route::Sync, 0, BadgeTone::Info);
        assert_eq!(badges.badge(&Route::Sync), None, "0 hides Info too");
    }

    #[test]
    fn info_and_success_sit_below_accent_while_danger_is_strongest() {
        assert!(
            BadgeTone::Info < BadgeTone::Success,
            "success outranks info"
        );
        assert!(
            BadgeTone::Success < BadgeTone::Accent,
            "accent outranks success"
        );
        assert!(BadgeTone::Accent < BadgeTone::Danger, "danger is strongest");
    }

    #[test]
    fn each_badge_keeps_its_tone() {
        let extensions = Route::Extensions {
            tab: None,
            extension: None,
        };
        let mut badges = RailBadges::placeholder();
        assert_eq!(badges.badge(&extensions), None, "no placeholder count");
        badges.set_toned(extensions.clone(), 2, BadgeTone::Accent);
        assert_eq!(badges.badge(&extensions), Some((2, BadgeTone::Accent)));
        assert_eq!(
            badges.badge(&Route::Schedule),
            Some((3, BadgeTone::Danger)),
            "a plain count stays red"
        );
        assert!(BadgeTone::Danger > BadgeTone::Accent, "danger is stronger");
    }
}
