# Local macOS build for testing

This is a **debug** build of Autumn for Apple silicon, packaged by
[`scripts/package-macos.sh`](../../scripts/package-macos.sh). It is for local
testing only: it is ad-hoc signed, has no Developer ID, and includes the
local-only diagnostics described below. It is not a release artifact.

## Artifacts

| File                                                                     | Purpose                                       |
| ------------------------------------------------------------------------ | --------------------------------------------- |
| `/Users/gaurav/personal/projects/autumn/dist/Autumn.app`                 | The runnable app bundle                       |
| `/Users/gaurav/personal/projects/autumn/dist/Autumn-dev-macos-arm64.zip` | The same bundle, zipped for copying elsewhere |

The bundle identifier is `dev.buildxlabs.autumn` and the executable is an
`arm64` Mach-O. Verify either with:

```sh
codesign -dv /Users/gaurav/personal/projects/autumn/dist/Autumn.app
file /Users/gaurav/personal/projects/autumn/dist/Autumn.app/Contents/MacOS/autumn
```

## Install and launch

Run this from a terminal (the `xattr` step is what stops Gatekeeper from
refusing an ad-hoc-signed app copied from another place):

```sh
ditto -x -k \
  /Users/gaurav/personal/projects/autumn/dist/Autumn-dev-macos-arm64.zip \
  /private/tmp/autumn-dev
mv /private/tmp/autumn-dev/Autumn.app /Applications/
xattr -cr /Applications/Autumn.app
open -a Autumn
```

If macOS still says the app cannot be verified, right-click `Autumn.app` in
Finder and choose **Open**, then confirm. You can also run it in place without
installing:

```sh
open /Users/gaurav/personal/projects/autumn/dist/Autumn.app
```

Quit with `Cmd-Q`, or `pkill -f 'Autumn.app/Contents/MacOS/autumn'` if it hangs.

## First launch

An old database from an earlier build was left in the app data directory. Its
migration 4 was named `palette`, while this build expects `local file`, so
opening it fails with `VersionMismatch(4)`. The files were **preserved**, not
deleted:

```
~/Library/Application Support/dev.buildxlabs.Autumn/autumn.db.legacy-2026-12-06
~/Library/Application Support/dev.buildxlabs.Autumn/autumn.db-wal.legacy-2026-12-06
~/Library/Application Support/dev.buildxlabs.Autumn/autumn.db-shm.legacy-2026-12-06
```

A fresh database is created on first launch, so the app starts with empty
settings and library. If you need the old data later, quit the app and rename
the `.legacy-2026-12-06` files back to their original names — but the current
build will refuse to open that database.

## The SubsPlease check (#320)

1. Launch Autumn and open **Extensions → Repositories**.
2. Add this repository URL:
   `https://raw.githubusercontent.com/buildxlabs/autumn-extensions/main/index.json`
3. Open **Extensions → Marketplace** and install **SubsPlease**. Approve its
   declared hosts and any settings it asks for.
4. Search for a currently airing show.
5. You should see SubsPlease results alongside the Nyaa results.

If anything fails, collect the diagnostics below and attach them to issue
#320.

## Where to look when something goes wrong

All of these live under
`~/Library/Application Support/dev.buildxlabs.Autumn/`:

| Path                           | Contains                                        |
| ------------------------------ | ----------------------------------------------- |
| `logs/autumn.YYYY-MM-DD.log`   | The normal rolling log (UTC dates, last 7 days) |
| `diagnostics/crash-<time>.txt` | One file per panic, with a backtrace            |
| `diagnostics/errors.log`       | ERROR-level events only, one line each          |

For more detail while reproducing a bug, launch from a terminal so stderr is
visible and raise the log level:

```sh
RUST_LOG=debug /Applications/Autumn.app/Contents/MacOS/autumn
```

`RUST_LOG` affects both the log file and stderr. It does not make diagnostics
send anything anywhere.

### What the dev telemetry does, and does not do

- **Panics:** a hook writes a crash report with the panic text, source location,
  thread, version, OS/arch, timestamp and a forced backtrace, then calls the
  normal panic hook so stderr still shows it.
- **Errors:** a tracing layer appends ERROR events to `errors.log`. WARN and
  INFO events are excluded; transport diagnostics that can expose
  extension-chosen hostnames are excluded by the same filter the log file uses.
- **Redaction:** the home directory and the app data directory are replaced with
  `<home>` and `<data>` before anything is written. No tokens are recorded.
- **Local only:** there is no network endpoint, upload, analytics SDK or opt-in
  prompt. The files stay in the directory above until you copy them.
- **Debug builds only:** the hook and error layer are installed through
  `#[cfg(debug_assertions)]`; a release build installs neither.

Check that the code works with:

```sh
cd /Users/gaurav/personal/projects/autumn
direnv exec . cargo test -p autumn diagnostics
```

The tests cover crash-report contents, path redaction, panic capture and the
error-only filter. Review a report yourself before sharing it, even after
redaction.

## Rebuilding and cleanup

Requires a Nix dev shell (`direnv allow`); the script runs the pinned toolchain
and rebuilds the bundle and zip in place:

```sh
cd /Users/gaurav/personal/projects/autumn
./scripts/package-macos.sh
```

To remove the test build and start over:

```sh
rm -rf /Applications/Autumn.app /private/tmp/autumn-dev
rm -rf /Users/gaurav/personal/projects/autumn/dist
```

Removing the app does **not** remove its database, logs or diagnostics in
`~/Library/Application Support/dev.buildxlabs.Autumn/`.
