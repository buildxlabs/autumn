-- Reviewed updates (ADR 0013, #266 §4, #311). `rollback_*` is the one-slot
-- snapshot of the package an update replaced, cleared by a rollback.
-- `skipped_version` is the offer the user skipped; a newer one is offered.
ALTER TABLE extensions ADD COLUMN rollback_origin_url    TEXT;
ALTER TABLE extensions ADD COLUMN rollback_version       TEXT;
ALTER TABLE extensions ADD COLUMN rollback_type          TEXT;
ALTER TABLE extensions ADD COLUMN rollback_runtime       TEXT;
ALTER TABLE extensions ADD COLUMN rollback_manifest_json TEXT;
ALTER TABLE extensions ADD COLUMN rollback_payload       TEXT;
ALTER TABLE extensions ADD COLUMN skipped_version        TEXT;
