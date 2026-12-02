-- Keep the retry timestamp and record the age of the cached index separately.
ALTER TABLE repositories RENAME COLUMN refreshed_at TO last_attempted_at;
ALTER TABLE repositories ADD COLUMN refreshed_at INTEGER;

-- A legacy stale row only recorded the failed attempt's timestamp. Its cached
-- index's age is unknown until the next successful refresh.
UPDATE repositories SET refreshed_at = last_attempted_at
WHERE index_json IS NOT NULL AND last_error IS NULL;
