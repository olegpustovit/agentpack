ALTER TABLE crew_threads ADD COLUMN node_id TEXT NOT NULL DEFAULT '';
ALTER TABLE crew_wakes ADD COLUMN runtime TEXT NOT NULL DEFAULT '{}';
DROP TABLE crew_authority;
DROP TABLE crew_bootstrap;
DELETE FROM mesh_settings WHERE key='crew_handoff';

-- These cells now resolve by the shared HLC and node stamp.
UPDATE field_clock SET revision=0 WHERE "table" IN ('crew_agents','crew_memories','crew_wakes') AND revision<>0;

-- Keep batch positions while retiring the old control records.
DELETE FROM sync_log WHERE "table"='crew_authority' OR ("table"='mesh_settings' AND pk=CAST('["crew_handoff"]' AS BLOB));
DELETE FROM field_clock WHERE "table"='crew_authority' OR ("table"='mesh_settings' AND pk=CAST('["crew_handoff"]' AS BLOB));
