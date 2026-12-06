# The `autumn` host API

After reading this page you can call every function in the frozen `autumn` global, know what it returns, and catch or avoid each error it can raise.

The global is installed before the sandbox is enabled. It and its sub-tables are read-only. Calls look synchronous: `autumn.json.decode(text)` returns a value directly even when the Rust side waits on a network request. The type definitions ship with the app as `autumn.d.luau`; the Playground shows them with the **autumn.d.luau** button.

A failing host call raises a **string** error:

```text
<function>: <kind>: <detail>
```

For example `autumn.json.decode: parse: EOF while parsing an object`. Every host error is catchable with `pcall`, and scripts may branch on the kind with `string.find(err, ": parse: ", 1, true)`. Wrong argument types raise `invalid_argument`.

The eight catchable kinds are:

| Kind               | Meaning                                                                     |
| ------------------ | --------------------------------------------------------------------------- |
| `invalid_argument` | An argument has the wrong type or an invalid value.                         |
| `blocked`          | The outbound guard refused a request (`http.fetch`).                        |
| `network`          | The connection or transfer failed (`http.fetch`).                           |
| `timeout`          | The request took too long (`http.fetch`).                                   |
| `too_large`        | A request or response body is over its cap (`http.fetch`).                  |
| `rate_limited`     | The site answered 429, or the extension is paused after one (`http.fetch`). |
| `parse`            | The input could not be parsed.                                              |
| `keychain`         | A secret setting could not be read (`settings.get`).                        |

Limit kills are **not** errors and cannot be caught. Over 1 s of CPU time, 32 MiB of memory, 30 s of wall time, 8 HTTP requests per call, or a user cancel aborts the whole call. `pcall`, `xpcall` and `coroutine.resume` re-raise the kill. See [limits-and-errors](limits-and-errors.md).

## Types used below

```luau
type HttpRequest = {
    url: string,
    method: string?,
    headers: { [string]: string }?,
    body: string?,
    query: { [string]: string | number | boolean }?,
}
type HttpResponse = {
    status: number,
    url: string,
    headers: { [string]: string },
    set_cookies: { string },
    body: string,
}
type HtmlMatch = { text: string, html: string, attrs: { [string]: string } }
type HtmlField = string | { css: string, attr: string?, all: boolean? }
```

## `autumn.http`

| Function            | Signature                                | Arguments and result                                                                                                                                                                                                                                                                                                            | Error kinds                                                                      |
| ------------------- | ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| `autumn.http.fetch` | `(request: HttpRequest) -> HttpResponse` | `url` must be absolute http(s) on a declared host. `method` is `GET` by default and accepts `GET`, `POST`, `PUT`, `PATCH`, `DELETE` in any case. `query` is appended with keys sorted and form-encoded; `headers` and `body` are optional. Returns status, final URL, lowercased headers, all `Set-Cookie` values and the body. | `invalid_argument`, `blocked`, `network`, `timeout`, `too_large`, `rate_limited` |

Every status, including 404 and 500, is returned. Only 429 raises `rate_limited`. The function waits without using CPU time, but the 30 s wall clock keeps running and cancellation cancels the request. A call may make **8 requests**; the ninth kills the call. Each extension may send 30 requests a minute in bursts of 10. Bodies are capped at 1 MiB sent and 4 MiB received. Redirects stop after 10 and are checked against the same host rules. Nothing is retried and no cookies are kept between requests; send them back in `headers.Cookie` yourself.

The example below checks a bad argument, so it never reaches the network. A real call looks like `autumn.http.fetch({ url = "https://subsplease.org/api/?f=search&s=frieren" })`.

```luau runnable
local ok, err = pcall(autumn.http.fetch, { url = "not a url" })
assert(not ok and string.find(err, ": invalid_argument: ", 1, true))
```

## `autumn.html`

| Function              | Signature                                                                                   | Arguments and result                                                                                                                                                                                                                                                                                                | Error kinds                                                                                                                                   |
| --------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| `autumn.html.select`  | `(html: string, css: string) -> { HtmlMatch }`                                              | Parses once and returns every match in document order. `text` is trimmed; `html` is the outer markup; `attrs` holds the element's attributes.                                                                                                                                                                       | `invalid_argument` for a bad selector (`css: …`) or a non-string argument.                                                                    |
| `autumn.html.extract` | `(html: string, row_css: string, fields: { [string]: HtmlField }) -> { { [string]: any } }` | Parses once and returns one table per `row_css` match with each field looked up inside the row. A string field is a CSS selector for the first match's trimmed text. A table field reads `attr` instead of text and returns all matches when `all` is true. A missing field is `nil`, or an empty array with `all`. | `invalid_argument` for bad selectors (`row_css: …`, `fields.<name>.css: …`) or a bad field shape (`fields.<name>: expected string or table`). |

```luau runnable
local rows = autumn.html.extract(
    '<table><tbody><tr><td class="n"> Show 01 </td><td><a href="/1">dl</a></td></tr></tbody></table>',
    "tbody tr",
    { name = "td.n", link = { css = "a", attr = "href" } }
)
assert(rows[1].name == "Show 01" and rows[1].link == "/1")
```

## `autumn.json`

| Function             | Signature                | Arguments and result                                                                                  | Error kinds                                                                                  |
| -------------------- | ------------------------ | ----------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| `autumn.json.decode` | `(text: string) -> any`  | Objects and arrays become tables. JSON `null` becomes `nil`, so an array containing null has holes.   | `parse` when the text is not valid JSON.                                                     |
| `autumn.json.encode` | `(value: any) -> string` | Compact JSON with object keys sorted. Keys `1..n` encode as an array; an empty table encodes as `{}`. | `invalid_argument` when the value holds something JSON cannot represent, such as a function. |

```luau runnable
local value = autumn.json.decode('{"name":"frieren","n":3,"gone":null}')
local text = autumn.json.encode({ b = value.n, a = { "x", "y" } })
assert(value.name == "frieren" and text == '{"a":["x","y"],"b":3}')
```

## `autumn.url`

| Function             | Signature                                                                    | Arguments and result                                                                                                  | Error kinds                                                                                                                 |
| -------------------- | ---------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------- |
| `autumn.url.encode`  | `(text: string) -> string`                                                   | Percent-encodes one component: everything except `A-Z`, `a-z`, `0-9` and `-._~` becomes `%XX`. A space becomes `%20`. | Only wrong argument types.                                                                                                  |
| `autumn.url.decode`  | `(text: string) -> string`                                                   | Decodes `%XX`. A malformed escape is kept as written; `+` stays `+`.                                                  | Only wrong argument types.                                                                                                  |
| `autumn.url.build`   | `(base: string, query: { [string]: string \| number \| boolean }) -> string` | Appends sorted, form-encoded query pairs to an absolute URL. A space becomes `+`. An existing query is kept.          | `invalid_argument` for a relative `base` (`base: …`) or a value that is not a string, number or boolean (`query.<key>: …`). |
| `autumn.url.resolve` | `(base: string, href: string) -> string`                                     | Resolves an absolute, root-relative or relative `href` against an absolute `base`.                                    | `invalid_argument` for a relative `base` or an unresolvable `href`.                                                         |

```luau runnable
local encoded = autumn.url.encode("a b/ü&~")
assert(encoded == "a%20b%2F%C3%BC%26~")
assert(autumn.url.decode(encoded) == "a b/ü&~")
local built = autumn.url.build("https://nyaa.si/?page=rss", { q = "one piece", f = 0 })
assert(built == "https://nyaa.si/?page=rss&f=0&q=one+piece")
assert(autumn.url.resolve("https://nyaa.si/view/1", "/download/1.torrent")
    == "https://nyaa.si/download/1.torrent")
```

## `autumn.base64`, `autumn.hex` and `autumn.crypto`

| Function               | Signature                   | Arguments and result                             | Error kinds                                |
| ---------------------- | --------------------------- | ------------------------------------------------ | ------------------------------------------ |
| `autumn.base64.encode` | `(bytes: string) -> string` | Standard base64 with padding.                    | Only wrong argument types.                 |
| `autumn.base64.decode` | `(text: string) -> string`  | Decodes standard base64 with padding into bytes. | `parse` for invalid base64.                |
| `autumn.hex.encode`    | `(bytes: string) -> string` | Lowercase hex.                                   | Only wrong argument types.                 |
| `autumn.hex.decode`    | `(text: string) -> string`  | Decodes hex of either case.                      | `parse` for odd length or a non-hex digit. |
| `autumn.crypto.sha1`   | `(bytes: string) -> string` | SHA-1 as 40 lowercase hex characters.            | Only wrong argument types.                 |
| `autumn.crypto.sha256` | `(bytes: string) -> string` | SHA-256 as 64 lowercase hex characters.          | Only wrong argument types.                 |

```luau runnable
assert(autumn.base64.decode(autumn.base64.encode("hi")) == "hi")
assert(autumn.hex.decode("686900ab21") == "hi\0\171!")
assert(autumn.crypto.sha256("abc")
    == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
```

## `autumn.time`

| Function            | Signature                   | Arguments and result                                                                                                                                          | Error kinds                |
| ------------------- | --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------- |
| `autumn.time.now`   | `() -> number`              | Current time in whole Unix seconds (UTC).                                                                                                                     | None.                      |
| `autumn.time.parse` | `(text: string) -> number?` | Parses RFC 3339, RFC 2822 or `YYYY-MM-DD HH:MM[:SS]` as UTC. Surrounding spaces are ignored. Returns `nil` for anything else; it never raises for a bad date. | Only wrong argument types. |

```luau runnable
assert(autumn.time.parse("2024-01-02T03:04:05Z") == 1704164645)
assert(autumn.time.parse("yesterday") == nil)
assert(type(autumn.time.now()) == "number")
```

## `autumn.log` and `print`

| Function           | Signature        | Arguments and result                                        | Error kinds |
| ------------------ | ---------------- | ----------------------------------------------------------- | ----------- |
| `autumn.log.debug` | `(...any) -> ()` | Writes one debug line, hidden from the log file by default. | None.       |
| `autumn.log.info`  | `(...any) -> ()` | Writes one info line.                                       | None.       |
| `autumn.log.warn`  | `(...any) -> ()` | Writes one warning line.                                    | None.       |
| `autumn.log.error` | `(...any) -> ()` | Writes one error line.                                      | None.       |
| `print`            | `(...any) -> ()` | A global that logs like `autumn.log.info`.                  | None.       |

Arguments are converted with `tostring` and joined with spaces. Lines go to target `extension` with the extension id as a field. Values of the extension's `secret` settings of four or more characters are replaced with `<redacted>`. Lines are cut to 4 KiB. A call writes at most 200 lines; the rest are dropped and one `… N lines dropped` note is written when the call ends.

```luau runnable
print("hello", 42)
autumn.log.warn("a warning")
```

## `autumn.settings`

| Function              | Signature                                         | Arguments and result                                                                                                                                                                                                                                                                 | Error kinds                                                                                                                                 |
| --------------------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------- |
| `autumn.settings.get` | `(key: string) -> (string \| number \| boolean)?` | Returns the value of one of the extension's own settings: text and select as strings, number as a number, toggle as a boolean, secret as a string read from the OS keychain. An unset field reads its declared default, or `nil`. Values are a snapshot taken when the call started. | `invalid_argument` for an undeclared key (`no setting named "<key>" is declared in the manifest`), `keychain` when a secret cannot be read. |

```luau runnable
local ok, err = pcall(autumn.settings.get, "not_declared")
assert(not ok and string.find(err, ": invalid_argument: ", 1, true))
```

## Removed and changed builtins

`require`, `loadstring`, `getfenv` and `setfenv` are removed. So are `io`, file and process access, and `os` except `os.clock`, `os.date`, `os.difftime` and `os.time`. There is no persistent store in Phase 4. `print` writes to the log instead of a console.
