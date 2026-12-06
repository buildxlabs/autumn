# Worked examples

After reading these files you can copy a provider or a definition and change it for your own source.

| File                                                 | What it shows                                                                                                                                                                         |
| ---------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [subsplease.luau](subsplease.luau)                   | The complete SubsPlease torrent provider, fully commented. This is the source published in the first-party `buildxlabs/autumn-extensions` repository and used as the Phase 4 fixture. |
| [subsplease.manifest.json](subsplease.manifest.json) | A complete manifest with that source inlined and its digest. Use it in the Playground or as a repository entry.                                                                       |
| [json.json](json.json)                               | A JSON API definition: dot paths and numeric/date filters.                                                                                                                            |
| [html.json](html.json)                               | An HTML listing definition: CSS selectors, attributes and fallback lists.                                                                                                             |
| [rss.json](rss.json)                                 | An RSS definition: XML tag paths and a magnet fallback.                                                                                                                               |
| [torznab.json](torznab.json)                         | A Torznab definition: namespaced attributes and a settings template.                                                                                                                  |

The declarative files are the `declarative` object of a manifest with `"runtime": "declarative"`. Wrap one like this:

```json
{
  "id": "my-source",
  "name": "My source",
  "author": "you",
  "version": "1.0.0",
  "api_version": 1,
  "type": "torrent-provider",
  "runtime": "declarative",
  "permissions": { "hosts": ["feed.example.org"] },
  "settings": [],
  "declarative": { "request": {}, "response": {}, "fields": {} }
}
```

`torznab.json` uses `{{ settings.api_key }}`, so declare a setting with key `api_key` (a `secret` is fine) in the manifest before compiling it. The other three definitions need no settings.

The annotated manifest in [../manifest.md](../manifest.md) shows every manifest field. The [SubsPlease repository entry](../publishing.md#the-first-party-repository) shows how the same provider is published with `payload_url` and `sha256` instead of an inline payload.
