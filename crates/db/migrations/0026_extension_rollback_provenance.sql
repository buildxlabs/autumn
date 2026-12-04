-- Preserve the repository marker even if its repository is hidden or removed.
ALTER TABLE extensions ADD COLUMN rollback_repository_url TEXT;

-- A manifest-URL install used to leave the old repository marker behind.
-- Only a marker matching the extension's current origin came from a
-- repository; anything else would be restored onto the wrong package.
DELETE FROM repository_installs
WHERE EXISTS (
    SELECT 1 FROM extensions
    WHERE extensions.id = repository_installs.extension_id
      AND extensions.origin_url <> repository_installs.repository_url
);

-- Recover existing slots whose previous origin is still known to be a repository.
UPDATE extensions
SET rollback_repository_url = rollback_origin_url
WHERE EXISTS (
    SELECT 1 FROM repositories WHERE url = extensions.rollback_origin_url
) OR EXISTS (
    SELECT 1 FROM repository_installs
    WHERE extension_id = extensions.id AND repository_url = extensions.rollback_origin_url
);
