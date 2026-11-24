-- Les repos GitHub peuvent être renommés : name_with_owner n'est pas unique au niveau global.
ALTER TABLE repos DROP CONSTRAINT IF EXISTS repos_name_with_owner_key;
CREATE INDEX IF NOT EXISTS idx_repos_name ON repos (name_with_owner);
