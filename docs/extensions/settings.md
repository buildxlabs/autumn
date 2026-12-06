# Settings and secrets

After reading this page you can declare a settings form, read values from Luau, keep secrets out of logs, and predict what happens to saved values across an update.

Declared in the manifest's `settings` array, settings are the values the user fills in before or after installing. Every field has a `key`, a `label` and a `type`. See [manifest](manifest.md#the-settings-schema) for the full field list.

## The five types

| `type`   | Extra fields                                    | What the user can enter                                          | What `autumn.settings.get` returns      |
| -------- | ----------------------------------------------- | ---------------------------------------------------------------- | --------------------------------------- |
| `text`   | `default` (string)                              | Any string.                                                      | A string.                               |
| `number` | `min`, `max`, `integer`, `default`              | A finite number inside the bounds, whole when `integer` is true. | A number.                               |
| `toggle` | `default` (boolean)                             | On or off.                                                       | A boolean.                              |
| `select` | `options` (non-empty, unique values), `default` | One of the option values.                                        | The chosen value string.                |
| `secret` | No default                                      | A non-empty string.                                              | The saved string, from the OS keychain. |

An unset field reads its declared default, or `nil`. A `required` field with no default leaves the extension in **needs configuration** until the user sets it; it gets no search calls. A secret that the keychain cannot read also counts as missing. A required field cannot be cleared.

```json
"settings": [
  { "key": "token", "label": "API token", "type": "secret", "required": true },
  { "key": "limit", "label": "Result limit", "type": "number",
    "min": 1, "max": 200, "integer": true, "default": 50 },
  { "key": "quality", "label": "Quality", "type": "select",
    "options": [{ "value": "720p", "label": "720p" }, { "value": "1080p", "label": "1080p" }],
    "default": "720p" },
  { "key": "verbose", "label": "Verbose logs", "type": "toggle", "default": false }
]
```

## Reading values in Luau

`autumn.settings.get(key)` returns a snapshot taken when the call started. A save during a call changes the next call only. An undeclared key raises `invalid_argument`; a secret that cannot be read raises `keychain`.

```luau runnable
local ok, err = pcall(autumn.settings.get, "not_declared")
assert(not ok and string.find(err, ": invalid_argument: ", 1, true))
autumn.log.info("an undeclared key is refused:", err)
```

In a declarative source, use `{{ settings.<key> }}` in a template. Strings are inserted as is, numbers in their shortest form and toggles as `true` or `false`. Unset keys and unreadable secrets are left out, so a `default` pipe can supply a value. The key must be declared in the manifest or the definition fails to compile.

## Secrets

A `secret` value is stored only in the OS keychain (service `dev.buildxlabs.autumn`, account `ext:<id>:<key>`). It never reaches `autumn.db`, a manifest or a log. The settings form shows only whether a secret is set, never its value. Saving a secret with no usable keychain is refused and the extension stays in needs configuration. Uninstalling deletes every keychain entry of the extension.

Before anything is logged, values of the extension's secret settings of four or more characters are replaced with `<redacted>`. This applies to `autumn.log.*`, `print`, error messages and tracebacks. Shorter values are ignored because they would redact ordinary text. In the Playground a scratch run can use a typed value or a copied value from an installed extension; both are redacted the same way.

**Never log a secret yourself by assembling it from other values.** Redaction replaces the literal secret strings, not their fragments.

## Saving and validation

When the user saves, each change is checked against its field: text accepts a string, number a finite number in range (whole when `integer`), toggle a boolean, select an option value, and secret a non-empty string. Nothing is saved when a change is refused. Secrets are written to the keychain first, then the other values in one transaction.

A failed save names the setting: `<key>: <reason>`, for example `limit: must be at most 200`, `limit: must be a whole number`, `token: must not be empty` or a clear of a required field gives `is required and can't be cleared`.

## Migrating across versions

Saved values migrate by **`(key, type)`** when an update applies or a rollback restores an earlier version:

- A key with the same type in both schemas keeps its value while the new field still accepts it. A `select` value must still be an option and a number must still be inside the new bounds; otherwise the value is cleared.
- A key whose type changed is cleared.
- A key the new schema drops is pruned.
- A secret that is cleared or pruned has its keychain entry deleted.
- A new key reads as its default until set. A new required key without a default leaves the extension in needs configuration.

The update review tells the user which required keys were added, which keys were removed, which types changed and which secrets will be cleared. See [publishing](publishing.md).
