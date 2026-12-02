-- Preserve the repository marker even if its repository is hidden or removed.
ALTER TABLE extensions ADD COLUMN rollback_repository_url TEXT;

-- Recover existing slots whose previous origin is still known to be a repository.
UPDATE extensions
SET rollback_repository_url = rollback_origin_url
WHERE EXISTS (
    SELECT 1 FROM repositories WHERE url = extensions.rollback_origin_url
) OR EXISTS (
    SELECT 1 FROM repository_installs
    WHERE extension_id = extensions.id AND repository_url = extensions.rollback_origin_url
);
