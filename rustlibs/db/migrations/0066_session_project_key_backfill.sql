-- Sessions started before 0065 recorded only their origin, which is their project key.
-- Every node backfills its own copy, so the rewrite is not captured as a replicated change.
UPDATE sync_meta SET applying=1 WHERE id=1;
UPDATE sessions SET project_key=project_origin WHERE project_key='' AND project_origin!='';
UPDATE sync_meta SET applying=0 WHERE id=1;
