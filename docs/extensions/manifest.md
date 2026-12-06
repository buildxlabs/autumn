# The manifest

After reading this page you can write a manifest that Autumn accepts, explain every field, and recognise the exact error when a field is wrong.

A manifest is one JSON object. It describes the extension and carries its code or definition inline. Autumn validates it before install, on every launch and on every update. The parser is `Manifest::parse` in `crates/extensions/src/manifest.rs`; the rules below come from that code.

## Size limits

| Part                | Cap     | What is counted                                                                       |
| ------------------- | ------- | ------------------------------------------------------------------------------------- |
| Manifest descriptor | 64 KiB  | Compact JSON of the whole manifest **without** `payload` and `declarative`            |
| Payload             | 512 KiB | Luau source as UTF-8 bytes, or the definition as compact JSON with sorted object keys |

Over the cap, the app shows `manifest is <size> bytes, over the 65536-byte limit` or `payload is <size> bytes, over the 524288-byte limit`. The payload is excluded from the descriptor count, so a large script does not eat the manifest budget.

## Required fields

| Field               | Type             | Rule                                                                                                                                     |
| ------------------- | ---------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `id`                | string           | Slug: 3–64 characters of `a-z`, `0-9` and `-`. It may not start or end with `-`. Unique among installed extensions.                      |
| `name`              | string           | Display name, 1–64 characters after trimming.                                                                                            |
| `author`            | string           | Author, 1–64 characters after trimming.                                                                                                  |
| `version`           | string           | Strict SemVer, for example `1.0.0` or `1.2.3+build.1`. Build metadata is ignored when versions are compared.                             |
| `api_version`       | integer          | The host API version. Phase 4 runs `1` only; the app supports `[1]`. A float such as `1.0` is rejected because it is not a whole number. |
| `type`              | string           | Only `"torrent-provider"` is accepted in Phase 4.                                                                                        |
| `runtime`           | string           | `"luau"` or `"declarative"`. `"wasm"` is rejected with `runtime: "wasm" is not supported yet; use "luau" or "declarative"`.              |
| `permissions`       | object           | Must contain `hosts` and no other key.                                                                                                   |
| `permissions.hosts` | array of strings | Host patterns, possibly empty. See [network](network.md).                                                                                |

One payload field is also required for the chosen runtime: `payload` for `"luau"` (non-empty Luau source as a string) or `declarative` for `"declarative"` (a non-empty JSON object). Supplying the other field is an error: `declarative: only allowed with runtime "declarative"` or `payload: only allowed with runtime "luau"`.

If only `payload_url` is present, the repository fills the missing field at install time. A manifest that reaches the parser without it fails with `payload: the manifest has only a payload_url; fetch it and inline it as payload first` (or `as declarative first`).

## Optional fields

| Field             | Type   | Rule                                                                                                                                 |
| ----------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `payload_url`     | string | HTTPS URL the payload can be fetched from.                                                                                           |
| `description`     | string | Short description shown in the Marketplace.                                                                                          |
| `icon`            | string | HTTPS icon URL.                                                                                                                      |
| `website`         | string | HTTPS website URL.                                                                                                                   |
| `license`         | string | License name or SPDX expression.                                                                                                     |
| `lang`            | string | Content language tag, such as `en`.                                                                                                  |
| `notes`           | string | Free-form release notes, shown in the update review.                                                                                 |
| `min_app_version` | string | SemVer. Refused when newer than this version of Autumn.                                                                              |
| `sha256`          | string | 64 hex characters. Checked against the payload bytes when installing or updating from a repository; see [publishing](publishing.md). |
| `settings`        | array  | The settings schema, in order. Omitted means no settings.                                                                            |

The URL fields parse with `url::Url` and must use `https`; `http://…` fails with `<field>: must be an https URL, got http:`. Unknown top-level fields are ignored. Unknown fields inside `permissions` or inside a setting are refused with `permissions.<name>: unknown permission; the only permission is hosts` or `settings[0].<name>: not a field of a <type> setting`.

A `min_app_version` the app cannot meet fails with `the extension needs Autumn <version> or newer; this is <current>`. `version` that is not SemVer fails with `version: not a SemVer version: <detail>`.

## The settings schema

Each entry of `settings` has `key`, `label`, `type`, and optional `description` and `required`.

| Field         | Type    | Rule                                                                                                                         |
| ------------- | ------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `key`         | string  | One or more of `a-z`, `0-9`, `_`. Unique in the manifest. Read with `autumn.settings.get(key)`; see [settings](settings.md). |
| `label`       | string  | Non-empty after trimming; shown on the form.                                                                                 |
| `description` | string  | Help text under the field.                                                                                                   |
| `required`    | boolean | `false` by default. A required field with no default leaves the extension needing configuration until the user sets it.      |
| `type`        | string  | One of `text`, `number`, `toggle`, `select`, `secret`.                                                                       |

Type-specific fields:

| `type`   | Extra fields                                                                                                                     |
| -------- | -------------------------------------------------------------------------------------------------------------------------------- |
| `text`   | `default`: a string.                                                                                                             |
| `number` | `min`, `max`: numbers; `integer`: boolean (default `false`); `default`: a number inside the bounds, whole when `integer` is set. |
| `toggle` | `default`: a boolean.                                                                                                            |
| `select` | `options`: a non-empty array of `{ "value": string, "label": string }` with unique values; `default`: one of the values.         |
| `secret` | No `default` allowed. The value lives in the OS keychain, never in the manifest, database or logs.                               |

Typical errors are `settings[0].key: "Bad Key" must be one or more of a-z, 0-9 and _`, `settings[0].default: 200 is outside min and max`, `settings[0].options: must list at least one option` and `settings[0].default: a secret setting can't have a default`.

## One complete annotated manifest

The payload string and its `sha256` agree, so this package can also be published as-is. The `payload_url` is allowed beside an inline payload; the repository uses it only when the inline field is missing.

```json runnable
{
  "id": "annotated-provider",
  "name": "Annotated provider",
  "author": "you",
  "version": "1.2.3+build.1",
  "api_version": 1,
  "type": "torrent-provider",
  "runtime": "luau",
  "permissions": { "hosts": ["example.org", "*.example.net"] },
  "payload": "return { search = function() return {} end }",
  "payload_url": "https://example.org/annotated.luau",
  "sha256": "190e35c242c6ab58f731aec70a37ccc5310ec7cbb94fd8ad0c7e29e2e406bc39",
  "description": "Shows every manifest field.",
  "icon": "https://example.org/icon.png",
  "website": "https://example.org",
  "license": "MIT",
  "lang": "en",
  "notes": "First release.",
  "min_app_version": "0.1.0",
  "settings": [
    {
      "key": "api_key",
      "label": "API key",
      "description": "Used for every request.",
      "required": true,
      "type": "secret"
    },
    {
      "key": "limit",
      "label": "Result limit",
      "type": "number",
      "min": 1,
      "max": 200,
      "integer": true,
      "default": 50
    },
    {
      "key": "mode",
      "label": "Mode",
      "type": "select",
      "options": [
        { "value": "fast", "label": "Fast" },
        { "value": "full", "label": "Full" }
      ],
      "default": "fast"
    },
    { "key": "verbose", "label": "Verbose logs", "type": "toggle", "default": false },
    { "key": "preferred_group", "label": "Preferred group", "type": "text", "default": "" }
  ]
}
```

## Errors, exactly as shown

All manifest failures come from these six kinds. The first one found is returned.

| Error kind              | Shape of the message                                                                                   | Example                                                                                 |
| ----------------------- | ------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------- |
| `Json`                  | `the manifest is not a JSON object: <detail>`                                                          | Input is not JSON, or is an array instead of an object.                                 |
| `TooLarge`              | `<manifest\|payload> is <size> bytes, over the <limit>-byte limit`                                     | A 600 KiB script.                                                                       |
| `UnsupportedApiVersion` | `api_version <found> is not supported; this version of Autumn runs api_version 1`                      | `"api_version": 2`.                                                                     |
| `AppTooOld`             | `the extension needs Autumn <required> or newer; this is <current>`                                    | `min_app_version` above the app version.                                                |
| `PayloadNotFetched`     | `payload: the manifest has only a payload_url; fetch it and inline it as <payload\|declarative> first` | Installing a raw index entry with no inlined payload.                                   |
| `Invalid`               | `<field>: <problem>`                                                                                   | `id: "My Ext" must be 3–64 characters of a-z, 0-9 and -, not starting or ending with -` |

The checks run in this order: JSON shape, manifest size, `api_version` and `min_app_version`, then every field. An extension that targets a future API version is reported as incompatible, not as a broken slug.
