# The torrent-provider contract

After reading this page you can write `search(request)`, return rows Autumn accepts, and predict which rows survive validation and how they appear in search.

A torrent provider is a Luau chunk or a declarative definition. A Luau chunk must return one table with one function:

```luau runnable
local function search(request)
    local rows = {}
    table.insert(rows, {
        name = "[Group] " .. request.keyword .. " - 01 (1080p) [ABCD1234]",
        magnet_url = "magnet:?xt=urn:btih:a94a8fe5ccb19ba61c4c0873d391e987982fbbd3",
        size = 1234567890,
        seeders = 12,
        published = autumn.time.parse("2024-01-02 03:04"),
        is_batch = false,
    })
    return rows
end

return { search = search }
```

Other keys on the returned table are ignored. If the chunk raises, loading fails with its message and traceback. If it returns the wrong shape, the app shows `invalid provider: provider: expected table, got <type>` or `invalid provider: search: expected function, got <type>`.

## The request

Autumn calls `search` once per search. The request is a fresh, unfrozen table; the script may change it.

| Field              | Type             | When it is present                                                     |
| ------------------ | ---------------- | ---------------------------------------------------------------------- |
| `keyword`          | string           | Always. The user's text, or the first title of a structured search.    |
| `titles`           | array of strings | Structured search only. Ordered variants; `titles[1] == keyword`.      |
| `season`           | number           | Structured search only. `1` or more.                                   |
| `episode`          | number           | Structured search only. Episode within the season; `0` means specials. |
| `absolute_episode` | number or `nil`  | When the episode is counted from the first season and is known.        |
| `anidb_aid`        | number or `nil`  | The AniDB anime id, when known.                                        |
| `anidb_eid`        | number or `nil`  | The AniDB episode id, when known.                                      |

`titles`, `season` and `episode` are set together or not at all. Use `if request.episode then` to tell a structured search from a keyword search. The other three fields may be present in either kind.

## The result rows

`search` must return an array: keys exactly `1..n`. An empty table means no results. Anything else fails the call with `invalid result: results: expected array, got <type>` or `invalid result: results: expected array, got table with key <key>`. At most 200 rows are decoded; the 201st gives `invalid result: results: exceeds the 200-row limit`. The decoded strings are also charged against a 32 MiB budget.

| Row field     | Type             | Rule and what the user sees                                                                                                                          |
| ------------- | ---------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `name`        | string           | Required. Empty after trimming drops the row. Shown as the release name.                                                                             |
| `infohash`    | string           | 40 hex or 32 base32 characters. It must agree with the `btih` in `magnet_url` when both are set, or the row is dropped. This is the dedupe key.      |
| `magnet_url`  | string           | A `magnet:` URI. Its `xt=urn:btih:` supplies the hash when `infohash` is absent. A v2-only (`btmh`) magnet has no v1 hash. Shown as the magnet link. |
| `torrent_url` | string           | Kept only when it is `http(s)` on a host declared in the manifest. Shown as the `.torrent` link; cleared otherwise.                                  |
| `size`        | number           | Whole byte count, `0` or more. Shown beside the row.                                                                                                 |
| `seeders`     | number           | Whole number, `0` or more. Shown in the seeders column.                                                                                              |
| `leechers`    | number           | Whole number, `0` or more. Shown in the leechers column.                                                                                             |
| `downloads`   | number           | Whole number, `0` or more. Completed downloads.                                                                                                      |
| `published`   | number           | Unix seconds; `autumn.time.parse` produces it. Shown as the release date.                                                                            |
| `is_batch`    | boolean          | A hint that the torrent is a batch. Autumn still decides episodes from the name. Shown as a batch badge.                                             |
| `anidb_aid`   | number           | Whole number, `1` or more. AniDB anime id.                                                                                                           |
| `anidb_eid`   | number           | Whole number, `1` or more. AniDB episode id.                                                                                                         |
| `num_files`   | number           | Whole number, `0` or more. Number of files.                                                                                                          |
| `files`       | array of strings | File names. Non-string entries are dropped.                                                                                                          |

### What is dropped, what is cleared

- A row with no non-empty `name`, or with no valid v1 infohash in `infohash` or the magnet, is **dropped**. A hash that disagrees with the magnet's `btih` also drops the row.
- A field of the wrong type, a non-integer number, an out-of-range number, a bad magnet URI or a `torrent_url` outside declared hosts is **cleared**. The row stays. Each clear is logged at `debug` with a path such as `results[2].seeders`.
- Unknown fields are ignored. In particular a provider cannot set `trusted`, `remake` or `is_seadex`: those flags belong to Nyaa and AnimeTosho.
- If rows were returned but none survived, the lane fails with `invalid result` naming the first row's first required-field error.

Numbers must be numbers. Convert `"1.2 GiB"` to bytes, and `"12"` to `12`, yourself. `autumn.time.parse` converts dates to `published`.

One worked conversion:

```luau runnable
local function bytes(text)
    local number, unit = string.match(text or "", "([%d%.]+)%s*(%a+)")
    local scale = ({ KiB = 1024, MiB = 1024 ^ 2, GiB = 1024 ^ 3 })[unit]
    if not number or not scale then return nil end
    return math.floor(tonumber(number) * scale)
end

local request = { keyword = "Show" }
local rows = {
    {
        name = "[Group] Show - 01",
        magnet_url = "magnet:?xt=urn:btih:a94a8fe5ccb19ba61c4c0873d391e987982fbbd3",
        size = bytes("1.2 GiB"),
        seeders = tonumber("12"),
    },
}
assert(type(rows[1].size) == "number")
return { search = function() return rows end }
```

## Deadline, cache and dedupe

- Each provider lane gets **10 seconds**. A slow call is cancelled, not VM-killed. It does not count toward auto-disable. Other lanes still return.
- Successful rows are cached for **60 seconds** under the extension id, manifest version and the exact request. Failures are never cached. Refresh bypasses the cache. An update changes the version, so stale rows cannot survive it.
- All lanes run concurrently. Results are merged in lane order: Nyaa, AnimeTosho, then extensions by `id`. The first duplicate infohash wins, so a built-in result keeps its flags and file list over a provider duplicate.
- A failed or timed-out lane becomes an inline notice with the provider's display name and a short reason. The search fails only when every lane failed. The chip uses the manifest name, or `name (id)` when two providers share a name.

The deadline and cache live in `crates/search/src/search.rs`; row validation is in `crates/search/src/validation.rs`. The Luau array and type checks live in `crates/extensions/src/runtime.rs`.
