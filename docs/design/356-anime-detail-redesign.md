# Design note: the anime detail page (#356)

- Issue: [buildxlabs/autumn#356](https://github.com/buildxlabs/autumn/issues/356) — feat(ui): redesign the anime detail page using Seanime behavior
- Date: 2026-12-09
- Status: implemented on branch `t3/356-anime-detail`

## Problem

The anime preview/detail page was far from what the user wants: a weak layout and
no support for the tasks actually performed there. Before this change the page
read as a flat stack of hero, action row, metadata chips, cast list, poster card
and carousels. It did not lead with the artwork and title, did not present a
short synopsis and metadata as one coherent header, and buried the episode list
with progress and watch state one tab away from the facts the user opens the page
for.

## What the redesign keeps from the current page

The route, the tab model (`Overview · Library · Torrents`, #182 Q1) and the
store layer (`EntryStore`, `EntryEditor`, `EntryLibraryStore`,
`EntryTorrentStore`) are unchanged. This is a view-level redesign of the
existing Entry screen, not a new screen (AGENTS.md: surgical changes).

## The information architecture

The redesigned Entry page is, in reading order, these sections:

1. **Hero** — the clear title and artwork, the short synopsis and the primary
   save action.
   - Behavior source: Seanime's media page header/banner — full artwork backdrop
     with the cover poster drawn beside the title, primary and native/romaji
     titles, studio pill, metadata strip, genres, mean score, popularity, and a
     collapsible synopsis.
   - Autumn: `entry-hero-banner` (`HeroBannerData` now carries the cover poster;
     the backdrop falls back to an accent gradient when the banner is missing).
   - Autumn own wording: title, synopsis excerpt, "Save to Local list".

2. **Metadata strip** — status, season/year, format, episode count, runtime,
   studios, mean score, popularity, and the Local list label.
   - Behavior source: Seanime's header metadata strip.
   - Autumn: the info box below the hero; now lists every field the previous
     chip row dropped (runtime, status, score) and keeps the episode count.

3. **Actions bar** — source/provider actions: Play next episode, Stream episode
   N, Open local folder, Browse library files; plus the no-sources empty state
   (Add repository / Skip, #357).
   - Behavior source: Seanime's entry actions bar — open local folder, refresh
     metadata, match/unmatch local files, lock/unlock files, external provider
     links, watch-party trigger, plugin-injected actions.

4. **Characters & VA** — main cast with Japanese voice actors.
   - Behavior source: Seanime's characters section.

5. **Relations & Recommendations** — clickable carousels that open the related
   media's Entry.
   - Behavior source: Seanime's related/recommended media rows.

6. **Local list editor** — status, progress, score, start/complete dates, notes.
   - Behavior source: Seanime's entry editor entry point (status, progress, score,
     dates, repeats, notes, custom lists).

7. **Episode list with progress and watch state** — the Library tab's episode
   cards (watched, progress, in-library, filler, shelved) and the Torrents tab's
   rows (Stream, Choose, availability, watched/in-library pills, running stages).
   - Behavior source: Seanime's library episode list and torrent-stream episode
     list.

## Mapping to Seanime behavior (behavior only, no code/CSS/strings/assets copied)

| #356 section                | Seanime behavior it follows                                                                                      | Autumn implementation                                                      |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| Hero + poster               | Full-bleed artwork backdrop, cover poster beside title, synopsis                                                 | `ui-components::hero` with optional poster, accent-gradient fallback       |
| Metadata strip              | Status/season/year/format/duration/count metadata strip                                                          | `ui-screens::entry::info_box` chips                                        |
| Actions bar                 | Open local folder / refresh / match / lock / provider links / watch party / plugin actions; play-next and stream | `ui-screens::entry::actions_bar` + `entry_torrent` rows + no-sources state |
| Characters & VA             | Cast grid with Japanese VAs                                                                                      | `ui-screens::entry::characters_section`                                    |
| Relations & recommendations | Clickable related media cards                                                                                    | `ui-screens::entry::carousels`                                             |
| Local list editor           | Status/progress/score/dates/notes editor                                                                         | `ui-screens::entry::editor_section`                                        |
| Episode list                | Watched/progress pills, stream actions, missing banner, bulk actions                                             | `ui-screens::entry_library` + `ui-screens::entry_torrent`                  |

## Keyboard navigation

- Every button on the page is a `gpui-component` button with `tab_stop`, so Tab
  walks the page and Enter/Space activate the focused control. The header's
  artwork is decorative; the Save and source buttons carry the actions.
- The tab bar switches source tabs with the same keyboard activation.
- Back/forward keep using the router history, scroll restore and the titlebar
  buttons.

## Testing

Headless (`#[gpui_kit::test]`, `TestAppContext`, `TestWindowExt`) coverage added
on this branch:

- The redesigned hero + metadata + save action render on the open Entry.
- Clicking Save saves the draft.
- Focus + Enter/Space on the focused save control saves again (keyboard).
- Back closes the Entry back to the previous route (open/close).

## Licensing

Seanime is an AGPL-3.0 reference: this work takes behavior and information
architecture only. No code, CSS, strings or assets from it were copied; the
design note and the implementation wording are Autumn's own.
