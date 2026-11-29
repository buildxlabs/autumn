# Fixture provenance

`nyaa_html.html` and `animetosho_search.json` are copies of the `search`
crate's fixtures of the same names; see `crates/search/tests/fixtures/SOURCES.md`
for where each was recorded or transcribed.

`nyaa_rss.xml` is likewise a copy of the `search` fixture.

`torznab.xml` is hand-written to the Torznab 1.3 feed format
(<https://torznab.github.io/spec-1.3-draft/torznab/Specification-v1.3.html>):
an RSS 2.0 channel whose items carry `<enclosure>` and namespaced
`<torznab:attr name=… value=…/>` elements, as Jackett and Prowlarr emit. No
indexer was queried; names and hashes are illustrative.
