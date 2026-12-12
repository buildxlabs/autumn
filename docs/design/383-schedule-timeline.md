# Design note: Schedule airing timeline (#383)

- Issue: [buildxlabs/autumn#383](https://github.com/buildxlabs/autumn/issues/383)
- Date: 2026-12-10

## Problem

Schedule used full media cards in a vertical list. The card badges and hover
popup competed with the broadcast time, episode number, and action.

## Timeline layout

The header shows today's local date and seven day buttons starting with today.
The selected day uses the theme's accent.

| Part        | Purpose                                                         |
| ----------- | --------------------------------------------------------------- |
| Time column | Accent dot and a 24-hour local broadcast time, such as `14:30`. |
| Poster      | Small cover thumbnail; a quiet placeholder when unavailable.    |
| Media       | Title and an `EP 23` pill.                                      |
| Status      | Themed chip: `Aired`, a countdown, or `Airing now`.             |
| Action      | `Open details` opens the anime entry.                           |

Hovering a row adds the theme's accent wash. The poster has no hover popup or
media-card badges.

## Time and empty days

The airing feed is grouped by local date and the selected day's rows are
sorted by local clock time. Each broadcast uses the local offset for its own
timestamp, including across daylight-saving changes. Broadcasts that share a
clock time are ordered by their actual airing instant. Undated or invalid
broadcasts are excluded; a day without rows says “Nothing airing on this day.”

The status is calculated from the scheduled start and a clock snapshot held
by the screen, not from the wall clock at each render. Broadcast offsets are
resolved when the airing feed or the local zone changes; a cancellable timer
then redraws at the next status, label or local-date transition, including a
zone that springs forward past midnight. `Airing now` marks the first minute
from the scheduled start; the airing feed supplies no broadcast duration.

## Seanime behavior

Seanime's weekly airing calendar and local broadcast times inform the day
strip and time column. Seanime also surfaces missing episodes separately from
the calendar. This change keeps the same distinction: `Aired` describes a
broadcast, and missing-episode checks and actions belong to the library.
This was an AGPL behavior-only reference; no source code, CSS, strings, or
assets were copied.

## Tests

Headless tests exercise the accent on the selected day, the empty state, the
row order, the hover wash, and the route opened by `Open details`. The order is
also tested across a repeated hour at the end of daylight saving time, a zone
change moves rows to the new local day, and a controlled clock advances a row
through `In <1m` → `Airing now` → `Aired` without a click. The deadline helper
is tested at its sub-minute, hour and midnight boundaries, including a date
change that skips midnight (America/Santiago).
