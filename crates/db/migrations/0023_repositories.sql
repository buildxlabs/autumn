-- Extension repositories (ADR 0013, #266 §1–3). `url` is the normalized
-- HTTPS index URL, unique. `index_json` is the last index body that parsed,
-- kept when a later refresh fails; `last_error` is why the last refresh
-- failed, cleared by the next success. No repository ships preset (#274).
CREATE TABLE repositories (
    url          TEXT    NOT NULL PRIMARY KEY,
    name         TEXT,
    hidden       INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0, 1)),
    index_json   TEXT,
    refreshed_at INTEGER, -- Unix seconds of the last refresh attempt
    last_error   TEXT,
    added_at     INTEGER NOT NULL -- Unix seconds
) STRICT;

-- Which repository an installed extension came from. Not tied to
-- `repositories`: removing a repository keeps these rows, so its installs
-- can be shown as "Origin repository removed" until the URL is re-added.
CREATE TABLE repository_installs (
    extension_id   TEXT NOT NULL PRIMARY KEY REFERENCES extensions (id) ON DELETE CASCADE,
    repository_url TEXT NOT NULL
) STRICT;
