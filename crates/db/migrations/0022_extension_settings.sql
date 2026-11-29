-- Per-extension settings (ADR 0012, #265 §3, #307). Non-secret values only:
-- `secret` values live in the OS keychain and never reach this table. Each
-- value is the JSON encoding of its string, number or boolean. LAN host
-- exceptions (#270) are exact hosts or `host:port`s the user approved for
-- one extension. Both go with the extension's row.
CREATE TABLE extension_settings (
    extension_id TEXT NOT NULL REFERENCES extensions (id) ON DELETE CASCADE,
    key          TEXT NOT NULL,
    value        TEXT NOT NULL,
    PRIMARY KEY (extension_id, key)
) STRICT;

CREATE TABLE extension_lan_hosts (
    extension_id TEXT NOT NULL REFERENCES extensions (id) ON DELETE CASCADE,
    host         TEXT NOT NULL,
    PRIMARY KEY (extension_id, host)
) STRICT;
