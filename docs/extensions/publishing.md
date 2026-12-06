# Publishing and updating

After reading this page you can host a repository, publish a version that updates safely, and explain the review, skip and rollback flows to a user.

Autumn ships no repository URL. Users add the repositories they trust. Every index, manifest and payload URL must be HTTPS; local file installs do not exist.

## A repository index

One URL serves one JSON object of at most **2 MiB**:

| Field            | Type    | Rule                                                                                                                                                                   |
| ---------------- | ------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `schema_version` | integer | Must be `1`. Missing gives `schema_version: missing; use 1`; anything else gives `schema_version <n> is not supported; this version of Autumn reads schema_version 1`. |
| `name`           | string  | Required, non-empty after trimming.                                                                                                                                    |
| `website`        | string  | Optional site URL. Unknown fields are ignored.                                                                                                                         |
| `description`    | string  | Optional description. Unknown fields are ignored.                                                                                                                      |
| `extensions`     | array   | Required array of complete manifests.                                                                                                                                  |

The index is cached for 15 minutes; the user can refresh it sooner. A failed refresh keeps the cached entries and marks them stale with the reason. An entry with a bad field is listed as **invalid**; one with an unsupported `api_version`, unsupported `type` or unmet `min_app_version` is listed as **incompatible**. The rest of the repository still lists.

An entry is a full manifest. It can carry the payload inline, or use `payload_url` for an HTTPS file of at most 512 KiB plus a `sha256` of its bytes. See [manifest](manifest.md).

### The first-party repository

The real index at `https://raw.githubusercontent.com/buildxlabs/autumn-extensions/main/index.json` is the publishing example:

```json runnable
{
  "schema_version": 1,
  "name": "Autumn extensions",
  "website": "https://github.com/buildxlabs/autumn-extensions",
  "description": "First-party extensions for Autumn.",
  "extensions": [
    {
      "id": "subsplease",
      "name": "SubsPlease",
      "author": "buildxlabs",
      "version": "1.0.0",
      "api_version": 1,
      "type": "torrent-provider",
      "runtime": "luau",
      "permissions": { "hosts": ["subsplease.org"] },
      "payload_url": "https://raw.githubusercontent.com/buildxlabs/autumn-extensions/main/extensions/subsplease/main.luau",
      "sha256": "ae5e78af926b7941e707520b2df2ac65479eeec457843503ef600352ac9e147e",
      "description": "Search SubsPlease anime releases.",
      "license": "MIT",
      "website": "https://subsplease.org"
    }
  ]
}
```

The entry's manifest is [`extensions/subsplease/manifest.json`](https://github.com/buildxlabs/autumn-extensions/blob/main/extensions/subsplease/manifest.json) and the source is [`extensions/subsplease/main.luau`](https://github.com/buildxlabs/autumn-extensions/blob/main/extensions/subsplease/main.luau). The fully commented source is also in [examples/subsplease.luau](examples/subsplease.luau).

URLs are normalized: scheme and host are lowercased, the default port and fragment are removed, and one trailing slash is dropped. A user name or password in the URL is refused.

## Installing

From **Marketplace**, choose an entry and install it. From **Repositories**, a direct HTTPS manifest URL can be installed too. Before the confirmation the app:

1. Fetches a `payload_url` (HTTPS, at most 512 KiB) and inlines it.
2. Checks `sha256` against the fetched bytes. A mismatch gives `payload: sha256 is <found>, but the manifest says <expected>`.
3. Validates the whole manifest, including size caps, settings and the declarative definition.
4. Loads a Luau chunk once with networking disabled. A chunk that does not compile, raises or returns no `search` function is refused. A declarative definition is compiled once.

Only then is a summary shown: id, name, version, author, origin, `type`, `runtime`, declared hosts and settings (with secrets marked). Installing the same id from a different origin asks the user to confirm a replace. Removing a repository keeps its installed extensions; they keep running and are shown as "Origin repository removed".

## Versions and compatibility

`version` is strict SemVer. Updates are offered only when the candidate is strictly higher by precedence; `+build` metadata is ignored, so `1.0.0+2` is not newer than `1.0.0`. A higher version this Autumn cannot run is shown as `<version> needs a newer Autumn` and is never offered.

`api_version` targets the host contract, not the extension's own version. Phase 4 runs `1` only. Within a version, additions are allowed; a breaking change needs a new `api_version`. `min_app_version` names the oldest Autumn that can run the package.

Autumn checks each installed extension's **own origin** — the repository it came from, matched by `id`, or the manifest URL — 30 seconds after start, then every 12 hours, and when the user asks. An extension whose repository was removed is not checked.

## What the update review shows

Before an update applies, the user reviews:

- the version change and the new version's `notes`;
- the new `api_version` and `runtime`;
- declared hosts **added**, **widened** to a wildcard (a permission change) and **removed**;
- settings changes: new required keys, removed keys, keys whose type changed and secrets that will be cleared;
- the old and new payload side by side, with a bounded unified diff. If the payload is too large to diff, the patch is omitted and flagged.

Applying keeps the previous version in a one-slot rollback, migrates settings by `(key, type)`, clears the extension's health and restarts it. A failure leaves the old version installed and running. **Skip** hides the offered version until a newer one appears. **Roll back** restores the one kept version; the user confirms the version first, and a changed slot asks for a fresh review. A hidden or removed repository is not checked for updates.
