# Extension author guide

After reading this page you can write a torrent provider, run it in the Playground, export a package, publish it in a repository, and install it in Autumn.

An **extension** is a small package that adds a torrent indexer. Autumn runs it in a sandbox. It never ships scrapers in the app, and it cannot touch your files.

Phase 4 has two kinds of extension:

- A **Luau torrent provider**: code that returns rows. Pick this when you need to fetch more than one page, follow links, decode an API, or decide things in code.
- A **declarative source**: a JSON definition run natively in Rust. Pick this when one request and a list of selectors or paths are enough. It is shorter and has no virtual machine. Both kinds return the same rows and appear as one search lane.

The manifest carries the package. It declares an `id`, a version, the host API version, the hosts the extension may contact, and either a Luau `payload` or a `declarative` definition. Read [manifest](manifest.md) for every field.

## 10-minute quickstart

### 1. Write a provider

Create `extension.json`. The `payload` is Luau source in a JSON string. This example returns one row without a network call.

```json runnable
{
  "id": "my-first-provider",
  "name": "My First Provider",
  "author": "you",
  "version": "0.1.0",
  "api_version": 1,
  "type": "torrent-provider",
  "runtime": "luau",
  "permissions": { "hosts": [] },
  "payload": "return { search = function(request) return { { name = '[Group] Show - 01', magnet_url = 'magnet:?xt=urn:btih:a94a8fe5ccb19ba61c4c0873d391e987982fbbd3' } } } end }"
}
```

The chunk must return a table with a `search` function. See [provider](provider.md) for the request and the row fields.

### 2. Run it in the Playground

Open **Extensions → Playground**. Paste the JSON above into the editor. Enter a keyword and press **Run**. The Playground shows results, logs, timings, memory, HTTP calls and dropped fields under the real limits. See [playground](playground.md).

A small Luau snippet using the host API:

```luau runnable
local title = "One Piece"
local url = autumn.url.build("https://example.org/search", { q = title, page = 1 })
autumn.log.info("searching", url)
local parsed = autumn.time.parse("2024-01-02 03:04")
assert(parsed ~= nil)
```

### 3. Export it

Press **Export JSON** in the Playground. Autumn validates the package first and writes a complete manifest. **Copy JSON** puts the same text on the clipboard. The editor starts from a **Minimal template** if you want a blank slate.

### 4. Publish it in a repository

Host the manifest and the Luau source over HTTPS. Point a repository `index.json` at the manifest. The first-party repository is the worked example: [index.json](publishing.md#the-first-party-repository), [`extensions/subsplease/manifest.json`](https://github.com/buildxlabs/autumn-extensions/blob/main/extensions/subsplease/manifest.json) and [`extensions/subsplease/main.luau`](https://github.com/buildxlabs/autumn-extensions/blob/main/extensions/subsplease/main.luau).

A repository entry is a full manifest. Use `payload_url` for the source and `sha256` for its digest, as the real repository does. Read [publishing](publishing.md).

### 5. Install it

Open **Extensions → Repositories** and add the HTTPS index URL. Open **Marketplace**, find your extension and press **Install**. You see a summary of the hosts and settings before you confirm. A direct HTTPS manifest URL can also be installed from the same screen.

The installed provider becomes its own search lane beside Nyaa and AnimeTosho. If it breaks, the other lanes still return results.

## Where to go next

| Question                               | Page                                         |
| -------------------------------------- | -------------------------------------------- |
| What can I put in a manifest?          | [manifest.md](manifest.md)                   |
| What does `search` receive and return? | [provider.md](provider.md)                   |
| What can I call from Luau?             | [host-api.md](host-api.md)                   |
| How do I write a JSON source?          | [declarative.md](declarative.md)             |
| What are the limits and error kinds?   | [limits-and-errors.md](limits-and-errors.md) |
| Which hosts can I contact?             | [network.md](network.md)                     |
| How do settings and secrets work?      | [settings.md](settings.md)                   |
| How do versions and updates work?      | [publishing.md](publishing.md)               |
| What does the Playground show?         | [playground.md](playground.md)               |
| Where are the complete examples?       | [examples/](examples/README.md)              |
