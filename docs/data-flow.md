# Where Autumn's anime data comes from

This is a description of the merged code, not a design proposal. It answers
the question "how does Autumn get the anime shown here, and how does it
work?".

## Artwork, titles and ratings: AniList

`metadata` is the only source of catalog metadata. `AniList::search`,
`AniList::airing_schedule`, `AniList::trending` and the other catalog methods
issue GraphQL requests through the shared `net` client, then map responses into
`MediaSummary` (`crates/metadata/src/catalog.rs`, `crates/metadata/src/model.rs`)
or `MediaDetail` (`crates/metadata/src/detail.rs`).
Posters come from AniList's `coverImage` (extraLarge → large → medium) and
banners from `bannerImage`, loaded through the `HttpClient` adapter in
`crates/autumn/src/http_client.rs` (wired in `crates/autumn/src/main.rs`) and
cached by `net` on disk. **There is no bundled
scraper and no bundled artwork source.** Catalog results are cached only for
what the user views, since AniList's terms forbid crawling.

The UI never calls AniList directly: `ui-state` entities start the requests
through `ui_state::bridge::run(cx, future)` and store the returned `Task`, so a
newer request cancels an older one. Engine events come back on the `flume`
channel via `ui_state::events::start_pump` and are applied to those stores.

## Local files: library

`library` walks the configured folders, `release-parser` parses each filename,
and `db` persists matches, continuity and list state. `engine` composes the
scanner and playback manager; `ui_state::EntryLibraryStore` and
`ui_state::LibraryStore` mirror the results into the Entry Library tab, Home
widgets and the file explorer. Playing a local file goes from the store to
`PlaybackStore` and then through the bridge to `engine`'s playback manager,
which launches the configured external player.

## Torrent, debrid and online sources: extensions

No extension package ships in the binary: Nyaa and AnimeTosho are built-in
indexer lanes in `search`, not extensions. Users add an HTTPS JSON repository
(ADR 0013) or a manifest URL; `extensions` validates and installs a package
into `autumn.db`, with secrets in the OS keychain (ADR 0012), and runs Luau
packages in a sandboxed VM with fixed limits (ADR 0014). Declarative sources
run natively from JSON instead (ADR 0016). `search` adds each enabled
torrent-provider extension as an isolated lane alongside Nyaa and AnimeTosho
(ADR 0011). `debrid` and `onlinestream` are Phase 5 and will use the same
extension host through their own adapter types.

`ExtensionsStore` is the UI's view of installed packages. The Entry page reads
it to decide whether a source can produce a stream: without an installed
extension and without a matching local file, it shows a "No sources yet"
empty state that offers **Add repository** and an equally visible **Skip**
instead of play/stream buttons.

## Behavior note on references

Seanime (`reference/seanime`, AGPL-3.0) was studied for behavior and
information architecture only. No code, CSS, strings or assets were copied.
The empty-source rule and the detail page's information architecture follow
its behavior; the implementation and all visual language are Autumn's own
(GPL-3.0-only).
