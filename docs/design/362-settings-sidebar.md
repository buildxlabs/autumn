# Design note: Settings sidebar and tab consolidation (#362)

- Issue: [buildxlabs/autumn#362](https://github.com/buildxlabs/autumn/issues/362)
- Date: 2026-12-09

## Problem

Settings was a flat horizontal `TabBar`. Several sections held one control or
only static text, so the row looked sparse while the dense sections looked
cramped. There was no secondary navigation or iconography.

## Final tab structure

The horizontal tab bar becomes a vertical, icon-labelled secondary sidebar.
Every section is a focusable button with an icon and a text label, and the
selected section is highlighted with `Button::selected`. Tab/Shift-Tab walks
the sections and Enter/Space activates the focused one. The sidebar sits to
the left of the section content; the content column keeps the existing
heading and `SettingItem` layout.

| Section  | Icon        | Purpose                                       |
| -------- | ----------- | --------------------------------------------- |
| General  | `Settings`  | Setup, sidebar interaction, attribution       |
| Account  | `UserRound` | AniList connection and advanced list transfer |
| Playback | `Play`      | Player choice and playback behaviour          |
| Library  | `Folder`    | Folders, matching, scanning                   |
| Storage  | `HardDrive` | Posters, torrent folder/cache, upload toggle  |
| Network  | `Network`   | Proxy, listen port, indexer mirrors, limits   |
| Torrents | `Download`  | Auto-select profiles and ranking              |

## What was merged and why

- **Appearance → General.** Appearance held a single control (the click-pin
  toggle). It is now a second control on General, which already had "Run setup
  again". No setting was invented: the toggle keeps its existing engine path.
- **About → General.** About held no controls, only the anime-offline-database
  attribution. That text moves into General below the two controls. Dropping a
  control-free tab removes the sparsest entry without losing information.
- **General** now has two meaningful controls plus attribution; every other
  remaining section already had two or more controls. `SettingsTab` drops the
  `Appearance` and `About` variants, and the default Settings route becomes
  `General`.

## Settings deliberately not added

Nothing was added that the engine cannot use. DNS-over-HTTPS and a separate
"allow extension outbound requests" switch belong to later phases (ROADMAP
§3, Phase 8 / ADR 0015) and would be inert here.

## Tests

Headless GPUI tests cover: clicking a sidebar section navigates to its route;
the selected state follows the active section; and General still shows the
setup action, the click-pin switch and the attribution.
