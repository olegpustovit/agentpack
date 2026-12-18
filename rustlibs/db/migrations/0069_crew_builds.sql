ALTER TABLE sessions ADD COLUMN crew_link TEXT NOT NULL DEFAULT '';

CREATE INDEX crew_builds_active ON crew_items(account,author_id)
WHERE kind='build' AND author_kind='agent' AND json_extract(body,'$.state') IN ('unknown','starting','working','needs_you');
