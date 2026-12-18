ALTER TABLE sessions ADD COLUMN project_key TEXT NOT NULL DEFAULT '';

-- One row per project key (normalized origin, local:<node>:<repo>, or dir:<node>:<folder>): where its pack lives.
CREATE TABLE project_packs (
    key TEXT NOT NULL PRIMARY KEY,
    location TEXT NOT NULL DEFAULT '',
    agentpack_id TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL DEFAULT ''
);
