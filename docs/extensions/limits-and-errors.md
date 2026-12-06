# Limits and errors

After reading this page you can explain why a provider was killed or disabled, read its health, and fix each error the app can show.

## The caps

Every call runs under these fixed Phase 4 limits. They live in `crates/extensions/src/limits.rs` and `crates/extensions/src/host/http.rs`.

| Limit         | Value      | How it is measured                                                                 |
| ------------- | ---------- | ---------------------------------------------------------------------------------- |
| Memory        | 32 MiB     | One VM's Luau heap.                                                                |
| CPU           | 1 s        | Active time inside the VM. The clock pauses while the call waits on a host future. |
| Wall clock    | 30 s       | The whole call, including HTTP waits.                                              |
| HTTP requests | 8 per call | The ninth request kills the call.                                                  |

A separate **10 s search deadline** in `search` cancels a slow provider lane. That cancellation is not a kill and does not count toward auto-disable. The 60-second result cache is described in [provider](provider.md).

## What a kill is

A watchdog thread checks every running call every 10 ms. When a call is over budget, cancelled or stopped, the watchdog arms that VM's one-shot interrupt. The interrupt raises at every safepoint until the call unwinds, so `pcall`, `xpcall` and `coroutine.resume` cannot swallow it: they re-raise the kill and the call's result is the kill whatever the script returns. Running out of memory counts as a kill even inside `pcall`.

After a kill, an out-of-memory error or an uncaught script error, the VM is rebuilt for the next call. The kill messages raised inside Luau are `killed: cpu_limit`, `killed: wall_timeout`, `killed: memory_limit`, `killed: request_limit` and `killed: cancelled`.

## Three strikes and health

Each failed call is recorded with its kind, message, time and (when known) the search query. The Extensions screen shows it as **Failing** until the next successful call.

Only **CPU-limit** and **memory-limit** kills count as strikes. Three in a row, with no successful call between them, set `auto_disabled`: the extension stops getting search calls until the user re-enables it. Wall timeouts, request-limit kills, script errors and blocked requests are recorded but never strike. A call cancelled by the user or the 10 s deadline is not recorded at all.

`auto_disabled` and the last error survive a restart. The strike count and the last traceback are in memory only, so a restart starts the count over. A success clears the last error and the strikes. **Clear error** forgets the error and traceback but keeps `auto_disabled`; **Re-enable** clears everything.

The sidebar badge counts each enabled extension once when it has a pending update, a failure, an auto-disable or a missing required setting. Its tone is red when any counted extension is failing or auto-disabled, and accent otherwise. User-disabled extensions are not counted. The badge clears when the cause is fixed.

## Host-call error kinds

These are the catchable errors a script can get from `autumn.*`. Each is a string `<function>: <kind>: <detail>`; see [host-api](host-api.md).

| Kind               | Cause                                                                                             | What the user sees                                                                      | How to fix it                                                                                    |
| ------------------ | ------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| `invalid_argument` | Wrong argument type, malformed URL, unsupported method, invalid selector, undeclared setting key. | `autumn.<fn>: invalid_argument: <field>: <detail>` in the log or Playground error.      | Check the field named in the detail; convert values before calling.                              |
| `blocked`          | Host not declared, local name, private/reserved address, or a redirect to one.                    | `autumn.http.fetch: blocked: <host> <reason>`; the lane is reported as a network block. | Declare the host in the manifest or ask the user for a LAN exception. See [network](network.md). |
| `network`          | DNS, TLS, connection reset or another transport failure.                                          | `autumn.http.fetch: network: <detail>`; the lane reports the error.                     | Retry later in a new search; check the URL.                                                      |
| `timeout`          | Connection or response timed out.                                                                 | `autumn.http.fetch: timeout: <detail>`.                                                 | Keep calls under the deadline; avoid slow endpoints.                                             |
| `too_large`        | Request body over 1 MiB or response over 4 MiB.                                                   | `autumn.http.fetch: too_large: <detail>`.                                               | Send or request less data.                                                                       |
| `rate_limited`     | The site answered 429, or the extension is paused after one.                                      | `autumn.http.fetch: rate_limited: <detail>` with the wait time.                         | Honour the wait; reduce request frequency.                                                       |
| `parse`            | JSON, base64 or hex input could not be parsed.                                                    | `autumn.<fn>: parse: <detail>`.                                                         | Validate the input before decoding.                                                              |
| `keychain`         | A `secret` setting could not be read.                                                             | `autumn.settings.get: keychain: <detail>`.                                              | Check that the OS keychain is available and the secret is set.                                   |

## Failure kinds shown in health

These are the six `FailureKind` values stored on an extension's last error. Only `cpu_limit` and `memory_limit` count as strikes.

| Kind              | Cause                                                                          | User-facing message                                  | Fix                                                         |
| ----------------- | ------------------------------------------------------------------------------ | ---------------------------------------------------- | ----------------------------------------------------------- |
| `cpu_limit`       | Over 1 s of active Luau time.                                                  | `the extension used too much CPU time`               | Remove loops or heavy parsing; three in a row auto-disable. |
| `wall_timeout`    | Over 30 s including host waits.                                                | `the extension took too long`                        | Reduce requests or use a faster endpoint.                   |
| `memory_limit`    | Over 32 MiB VM memory.                                                         | `the extension ran out of memory`                    | Stream or trim data instead of building large tables.       |
| `request_limit`   | More than 8 HTTP requests in one call.                                         | `the extension made too many requests`               | Combine requests; the ninth kills the call.                 |
| `runtime_error`   | A script raise, compile error, bad result array, or provider without `search`. | The error's message, cut to 1 KiB, with a traceback. | Read the traceback in the Playground or detail sheet.       |
| `network_blocked` | An uncaught `blocked` error from `http.fetch`.                                 | `autumn.http.fetch: blocked: <host> <reason>`        | Declare the host or use an approved LAN exception.          |

## Extension errors

These are the `ExtensionError` kinds a caller of the host can receive:

| Kind                | Cause and message                                                                                  |
| ------------------- | -------------------------------------------------------------------------------------------------- |
| `unknown_extension` | `no extension with id <id>`: nothing runnable has this id.                                         |
| `invalid_provider`  | `invalid provider: <detail>`: the chunk did not return `{ search = fn }`.                          |
| `invalid_result`    | `invalid result: <detail>`: bad array shape, over 200 rows, or over the decoded byte limit.        |
| `runtime`           | The script raised or failed to compile; message at most 1 KiB, traceback at most 8 KiB.            |
| `cpu_limit`         | `the extension used too much CPU time`.                                                            |
| `wall_timeout`      | `the extension took too long`.                                                                     |
| `memory_limit`      | `the extension ran out of memory`.                                                                 |
| `request_limit`     | `the extension made too many requests`.                                                            |
| `network_blocked`   | An uncaught outbound-guard refusal.                                                                |
| `cancelled`         | `the extension call was cancelled`: the caller left or the extension was stopped.                  |
| `vm`                | `extension VM failed: <detail>`: a failure outside the script, for example while building a table. |
| `stopped`           | `extension <id> has stopped`: the actor is no longer running.                                      |

## Package, manifest, repository, settings and update errors

An author will see these during install, validation and updates. The exact display text comes from the `thiserror` enums in `crates/extensions/src/`.

| Kind                      | Where                          | Cause and message                                                                                |
| ------------------------- | ------------------------------ | ------------------------------------------------------------------------------------------------ |
| `json`                    | Manifest                       | `the manifest is not a JSON object: <detail>`.                                                   |
| `too_large`               | Manifest                       | `<manifest\|payload> is <size> bytes, over the <limit>-byte limit`.                              |
| `unsupported_api_version` | Manifest                       | `api_version <found> is not supported; this version of Autumn runs api_version 1`.               |
| `app_too_old`             | Manifest                       | `the extension needs Autumn <required> or newer; this is <current>`.                             |
| `payload_not_fetched`     | Manifest                       | The manifest has only `payload_url`; inline the payload first.                                   |
| `invalid`                 | Manifest                       | `<field>: <problem>`: the field named in the message breaks a rule. See [manifest](manifest.md). |
| `invalid_url`             | Repository                     | The URL has no host, or contains a user name or password.                                        |
| `not_https`               | Repository                     | `<url>: only https URLs are allowed`.                                                            |
| `duplicate`               | Repository                     | The URL is already added.                                                                        |
| `unknown_repository`      | Repository                     | No such repository is added.                                                                     |
| `fetch`                   | Repository                     | `could not fetch <url>: <reason>`, including non-2xx responses.                                  |
| `bad_index`               | Repository                     | The index is not a JSON object or lacks `name` or `extensions`.                                  |
| `unsupported_schema`      | Repository                     | `schema_version <n> is not supported; this version of Autumn reads schema_version 1`.            |
| `unknown_entry`           | Repository                     | `<repository> has no extension with id <id>`.                                                    |
| `manifest`                | Repository / package / update  | The manifest error is shown transparently.                                                       |
| `sha256_mismatch`         | Repository / update            | `payload: sha256 is <found>, but the manifest says <expected>`.                                  |
| `bad_payload`             | Repository                     | The fetched payload is not UTF-8 Luau source or a JSON object.                                   |
| `load_failed`             | Repository / update            | The Luau chunk failed to load or has no `search`.                                                |
| `already_installed`       | Repository / package           | The same id is installed from this origin; updates use the update flow.                          |
| `origin_url`              | Package                        | The origin URL is not HTTPS.                                                                     |
| `not_installed`           | Package / settings             | No installed extension has this id.                                                              |
| `db`                      | Package                        | The database failed; nothing was changed.                                                        |
| `package`                 | Repository / settings / update | The database or stored package failed.                                                           |
| `unknown_key`             | Settings                       | `<key>: no setting with this key is declared in the manifest`.                                   |
| `keychain`                | Settings                       | `<key>: the OS keychain failed: <detail>`; secret values are never in the message.               |
| `no_offer`                | Update                         | `no update is pending for <id>`.                                                                 |
| `no_rollback`             | Update                         | `<id> has no earlier version to roll back to`.                                                   |
| `rollback_changed`        | Update                         | `the rollback version changed for <id>; review it again`.                                        |
| `offer_changed`           | Update                         | `the offer changed for <id>; review it again`.                                                   |

A declarative definition adds load-time errors of the form `declarative.<path>: <problem>` (for example `declarative.fields.seeders: not a valid JSON path`) and run-time errors `request: <kind>: <detail>`, `response: HTTP <status>`, `response: not JSON: …`, `response: not XML: …` and `response.error matched: <text>`.
