# Phase 4 exit fixture provenance

- `subsplease_search.json` contains one complete entry from the SubsPlease
  response to `https://subsplease.org/api/?f=search&tz=UTC&s=Frieren`, captured
  on 2026-11-29. The entry's fields and magnet URIs are unchanged.
- The server reuses the search crate's Nyaa RSS and AnimeTosho JSON. It gives
  the first Nyaa item the recorded 1080p release’s date and infohash. Nyaa
  keeps the filename suffix and CRC while SubsPlease synthesizes its name,
  so the check exercises deduplication by infohash.
