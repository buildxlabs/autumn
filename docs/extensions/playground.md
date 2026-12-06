# The Playground

After reading this page you can run a scratch package under the real runtime, read every telemetry panel, and export a validated manifest.

Open **Extensions → Playground**. The editor holds one JSON object: a complete manifest with the Luau `payload` or `declarative` definition inline. **Minimal template** resets it to a small provider. **Load JSON** reads a file; **Export JSON** writes a validated package to a file; **Copy JSON** puts the same text on the clipboard. The **autumn.d.luau** button opens the API definitions.

## What a run does

A run uses a disposable copy of the package. It is not installed, and no installed host, health monitor or persisted settings are used. The same VM, limits and outbound guard apply:

- 32 MiB memory, 1 s of active CPU, 30 s wall time and 8 HTTP requests per call;
- declared hosts from the scratch manifest, plus one session-only LAN host exception if entered;
- a settings snapshot built from the manifest defaults and the values typed in the form. A secret can be typed or copied from an installed extension; both are redacted in output;
- a `ProviderRequest` built from the keyword, or from titles, season, episode, absolute episode and AniDB ids when a structured run is filled. **Fill from media** copies ids from a chosen library entry.

Press **Run**; the button becomes **Cancel**, and cancelling stops the call and the in-flight HTTP request. The draft survives navigation away from the tab.

## The telemetry

A finished run shows a metrics line like:

```text
Ok · 3 results · Wall 128 ms · CPU 12 / 1000 ms · Memory 240 KiB / 32 MiB · 1 / 8 requests
```

For a declarative run CPU is `0` and memory shows `—`. If the run took longer than the search lane's 10 s deadline, the line ends with `· would time out in Search`. A failed run starts with its failure kind and the error message instead of `Ok · N results`.

| Panel                   | What it shows                                                                                                                                                                                                 |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Results                 | Rows after search validation: name, infohash, size, seeders, leechers, published date, batch flag and the torrent/magnet links. The **Raw JSON** button swaps to the decoded provider rows before validation. |
| Dropped rows and fields | Row number, field name and reason for each value that was cleared or dropped.                                                                                                                                 |
| Errors                  | The failure message, including a host-call kind when there is one.                                                                                                                                            |
| Show traceback          | A redacted Luau traceback for a script error, hidden until you open it.                                                                                                                                       |
| Logs                    | Every `autumn.log.*` line and `print` call, including debug lines, in level order.                                                                                                                            |
| HTTP requests           | One line per counted attempt: method, redacted host and path, status, error, elapsed time, response bytes and redirect hops. A refused request shows its block reason.                                        |

Messages from loading the manifest, saving the export and cancelling appear above the editor.

## Exporting

**Export JSON** validates the draft as a manifest first, then writes its complete inline JSON. A draft with a `payload_url` must be fetched and inlined before the package can run or export; the app refuses to export an unfetched payload. **Copy JSON** performs the same validation and copies the text. The result can be published directly as a repository entry; see [publishing](publishing.md).

A scratch package uses the id you wrote. Installing an exported package with an id that is already installed from another origin asks for confirmation, so use a unique slug while experimenting.
