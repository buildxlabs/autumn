# Seanime UI/UX learning pass — prioritized improvements for Autumn

Seanime is AGPL-3.0. Everything below is **behavior and ideas only**: no code,
CSS, strings or assets from Seanime were copied into Autumn. Autumn stays
GPL-3.0-only.

## How this was inspected

- The live app at `http://localhost:43211/` was reachable (SPA, `200 OK`). The
  in-app browser was **not attached** (`browser.tabs.list` → `connected:false`),
  so **no item below is visually confirmed from a rendered screen**. Findings
  come from the shipped front-end assets plus the repo's own research.
- Fetched from the server: `index.html`, `/static/js/index.b2737e04.js`,
  `/static/js/3747.a250afef.js`, `/static/css/index.10cae06d.css` and all 105
  lazy JS chunks under `static/js/async/` (plus 18 async CSS chunks) — ~9 MB.
  Screen code was mapped by route string, component label, UI text and Tailwind
  class. Corroborated against `docs/research/SEANIME_UI_SPEC.md` and
  `docs/research/seanime-complete-master-feature-list-backend-ui-ux.md`.
- Legend: **[asset]** = string/class/token observed in the shipped JS/CSS;
  **[research]** = in the repo's spec but not independently re-verified here;
  **[inferred]** = reasoned from those, not confirmed visually.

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

## Note on what could not be confirmed

Because the browser was not attached, hover animations, exact spacing, z-order,
transitions and the rendered appearance of badges/empty states were **not
visually verified** — only their presence in the shipped code and their
documented behavior. Before implementing, compare against the live app in a
browser if it becomes available.
