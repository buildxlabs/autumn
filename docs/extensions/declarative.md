# Declarative sources

After reading this page you can write a JSON definition for a JSON API, an HTML listing, an RSS feed or a Torznab feed, and say when a definition is not enough.

A declarative source is a manifest with `"runtime": "declarative"` and a `declarative` object instead of a Luau `payload`. It runs natively in Rust: one request, then fields read from each row. There is no virtual machine and no Luau CPU or memory limit. The wall clock, outbound guard, body caps and rate limit still apply. Read [manifest](manifest.md) for the envelope.

## The definition envelope

The object has exactly three keys; any other key, at any level, fails at load with `declarative.<path>: unknown key; expected one of …`.

| Key        | Type   | What it holds                                |
| ---------- | ------ | -------------------------------------------- |
| `request`  | object | `method`, `url`, `query`, `headers`, `body`. |
| `response` | object | `type`, `rows`, optional `error`.            |
| `fields`   | object | Result field name → extractor.               |

`request`:

| Field     | Type             | Rule                                                                                                                                                                                                   |
| --------- | ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `method`  | string           | `"GET"` (default) or `"POST"`.                                                                                                                                                                         |
| `url`     | string           | Required template. Must render to an absolute http(s) URL on a declared host. An unset variable with no `default` fails the call with `request.url: a variable it uses is not set; give it a default`. |
| `query`   | object           | Name → template. Names are sorted and form-encoded, so do not also use `urlencode`. An entry whose variable is unset is left out; a literal empty value stays empty.                                   |
| `headers` | object           | Name → template. An entry that renders unset is left out.                                                                                                                                              |
| `body`    | string or object | A template string, or name → template sent as a form (`application/x-www-form-urlencoded` unless `headers` sets `Content-Type`).                                                                       |

`response`:

| Field   | Type   | Rule                                                                                                                                                        |
| ------- | ------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`  | string | Required: `"html"` (CSS selectors), `"xml"` (tag paths, for RSS, Atom and Torznab) or `"json"` (dot paths).                                                 |
| `rows`  | string | Required selector or path. A JSON path reaching an array yields its elements; `"$"` is the whole body. At most 1,000 rows are read; later rows are dropped. |
| `error` | string | Optional selector or path. Non-empty text, or a JSON value other than `null`, `false` or `""`, fails the call with `response.error matched: <text>`.        |

`fields` uses the names of a provider row: `name` (required), at least one of `infohash` and `magnet_url`, plus `torrent_url`, `size`, `seeders`, `leechers`, `downloads`, `published`, `is_batch`, `anidb_aid`, `anidb_eid`, `num_files` and `files`. An extractor is:

- a selector string: the trimmed text of the first match (HTML) or the value at the path (JSON);
- an object `{ "selector": …, "attr": …, "all": …, "default": …, "filters": […] }`: `selector` is a selector or path, `attr` reads an attribute (HTML and XML only), `all: true` collects every match (needed for `files`), `default` is used before filters when nothing matches, and filters run in order;
- a non-empty array of those, tried in order until one yields a value.

Text never becomes a number or a boolean by itself. Use `parse_int`, `parse_size`, `parse_date` or `parse_bool`, or the value is dropped with a `debug` line naming `results[<row>].<field>`.

## Paths and selectors

HTML uses CSS selectors. XML paths are child steps separated by `>`, from the document for `rows` (`rss > channel > item`) and from the row for fields (`title`, `torznab:attr[name=seeders]`). A step is a tag name exactly as the document writes it, namespace prefix included, with at most one `[attr=value]` condition. Element text includes descendants and CDATA, with entities resolved.

JSON paths use `a.b`, `a[0]`, `a[*].b` and `$`. JSON numbers and booleans pass through; `null` is absent.

## Templates

Templates are `{{ variable | pipe | … }}` inside literal text. Variables come from the request (`request.keyword`, `request.titles[0]`, `request.season`, `request.episode`, `request.absolute_episode`, `request.anidb_aid`, `request.anidb_eid`) and from manifest settings (`settings.<key>`). A settings variable must name a key the manifest declares, or the definition fails to compile.

Pipes: `default: "x"`, `pad2` (zero-pads numbers below 100), `urlencode`, `lower`, `upper` and `replace: "a", "b"`.

```json
{
  "request": {
    "url": "https://example.org/api",
    "query": {
      "q": "{{ request.keyword | urlencode }}",
      "ep": "{{ request.episode | default: '1' | pad2 }}",
      "key": "{{ settings.api_key }}"
    }
  }
}
```

`settings.api_key` expands only from a manifest that declares a setting with key `api_key`. A secret's value is expanded in memory only: requests are logged by host and status, never by URL, header or body.

## Filters

A filter is a name or an object `{ "name": …, "args": [ … ] }`, applied in order:

| Filter                                  | Effect                                                                               |
| --------------------------------------- | ------------------------------------------------------------------------------------ |
| `trim`                                  | Trim whitespace.                                                                     |
| `prepend: [s]`, `append: [s]`           | Add a prefix or suffix.                                                              |
| `replace: [from, to]`                   | Replace text.                                                                        |
| `regex_extract: [pattern, group?]`      | Group 1 by default, `0` for the whole match; no match drops the value.               |
| `regex_replace: [pattern, replacement]` | Replace with a regular expression.                                                   |
| `split: [separator, index]`             | Pick a piece; a negative index counts from the end.                                  |
| `urldecode`                             | Decode percent escapes.                                                              |
| `resolve_url`                           | Resolve against the URL that answered.                                               |
| `map: [{ from: to }]`                   | Map listed values; unmapped text passes through.                                     |
| `parse_size`                            | `KiB/MiB/GiB/TiB` are powers of 1024, `KB/MB/GB/TB` of 1000; a bare number is bytes. |
| `parse_int`                             | Parse an integer, ignoring `,` and spaces.                                           |
| `parse_date`                            | `autumn.time.parse`'s formats, or `N seconds/minutes/hours/days/weeks ago`.          |
| `parse_bool`                            | `true/yes/1` and `false/no/0`.                                                       |
| `infohash_from_magnet`                  | Take the v1 hash out of a magnet link.                                               |

Regular expressions are linear-time (the `regex` crate syntax): no backreferences or lookaround.

## One JSON API example

```json runnable
{
  "request": {
    "url": "https://feed.example.org/search",
    "query": { "q": "{{ request.keyword }}" },
    "headers": { "Accept": "application/json" }
  },
  "response": { "type": "json", "rows": "torrents", "error": "error" },
  "fields": {
    "name": "title",
    "magnet_url": "magnet",
    "torrent_url": { "selector": "link", "filters": ["resolve_url"] },
    "size": { "selector": "size", "filters": ["parse_size"] },
    "seeders": { "selector": "seeders", "filters": ["parse_int"] },
    "published": { "selector": "date", "filters": ["parse_date"] },
    "is_batch": { "selector": "batch", "filters": ["parse_bool"] },
    "files": { "selector": "files", "all": true }
  }
}
```

## One HTML listing example

```json runnable
{
  "request": { "url": "https://listing.example.org/?q={{ request.keyword | urlencode }}" },
  "response": { "type": "html", "rows": "table.torrent-list tbody tr" },
  "fields": {
    "name": { "selector": "td:nth-child(2) a", "attr": "title" },
    "magnet_url": { "selector": "a[href^='magnet:']", "attr": "href" },
    "torrent_url": { "selector": "a[href$='.torrent']", "attr": "href", "filters": ["resolve_url"] },
    "size": { "selector": "td:nth-child(4)", "filters": ["parse_size"] },
    "seeders": { "selector": "td:nth-child(6)", "filters": ["parse_int"] },
    "published": { "selector": "td:nth-child(5)", "filters": ["parse_date"] }
  }
}
```

For HTML fields, the extractor object uses `selector` rather than `autumn.html.extract`'s `css`; `all: true` reads every match into a list.

## One RSS example

```json runnable
{
  "request": { "url": "https://rss.example.org/feed" },
  "response": { "type": "xml", "rows": "rss > channel > item" },
  "fields": {
    "name": "title",
    "infohash": ["nyaa:infoHash", { "selector": "link", "filters": ["infohash_from_magnet"] }],
    "torrent_url": "link",
    "size": { "selector": "nyaa:size", "filters": ["parse_size"] },
    "seeders": { "selector": "nyaa:seeders", "filters": ["parse_int"] },
    "published": { "selector": "pubDate", "filters": ["parse_date"] }
  }
}
```

## One Torznab example

```json runnable
{
  "request": {
    "url": "https://torznab.example.org/api",
    "query": { "t": "search", "q": "{{ request.keyword }}", "apikey": "{{ settings.api_key }}" }
  },
  "response": { "type": "xml", "rows": "rss > channel > item" },
  "fields": {
    "name": "title",
    "infohash": { "selector": "torznab:attr[name=infohash]", "attr": "value" },
    "torrent_url": { "selector": "enclosure", "attr": "url" },
    "size": { "selector": "enclosure", "attr": "length", "filters": ["parse_int"] },
    "seeders": { "selector": "torznab:attr[name=seeders]", "attr": "value", "filters": ["parse_int"] },
    "leechers": { "selector": "torznab:attr[name=leechers]", "attr": "value", "filters": ["parse_int"] },
    "published": { "selector": "pubDate", "filters": ["parse_date"] }
  }
}
```

This one needs a manifest setting with key `api_key`. See [examples/torznab.json](examples/torznab.json) for the complete definition.

## What a declarative source cannot do

- It makes **one** request per search. No pagination, no follow-up calls, no decision logic.
- It cannot loop, branch or write code. Templates and filters are the only transformations.
- It cannot set fields that are not provider row fields, and it cannot set trust flags.
- It reads at most 1,000 response rows; search keeps at most 200 results.
- It cannot use `autumn` at all. If you need the host API, multiple requests or code, write a Luau provider instead.

A failed request is reported as `request: <kind>: <detail>` with the same kinds as `autumn.http.fetch`. A non-2xx status gives `response: HTTP <status>`, a bad body gives `response: not JSON: …` or `response: not XML: …`, and a matched `error` locator gives `response.error matched: …`.
