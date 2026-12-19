# Seanime UI/UX learning pass — prioritized improvements for Autumn

Seanime is AGPL-3.0. Everything below is **behavior and ideas only**: no code,
CSS, strings or assets from Seanime were copied into Autumn. Autumn stays
GPL-3.0-only.

## How this was inspected

- The live app at `http://localhost:43211/` was reachable (SPA, `200 OK`). The
  in-app browser was **not attached** (`browser.tabs.list` → `connected:false`),
  so the first pass below is **not visually confirmed**. Findings in that pass
  come from the shipped front-end assets plus the repo's own research.
- Fetched from the server: `index.html`, `/static/js/index.b2737e04.js`,
  `/static/js/3747.a250afef.js`, `/static/css/index.10cae06d.css` and all 105
  lazy JS chunks under `static/js/async/` (plus 18 async CSS chunks) — ~9 MB.
  Screen code was mapped by route string, component label, UI text and Tailwind
  class. Corroborated against `docs/research/SEANIME_UI_SPEC.md` and
  `docs/research/seanime-complete-master-feature-list-backend-ui-ux.md`.
- A second pass on 2026-12-19 **did** render the live app through this thread's
  preview browser. Screenshots were captured to the session's browser-artifact
  directory (not into the repo, and not copied into Autumn). That pass is
  recorded as **[visual] = VISUALLY CONFIRMED** below. Seanime is AGPL-3.0:
  only behavior, layout and interaction ideas were observed; no code, CSS,
  strings or assets were copied.
- Evidence legend: **[visual]** = rendered screenshot/snapshot of the live app;
  **[asset]** (ASSET-DERIVED) = string/class/token in the shipped JS/CSS;
  **[research]** (RESEARCH-ONLY) = in the repo's spec but not re-verified;
  **[inferred]** = reasoned from those, not confirmed visually.

### Visually confirmed screen pass (2026-12-19)

The preview browser rendered these screens at 1280×800. Every row is
**[visual] = VISUALLY CONFIRMED**; the Autumn column was read from
`crates/ui-screens`, `ui-components`, `ui-state` and `ui-theme` in this
checkout. Nothing here is a claim about a screen that was not rendered.

| Screen                  | What Seanime actually renders **[visual]**                                                                                                                                                                                                                                                                                                                                                                                                                                                                 | Autumn today                                                                                                                                                                           | Concrete gap                                                                                                                                                      |
| ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Home / Discover         | Full-bleed animated banner with slide ticks; 320×500 poster + title/genres/score/12-episode count/long synopsis/Preview; floating bottom-right **Scan** pill plus an icon-only settings button; "Your home screen is empty" with a single "Scan your anime library" CTA; "Trending Right Now" genre pills and a hidden-scrollbar poster rail. On card hover the poster expands into a popup with `0/12`, studio subtitle, season/format and a full-width **Watch** button, plus `+` and heart-score pills. | `home.rs` has a toolbar with Scan and Scan Summaries, widgets and a carousel; `media_card.rs` has a hover popup with title/detail and "Open details", and a progress pill on the card. | The popup is informational, not actionable: no **Watch**/`x of y` progress in the hover popup. No single obvious "customize this dashboard" control next to Scan. |
| Schedule                | "Release schedule" + "Based on your anime list"; a month calendar with Mon–Sun header, prev/next arrows, a gear, and today circled in white.                                                                                                                                                                                                                                                                                                                                                               | `schedule.rs` compact airing timeline (#383), no month grid.                                                                                                                           | Explicit empty-day copy and a local-time label are still missing; keep the timeline layout (#383).                                                                |
| Advanced Search         | "Discover series", "Highest rated shows"; pill filters: Anime, Highest score, All genres/tags/formats/seasons, Timeless, All statuses/scores, Adult.                                                                                                                                                                                                                                                                                                                                                       | `search.rs` + `search_catalog.rs` with filters and shared EmptyState (#387)                                                                                                            | Filter row is present; no new work.                                                                                                                               |
| My Lists                | Anime/Manga switch, "All lists", genres/tags/sort/format/status/season/Timeless/Adult filters.                                                                                                                                                                                                                                                                                                                                                                                                             | `lists.rs`, `lists_source.rs` with status tabs and quick editor.                                                                                                                       | Status tabs exist; no evidence of a distinct styled empty state for an empty list.                                                                                |
| Entry / detail          | Banner + poster, `0/12` progress, score, studio, broadcast season, synopsis, Trailer and "Download batch / 12 episodes"; sections "Local library", "Torrent streaming", "Auto-select", twelve episode rows with titles and descriptions, then Characters / Relations / Recommendations.                                                                                                                                                                                                                    | `entry.rs` with tabs and redesigned detail (#356); `entry_library.rs`, `entry_torrent.rs`.                                                                                             | Add a batch-download affordance next to the stream actions; ensure source tabs expose the same vocabulary.                                                        |
| Torrent list / client   | "Active torrents" + "See torrents currently being downloaded or seeded" and a "qBittorrent Web UI" button; no per-row controls in this empty session.                                                                                                                                                                                                                                                                                                                                                      | `torrents.rs` rows with pause/resume, copy magnet, remove, match & play; ad-hoc "No downloads" label.                                                                                  | The empty state is plain text, not the shared `EmptyState` with a title, why, and next action.                                                                    |
| Debrid                  | Centered illustration + "Debrid not enabled" + "Debrid service is not enabled or configured" — a full-screen instructive state.                                                                                                                                                                                                                                                                                                                                                                            | Phase 5 screen not yet built; `entry.rs` hides stream actions until a source exists (#372).                                                                                            | When built, replace inert controls with the instructive state.                                                                                                    |
| Auto Downloader         | "Rules / Profiles / Queue / Settings" tabs; amber warning banner "The auto downloader is currently disabled. Enable it here."; "+ New Rule", "Check RSS feed", "No rules".                                                                                                                                                                                                                                                                                                                                 | Phase 6 screen not yet built.                                                                                                                                                          | Queue must distinguish automatic vs "manual action required" (#P1-15).                                                                                            |
| Scan Summaries          | "Scan summaries" + "View the logs of your latest scans" + "No scan summaries available".                                                                                                                                                                                                                                                                                                                                                                                                                   | `scan_summaries.rs` master/detail with a bare "No scan has run yet" label.                                                                                                             | Same shared-empty-state gap as Downloads.                                                                                                                         |
| Extensions              | Installed / Marketplace tabs, "Check for updates" and "Add extensions", grouped sections "Anime torrents", "Manga", "Online streaming" with per-extension description, version, author and language tags; rail badge shows red `1`.                                                                                                                                                                                                                                                                        | `extensions.rs` tabs and search (#389/#393), per-extension detail and update review; semantic rail badge tones (#388).                                                                 | Installed list has no category grouping or installed-level bulk actions beyond update check.                                                                      |
| Settings                | Vertical tab rail (App, User Interface, Library, Playback, … Logs & Cache) and a persistent **Save** button; "General app settings", grouped sections, version line and "Open Data directory", "Record an issue".                                                                                                                                                                                                                                                                                          | `shell/settings.rs` with an icon sidebar (#362) and per-tab save callbacks.                                                                                                            | No unsaved-changes signal that survives tab switches; sticky Save affordance differs.                                                                             |
| Sync / Offline          | "Not authenticated — This feature is only available for authenticated users."                                                                                                                                                                                                                                                                                                                                                                                                                              | Phase 8; rail item exists.                                                                                                                                                             | When built, use an explicit prerequisite state instead of a dead screen.                                                                                          |
| Custom Sources          | "Select a source", Anime, "Search titles…", "Select a source to view its content".                                                                                                                                                                                                                                                                                                                                                                                                                         | Phase 8.                                                                                                                                                                               | When built, show the same empty-prompt state.                                                                                                                     |
| Command palette         | Centered dialog, input "Type a command or input...", `Navigation` section containing **Go back** and **Go forward**, dimmed background.                                                                                                                                                                                                                                                                                                                                                                    | `palette.rs` with slash modes, routes, search; placeholder "Go to a page, or type / for search modes"; no back/forward entries (grep: no "Go back").                                   | Add a grouped Navigation section with router back/forward entries and a clearer input hint; use our own wording, not Seanime's.                                   |
| Sidebar / rail          | 80px icon rail; hover shows a tooltip label ("Schedule"); icons highlight; extensions badge is a red `1`; bottom group has extensions, offline, settings, avatar.                                                                                                                                                                                                                                                                                                                                          | `rail.rs` with hover-expand, semantic badge tones (#388), More overflow.                                                                                                               | No new work for the rail itself; keep the semantic tones.                                                                                                         |
| Badges, colors, spacing | `#070707` canvas, `#0B0B0B` paper, hairline borders, `#6152DF` accent, 8px radii, white progress/score pills, purple streaming badges; generous 24–32px page padding.                                                                                                                                                                                                                                                                                                                                      | Same tokens (ARCHITECTURE §5, purple accent #384).                                                                                                                                     | No palette work; the gap is interaction layers, not color.                                                                                                        |

### Screen → chunk map (for reviewers)

| Screen                            | Evidence                                                                                                                                                                                    |
| --------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Home / Discover                   | `6786` — home widget descriptions, "Home Settings", "Local Anime Library", carousel sorts; Discover carousels in `5904`, `9004` **[asset]**                                                 |
| Advanced Search / command palette | `7322` — "Advanced Search", `/anime [title]`, `/library [title]`, `/magnet`, "Type a command or input...", "Go back/forward" **[asset]**                                                    |
| My Lists / cards                  | `6786`, `9195` — status filters, `group-hover/media-entry-card:opacity-100`, `group-hover/episode-card` **[asset]**                                                                         |
| Entry / detail                    | `9195`, `9741` — banner classes, entry actions, episode cards, hover popup **[asset]**                                                                                                      |
| Schedule                          | `1643` — "No episodes scheduled for today", "Week starts on", date picker **[asset]**                                                                                                       |
| Library Explorer / Scan Summaries | `9741`, `7705`, `8405` — "Super update", "Resolve unknown media", match/unmatch/ignore/lock, "Scan progress/Scan status" **[asset]**                                                        |
| Torrent list/client               | `6555` — "No active torrents", "Nothing to see", speed/ETA/status, "Drop torrent"; settings `8405` **[asset]**                                                                              |
| Debrid dashboard                  | `6555` — "Debrid not enabled", transfer list **[asset]**                                                                                                                                    |
| Auto-downloader                   | `8863` — rules/profiles, "Most likely"/"Exact match", "min. delay", "Manual action required", "Recent releases" **[asset]**                                                                 |
| Playlists                         | `9195`, `9741` — "Add to Playlist", "Playlist created/updated/deleted" **[asset]**                                                                                                          |
| Extensions                        | `4109`, `2785`, `3759` — Installed/Marketplace/Repositories/Playground, "Install all", "Update all", "Permissions required", error details **[asset]**                                      |
| Settings                          | `8405` — "General app settings", "Desktop client settings", Playback, Library, Debrid, Auto Downloader, Home Screen, Theme, Schedule, Network, Storage, Logs, Updates, Advanced **[asset]** |
| Offline / Sync                    | `9195` — "Added media for offline syncing", "Offline mode enabled/disabled", "Syncing local data..." **[asset]**                                                                            |
| Custom Sources                    | `3067`, `4109` — "Custom Source" provider type **[asset]**                                                                                                                                  |
| Sidebar / rail                    | `9741` — "Open main menu", "Anime Library", badges; `7322` command palette **[asset]**                                                                                                      |

### Design-token cross-check (live CSS)

Live `.dark,[data-mode=dark]` defines `--background:#070707`, `--paper:#0b0b0b`,
`--paper-lighter:#0d0d0d`, `--border:#ffffff1a`, `--muted:#fff6`,
`--muted-highlight:#fff9`, `--subtle:#ffffff0f`, `--subtle-highlight:#ffffff14`,
`--radius/--radius-md:.5rem`. Brand ramp `--color-brand-500` = `97 82 223`
(**#6152DF**), `--brand` = brand-300 `#C7C2FF`. **[asset]**

These are already Autumn's tokens (ARCHITECTURE §5: `#070707`, `#0B0B0B`,
`#0D0D0D`, `rgba(255,255,255,0.10)`, `#6152DF`, 8px). Autumn also already
shipped purple-accent, card hover/pills, Schedule timeline and detail redesign
(#381–#383, #356). **The gap is not the palette or the headline screens — it is
the smaller interaction layers (empty states, progress affordances, feedback,
live badges, and the finer settings/extension management).** Priorities below
reflect that.

## Visually confirmed screen pass (2026-12-19)

The preview browser rendered `http://localhost:43211/` at 1280×800. Every row
below is **[visual]** — a rendered screenshot or accessibility snapshot, not an
asset guess. Screenshots live in the session's browser-artifacts directory;
none were copied into the repo. Screen-by-screen observations:

| Screen                   | What is actually on screen                                                                                                                                                                                                                                                                                                                                      | Concrete Autumn gap                                                                                                                                                 |
| ------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Home / Discover          | Full-bleed rotating banner with cover, title, genres, score pill, episode count, synopsis and **Preview**; a floating bottom-right toolbar with **Scan** and a sliders/customize button; **"Your home screen is empty"** with a **Scan your anime library** CTA; "Trending Right Now" with 18 inline genre pills and an 11-dot carousel indicator. **[visual]** | Autumn Home has a scan toolbar but no empty dashboard CTA of the same clarity and no genre-filter strip on the trending carousel.                                   |
| Media card hover         | The poster expands into a popup card: progress **0/12**, title, studio, season/format, a prominent **Watch** button, an add button and a score pill; purple availability badges sit on non-hovered posters. **[visual]**                                                                                                                                        | Autumn's `MediaCard` hover popup has a thumbnail, title, one metadata line and a single "Open details" action; it does not expose progress or a direct play action. |
| Advanced Search          | "Discover series", 8 pill filters (Anime, Highest score, All genres/tags/formats/seasons, Timeless, All statuses/scores) plus Adult. **[visual]**                                                                                                                                                                                                               | Autumn's Advanced Search filters exist; the compact pill row and genre/tag breadth are the target polish.                                                           |
| My Lists                 | Anime/Manga toggle and 8 pill filters above the grid. **[visual]**                                                                                                                                                                                                                                                                                              | Autumn's Lists has status tabs and quick edit; the filter-pill vocabulary is thinner.                                                                               |
| Schedule                 | Month calendar titled **December 2026**, Mon–Sun columns, "Based on your anime list", month arrows and a settings gear; the current day is a filled white circle; empty days are truly empty. **[visual]**                                                                                                                                                      | #383 shipped a compact timeline; it should add explicit empty-day copy and a local-time/week-start label.                                                           |
| Entry / detail           | Banner with cover, title, studio, score, total episodes, synopsis, **Trailer** and **Download batch / 12 episodes**; sections **Local library**, **Torrent streaming**, **Auto-select**, 12 episode rows, then Characters / Relations / Recommendations. **[visual]**                                                                                           | Autumn's detail redesign (#356) has the header and tabs; the one-click batch action and per-source section headings are weaker.                                     |
| Library / Scan Summaries | "Scan summaries", "View the logs of your latest scans", **"No scan summaries available"**. **[visual]**                                                                                                                                                                                                                                                         | Autumn's Scan Summaries uses a bare "No scan has run yet" label, not the shared `EmptyState` with a next action.                                                    |
| Torrent list / client    | "Active torrents", "See torrents currently being downloaded or seeded", **qBittorrent Web UI** button; when empty, no rows. **[visual]**                                                                                                                                                                                                                        | Autumn's Downloads renders ad-hoc "No downloads" text instead of the shared `EmptyState`.                                                                           |
| Debrid                   | Centered illustration, **"Debrid not enabled"** and "Debrid service is not enabled or configured" — a teaching empty state, not inert controls. **[visual]**                                                                                                                                                                                                    | #372 already hides stream actions; the Debrid dashboard's empty state should use the same two-line pattern.                                                         |
| Auto-downloader          | Rules / Profiles / Queue / Settings tabs, an amber **"The auto downloader is currently disabled. Enable it here."** banner, **New Rule**, **Check RSS feed** and **"No rules"**. **[visual]**                                                                                                                                                                   | Autumn's Phase 6 screen should carry the disabled banner with a direct link and an explicit queue "manual action required" state.                                   |
| Extensions               | Installed / Marketplace tabs; **Check for updates** and **Add extensions**; installed providers grouped under **Anime torrents**, **Manga**, **Online streaming** with name, description, version and author; a red **1** badge on the rail item. **[visual]**                                                                                                  | Autumn has the tabs and #393's installed search; it does not yet group installed providers by category or show bulk-update affordances in the header.               |
| Settings                 | A vertical 17-item tab rail, version/platform line, and a persistent **Save** button at the bottom of the page. **[visual]**                                                                                                                                                                                                                                    | Autumn has the icon sidebar (#362) but no unsaved-changes signal or sticky save affordance.                                                                         |
| Offline / Sync           | **"Not authenticated"** / "This feature is only available for authenticated users." **[visual]**                                                                                                                                                                                                                                                                | Autumn's Sync screen should use the same "why + what to do" empty-state shape for account-free users.                                                               |
| Custom sources           | Source dropdown, Anime filter, title search, **"Select a source to view its content"**. **[visual]**                                                                                                                                                                                                                                                            | Autumn's Phase 8 Custom Sources screen should mirror the select-then-search flow.                                                                                   |
| Command palette          | Centered dialog, input **"Type a command or input..."**, **Navigation** group with **Go back** / **Go forward**. **[visual]**                                                                                                                                                                                                                                   | Autumn's palette has a flat ungrouped list and no Back/Forward commands.                                                                                            |
| Rail / badges            | 80px icon rail; hovering an icon shows a dark tooltip ("Schedule"); extensions carries a red count badge; the bottom system group is pin-separated. **[visual]**                                                                                                                                                                                                | #391 added semantic tones; the tooltip and badge placement are the current target.                                                                                  |

Nothing above was copied verbatim into Autumn: strings, layout ideas and
interaction patterns were observed only. The "no browser attached" note in the
first pass remains true for `browser.tabs.list`; the visual pass used the
thread's preview browser instead.

## Prioritized improvements

Priority: **P0** = high value / low risk, adopt soon; **P1** = meaningful, plan
into the relevant phase; **P2** = polish, opportunistic.

---

### P0-1 — "Add to Playlist" on the media card hover/context menu

- **Seanime behavior:** card hover popup and right-click menu include "Add to
  Playlist" alongside open-entry / open-folder / refresh metadata; "Playlist
  created/updated/deleted" toasts exist. **[asset]** `9195`, `9741`; **[research]**
  §5, §8 Playlists.
- **Why:** Autumn has a Playlists sheet (ROADMAP Phase 6) but the fastest way to
  build a binge queue in Seanime is straight from any card. Without this the
  feature is stranded in its own screen.
- **Autumn screen:** `ui-screens` media card (Home/Discover/Search/Lists) and the
  Playlists sheet. `ui-components` hover popup/context menu.

### P0-2 — A true "nothing here yet" empty state on every list screen

- **Seanime behavior:** distinct, styled empty copy — "No active torrents" /
  "Nothing to see" (`6555`), "No episodes scheduled for today" / "No episodes
  are scheduled for this day" (`1643`), "No results", "No items", "No providers
  found", "No extensions found", "No ignored files" (`6786`, `8405`, `8863`,
  `4109`). Each pairs an icon, a short sentence and the action that fixes it.
  **[asset]**
- **Why:** Autumn's screens (Downloads, Schedule, Search, Extensions, Lists)
  currently fall back to blank regions when there is no data. Seanime's empty
  states tell the user _why_ and _what to do next_ — especially important for
  account-free users on first run.
- **Autumn screen:** all `ui-screens` list views; a shared `EmptyState` widget in
  `ui-components`.

### P0-3 — Live, per-item semantic status colors on the sidebar badges

- **Seanime behavior:** badges are color-coded by meaning, not just counts:
  red for missing episodes / auto-downloader queue / extension issues, green for
  active+seeding torrents, blue for offline sync, pulsing red for extension
  updates, pulsing green for connected watch party. **[asset]** `9741` badge
  strings; **[research]** §2. Autumn's ARCHITECTURE §5 already specifies a badge
  per rail item and an extension badge that is "red on failure, accent
  otherwise" — this extends that convention consistently.
- **Why:** a single accent-colored count cannot distinguish "2 updates" from
  "2 failures" or "3 missing episodes" from "3 seeding". Color is the fastest
  signal on a 64px icon rail.
- **Autumn screen:** `ui-components` sidebar rail; `ui-state` stores (existing
  badge counts in torrent/search/extensions/sync).

### P0-4 — Toast feedback for every mutating action

- **Seanime behavior:** a small toast fires for nearly every mutation —
  "Rule created/updated/deleted", "Profile created", "Playlist created",
  "Files locked/unlocked", "Metadata saved", "Config saved successfully",
  "Extension enabled/disabled", "Settings saved", "Syncing local data...".
  **[asset]** `9195`, `6786`, `2785`, `8405`.
- **Why:** in a desktop app with no page reload, silent state changes are
  ambiguous. Seanime's toasts confirm the write and name the object affected.
  Autumn has a notification primitive; this is about applying it uniformly.
- **Autumn screen:** `ui-state` event pump → `ui-screens`/`ui-components`
  notifications, for library bulk actions, rules, playlists, settings and
  extensions.

### P0-5 — Hide secondary chrome until a source/config exists

- **Seanime behavior:** stream actions are hidden until a provider exists;
  "Add missing extensions — No torrent providers installed." sits inline where
  the results would be; "Debrid not enabled — Debrid service is not enabled or
  configured" replaces the dashboard. **[asset]** `6786`, `6555`, `4109`;
  covered in part by Autumn #357.
- **Why:** the empty-source state is a teaching moment. Autumn's Torrent/Debrid/
  Online entry tabs should name the missing prerequisite and link to the exact
  Settings/Extensions location rather than rendering an inert control.
- **Autumn screen:** Entry Torrent/Debrid/Online tabs, Debrid dashboard,
  Downloads screen — `ui-screens`.

---

### P1-6 — Home toolbar with library actions + per-widget customization

- **Seanime behavior:** a floating Home toolbar exposes Scan Library (with live
  progress + unmatched indicator), Library Explorer, Playlists, bulk/missing
  episodes and "Customize Home"; the Home Settings modal drag-reorders, adds,
  removes and configures 15 widget types (grid/carousel, per-widget filters).
  **[asset]** `6786` ("Home Settings", widget descriptions, "Home layout
  updated"); **[research]** §4. Autumn Phase 1 ships 7 fixed widgets and Phase 8
  the modular Home — this is the target shape.
- **Why:** groups the library-oriented actions where users look for them
  instead of burying them in the sidebar and Settings, and makes Home feel like
  the user's dashboard.
- **Autumn screen:** Home screen (`ui-screens`), Home settings dialog, Library
  Explorer/Scan Summaries entry points. ROADMAP Phase 8 (modular Home).

### P1-7 — Carousel interaction polish: drag, arrows, Alt+wheel, hidden scrollbars

- **Seanime behavior:** horizontal carousels support click-and-drag, left/right
  arrows, Alt+Mouse-Wheel, and hide their scrollbar; the sidebar Back button
  reveals Forward on hover. **[asset]** `flex flex-1 cursor-grab
  active:cursor-grabbing` and arrow/hover classes in `7322`, `9195`;
  **[research]** §4, §2.6.
- **Why:** these are the small things that make a poster rail feel native.
  Autumn already has carousel drag/arrows/Alt-wheel in its component spec; this
  is the remaining hidden-scrollbar and back/forward-on-hover affordance.
- **Autumn screen:** `ui-components` carousel; `ui-state` router back/forward.

### P1-8 — Global top indefinite loader during background work

- **Seanime behavior:** an ultra-thin progress line pinned to the top edge
  appears during background fetches/scans, with a rate-limit cooldown indicator.
  **[research]** §2; **[asset]** `index.js` top-loader strings.
- **Why:** an account-free library scan or an AniList refresh can take seconds;
  a global, non-blocking progress line explains the wait without a modal.
  Autumn already has an indefinite loader — this asks for it to be wired to
  scan/sync/rate-limit events globally.
- **Autumn screen:** `AppShell` top chrome (`ui-screens`/`ui-components`), driven
  by `ui-state` events.

### P1-9 — Quick editor on cards and list rows (no navigation)

- **Seanime behavior:** My Lists and cards expose an inline quick-edit modal for
  status/score/progress; cards reveal List/Score/Progress editors on hover.
  **[asset]** `6786` ("No options found" editor, status sorts); **[research]** §5,
  §8 My Lists.
- **Why:** the common action (advance progress, change status) should not leave
  the current grid. Autumn's My Lists quick editor exists at row level; extend
  the same editor to the card hover popup.
- **Autumn screen:** My Lists screen, `ui-components` media card hover popup,
  `ui-state` tracker commands.

### P1-10 — Episode cards: watched checkmark, continuity bar, filler badge

- **Seanime behavior:** modern episode cards show a bottom-edge watched
  checkmark/continuity progress bar, a filler badge, episode-number pill, and
  optional local filename badge; spoiler protection can independently blur the
  thumbnail, mask the title and hide the description while exempting the next
  episode. **[asset]** `9195` (`group-hover/episode-card`); **[research]** §5.
- **Why:** these signals are how a user decides _which_ episode to play next.
  Autumn's Entry Library tab has episode cards; the continuity bar and filler
  badge should be visible at a glance, and spoiler toggles are a Phase 8 item.
- **Autumn screen:** Entry Library tab (`ui-screens`), `ui-components` episode
  card, Settings → Appearance/Spoilers.

### P1-11 — Settings: sticky Save bar + unsaved-changes signal

- **Seanime behavior:** settings use a sticky save button and apply changes live
  without restart. **[research]** §9; **[asset]** `8405` ("Settings saved",
  "UI settings saved", "Playback settings updated").
- **Why:** Autumn's ROADMAP Phase 8 calls for an unsaved-changes bar. Seanime's
  pattern — a persistent save affordance plus a success toast — prevents the
  user losing edits when navigating between tabs.
- **Autumn screen:** Settings shell (`ui-screens`), `ui-theme` live reload.

### P1-12 — Extensions: search, bulk install/update, permission & error summaries

- **Seanime behavior:** Installed tab has "Search installed extensions...",
  "Check for updates", "Update all", "Install all"; detail view shows
  "Permissions required", "Incompatible with this version of Seanime", and a
  readable "Error details" panel; categories are Anime/Manga Torrent Provider,
  Online Streaming Provider, Custom Source. **[asset]** `4109`, `3759`, `2785`.
- **Why:** Autumn's Extensions screen (#313–#316) has Installed/Marketplace/
  Repositories/Playground and update review, but bulk actions and an at-a-glance
  compatibility/permission summary reduce click work and confusion when a
  provider misbehaves.
- **Autumn screen:** Extensions tabs and detail sheet (`ui-screens`).

### P1-13 — Library Explorer: inline match/unmatch/ignore/lock + metadata edit

- **Seanime behavior:** the file tree offers Match, Unmatch, Ignore, Un-ignore,
  Lock/Unlock (all), Delete, "Open in explorer", "Preview anime", "Resolve
  unknown media", "Super update", and a structured metadata edit rule builder
  (episode/AniDB conditions, numbering patterns like "Pad with zeros").
  **[asset]** `9741`, `6786`, `7705`.
- **Why:** Autumn's Library Explorer is a tree with lock/unlock/re-match/rename/
  delete; Seanime co-locates the _fix_ actions with the offending file and
  offers bulk variants, which shortens the scan→fix loop.
- **Autumn screen:** Library Explorer, Scan Summaries (`ui-screens`), bulk actions
  in `ui-state`.

### P1-14 — Torrent list: status-aware rows and empty state

- **Seanime behavior:** a real-time table of active torrents with progress bars,
  download/upload speed, ETA, ratio, peers/seeds, size, and one-click Pause/
  Resume/Delete/Open Folder; empty state "No active torrents". **[asset]** `6555`
  (speed/ETA/status, "Remove torrent", "Drop all torrents"); **[research]** §8.
- **Why:** Autumn's Downloads screen (renamed in #359) shows live badges but
  should expose per-row controls and explicit status vocabulary so the user can
  manage a session without leaving the screen.
- **Autumn screen:** Downloads/Torrent list (`ui-screens`), `ui-state`
  torrent store.

### P1-15 — Auto-downloader: queue with explicit "manual action required"

- **Seanime behavior:** rules/profiles plus a Queue & History tab where delayed
  torrents await Approve/Reject, with a distinct "Manual action required" state;
  comparison modes "Most likely"/"Exact match", min delay and "Download
  episodes immediately" toggle. **[asset]** `8863`.
- **Why:** an automation is only trustworthy if its pending decisions are
  visible and actionable. Autumn's auto-downloader (Phase 6) should surface the
  same distinction between automatic and manual items.
- **Autumn screen:** Auto-Downloader rules/profiles/queue (`ui-screens`).

---

### P2-16 — Airing Schedule: local-time clarity with empty days

- **Seanime behavior:** weekly/monthly calendar in the user's local time, with
  "No episodes scheduled for today" and "No scheduled episodes for this day",
  week-start setting, and a missing-episodes panel with one-click actions.
  **[asset]** `1643`; **[research]** §8. Autumn #383 shipped a compact airing
  timeline — keep that layout, add the explicit empty-day copy and local-time
  label.
- **Autumn screen:** Schedule (`ui-screens`).

### P2-17 — Custom Sources management screen

- **Seanime behavior:** create non-AniList entries with custom title, cover,
  episode count and local file bindings. **[research]** §8; **[asset]** `3067`.
  Autumn schedules this for Phase 8.
- **Autumn screen:** Custom Sources (`ui-screens`), custom-source provider
  adapter (`extensions`).

### P2-18 — Offline/Sync: explicit snapshot selection and status

- **Seanime behavior:** select entries to snapshot for offline use, toggle
  Offline Mode, inspect local storage usage; sidebar badge while syncing.
  **[asset]** `9195` ("Added media for offline syncing", "Removed offline data",
  "Syncing local data...", "Offline mode enabled/disabled"); **[research]** §8.
- **Autumn screen:** Sync screen and offline sidebar (`ui-screens`), engine
  offline sync. ROADMAP Phase 8.

### P2-19 — Debrid dashboard: cached/active transfers and file browser

- **Seanime behavior:** active/cached downloads, one-click download-to-library,
  a file browser for multi-file torrents and cleanup controls; a clear
  "Debrid not enabled" state. **[asset]** `6555`; **[research]** §8. Autumn's
  Debrid dashboard is Phase 5.
- **Autumn screen:** Debrid dashboard (`ui-screens`), `debrid` engine module.

### P2-20 — Error explainer for cryptic failures

- **Seanime behavior:** an Error Explainer modal turns raw network/player/torrent
  errors into actionable steps, alongside an anonymized issue recorder.
  **[research]** §8 Diagnostics; **[asset]** `7322` ("Add a description of
  what you're experiencing", rrweb recording strings).
- **Why:** Autumn's Phase 8 diagnostics include an error explainer and issue
  bundle; the idea worth adopting is pairing the raw error with _one concrete
  next step_. (No telemetry: Autumn's bundle stays local and anonymized.)
- **Autumn screen:** diagnostics/error modal (`ui-screens`).

---

## Out of scope from this pass

- Anything Manga — excluded from Autumn by ROADMAP.
- Seanime's built-in browser video player, transcoding, server port/host/CORS,
  custom CSS, webview plugins and Nakama watch party — out of scope for Autumn
  (ARCHITECTURE §1, ROADMAP §4 "Out of scope", D5).
- Anything owned by existing work: #352–#365, #381–#383 (keybinds, card details,
  detail redesign, onboarding, Downloads rename, Schedule timeline, Extensions
  white bar, Settings sidebar, Account page, local-files popup, purple accent,
  card pills/hover), plus open #320 and #278.

## New items derived from the visual pass

These refine the list above; both are bounded UI-only changes.

### P0-21 — Shared, actionable empty states on Downloads and Scan Summaries

- **Seanime behavior:** "No active torrents" and "No scan summaries available"
  are full, centered states with a clear reason and the control that fixes
  them. **[visual]**
- **Autumn today:** `torrents.rs` renders a bare "No downloads" label;
  `scan_summaries.rs` renders a bare "No scan has run yet" label in the detail
  pane. The shared `ui_components::EmptyState` already exists and is used by
  Search. **[visual]**
- **Why:** account-free first-run users meet these screens first; a blank
  region reads as a broken app.
- **Autumn screens:** `crates/ui-screens/src/torrents.rs`,
  `crates/ui-screens/src/scan_summaries.rs`, `crates/ui-components/src/empty_state.rs`.

### P1-22 — Command palette: grouped Navigation actions and clearer hint

- **Seanime behavior:** the palette opens as a centered dialog with a single
  input and a `Navigation` group offering Go back and Go forward. **[visual]**
- **Autumn today:** `palette.rs` lists routes and slash modes but has no
  back/forward entries, and its placeholder only mentions `/`. **[visual]**
- **Why:** the keybindings exist (`cmd-[`/`cmd-]`), but the palette — the
  discoverable entry point — does not expose them.
- **Autumn screens:** `crates/ui-screens/src/palette.rs`,
  `crates/ui-state/src/router.rs`, `crates/ui-screens/src/shell.rs`.

## Note on what could not be confirmed

The first pass could not verify hover animations, exact spacing, z-order and
rendered badge colors because the browser was not attached. The second pass
did visually confirm the screens in the table above, including the hover card,
the red rail badge, the empty states and the palette dialog. It did **not**
verify toast animations, exact transition timings, or any screen that needs an
authenticated account (Sync, Debrid transfers, online streams). Those stay
**[asset]/[research]** and are labelled as such.
