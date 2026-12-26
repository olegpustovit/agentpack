INSERT INTO sync_meta(id,site) SELECT 1,unhex(substr(node_id,6)) FROM local_node WHERE id=1;
CREATE TEMP TABLE legacy_deletes("table" TEXT NOT NULL,pk BLOB NOT NULL);
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/acp_session_owners/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "acp_session_owners") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'acp_session_owners',CAST(json_array(t."node_id",t."key") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "acp_session_owners" t JOIN sync_batches b ON b.token='seed/acp_session_owners/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/acp_session_owners/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'acp_session_owners',CAST(json_array(t."node_id",t."key") AS BLOB),'folder_id',t."folder_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "acp_session_owners" t JOIN sync_batches b ON b.token='seed/acp_session_owners/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/acp_session_owners/*' AND l."column"='folder_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'acp_session_owners',CAST(json_array(t."node_id",t."key") AS BLOB),'harness',t."harness",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "acp_session_owners" t JOIN sync_batches b ON b.token='seed/acp_session_owners/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/acp_session_owners/*' AND l."column"='harness';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'acp_session_owners',CAST(json_array(t."node_id",t."key") AS BLOB),'owner_email',t."owner_email",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "acp_session_owners" t JOIN sync_batches b ON b.token='seed/acp_session_owners/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/acp_session_owners/*' AND l."column"='owner_email';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'acp_session_owners',CAST(json_array(t."node_id",t."key") AS BLOB),'started_by',t."started_by",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "acp_session_owners" t JOIN sync_batches b ON b.token='seed/acp_session_owners/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/acp_session_owners/*' AND l."column"='started_by';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/agent_credentials/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "agent_credentials") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'agent_credentials',CAST(json_array(t."key") AS BLOB),'value',t."value",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "agent_credentials" t JOIN sync_batches b ON b.token='seed/agent_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,CASE WHEN json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/agent_credentials/*' AND l."column"='value';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/agent_defaults/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "agent_defaults") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'agent_defaults',CAST(json_array(t."key") AS BLOB),'value',t."value",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "agent_defaults" t JOIN sync_batches b ON b.token='seed/agent_defaults/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/agent_defaults/*' AND l."column"='value';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/agent_snapshots/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "agent_snapshots") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'agent_snapshots',CAST(json_array(t."node_id",t."harness",t."definition_root",t."mode",t."agent_version") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "agent_snapshots" t JOIN sync_batches b ON b.token='seed/agent_snapshots/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/agent_snapshots/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'agent_snapshots',CAST(json_array(t."node_id",t."harness",t."definition_root",t."mode",t."agent_version") AS BLOB),'snapshot',t."snapshot",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "agent_snapshots" t JOIN sync_batches b ON b.token='seed/agent_snapshots/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/agent_snapshots/*' AND l."column"='snapshot';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'agent_snapshots',CAST(json_array(t."node_id",t."harness",t."definition_root",t."mode",t."agent_version") AS BLOB),'updated_at',t."updated_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "agent_snapshots" t JOIN sync_batches b ON b.token='seed/agent_snapshots/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/agent_snapshots/*' AND l."column"='updated_at';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/app_instances/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "app_instances") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'account_id',t."account_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='account_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'ended_at',t."ended_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='ended_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'error_code',t."error_code",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='error_code';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'exit_code',t."exit_code",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='exit_code';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'port',t."port",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='port';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'project_key',t."project_key",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='project_key';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'run_id',t."run_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='run_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'started_at',t."started_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='started_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'state',t."state",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='state';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'trace_id',t."trace_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='trace_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'updated_at',t."updated_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='updated_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'app_instances',CAST(json_array(t."node_id",t."directory",t."name") AS BLOB),'url_path',t."url_path",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "app_instances" t JOIN sync_batches b ON b.token='seed/app_instances/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/app_instances/*' AND l."column"='url_path';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/archive_blobs/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "archive_blobs") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'archive_blobs',CAST(json_array(t."session_id",t."sha") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "archive_blobs" t JOIN sync_batches b ON b.token='seed/archive_blobs/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/archive_blobs/*' AND l."column"='-row';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/archive_edits/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "archive_edits") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'archive_edits',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "archive_edits" t JOIN sync_batches b ON b.token='seed/archive_edits/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/archive_edits/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'archive_edits',CAST(json_array(t."id") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "archive_edits" t JOIN sync_batches b ON b.token='seed/archive_edits/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/archive_edits/*' AND l."column"='body';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'archive_edits',CAST(json_array(t."id") AS BLOB),'edit',t."edit",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "archive_edits" t JOIN sync_batches b ON b.token='seed/archive_edits/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/archive_edits/*' AND l."column"='edit';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/archive_event_clocks/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "archive_event_clocks") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'archive_event_clocks',CAST(json_array(hex(t."pk")) AS BLOB),'clock',t."clock",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "archive_event_clocks" t JOIN sync_batches b ON b.token='seed/archive_event_clocks/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/archive_event_clocks/*' AND l."column"='clock';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/blob_locations/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "blob_locations") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'blob_locations',CAST(json_array(t."sha",t."node_id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "blob_locations" t JOIN sync_batches b ON b.token='seed/blob_locations/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/blob_locations/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'blob_locations',CAST(json_array(t."sha",t."node_id") AS BLOB),'session_id',t."session_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "blob_locations" t JOIN sync_batches b ON b.token='seed/blob_locations/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/blob_locations/*' AND l."column"='session_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'blob_locations',CAST(json_array(t."sha",t."node_id") AS BLOB),'size',t."size",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "blob_locations" t JOIN sync_batches b ON b.token='seed/blob_locations/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/blob_locations/*' AND l."column"='size';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/cache_locations/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "cache_locations") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'cache_locations',CAST(json_array(t."cache_key",t."node_id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "cache_locations" t JOIN sync_batches b ON b.token='seed/cache_locations/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/cache_locations/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'cache_locations',CAST(json_array(t."cache_key",t."node_id") AS BLOB),'content_hash',t."content_hash",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "cache_locations" t JOIN sync_batches b ON b.token='seed/cache_locations/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/cache_locations/*' AND l."column"='content_hash';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'cache_locations',CAST(json_array(t."cache_key",t."node_id") AS BLOB),'size',t."size",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "cache_locations" t JOIN sync_batches b ON b.token='seed/cache_locations/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/cache_locations/*' AND l."column"='size';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'cache_locations',CAST(json_array(t."cache_key",t."node_id") AS BLOB),'verified_at',t."verified_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "cache_locations" t JOIN sync_batches b ON b.token='seed/cache_locations/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/cache_locations/*' AND l."column"='verified_at';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/conversation_events/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "conversation_events") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'conversation_events',CAST(json_array(t."session_id",t."seq") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "conversation_events" t JOIN sync_batches b ON b.token='seed/conversation_events/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
			SELECT l.pk,l.hlc,l.node,b.origin,b.id,0 FROM sync_batches b JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/conversation_events/*';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_agents/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_agents") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_agents',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_agents" t JOIN sync_batches b ON b.token='seed/crew_agents/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_agents/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_agents',CAST(json_array(t."id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_agents" t JOIN sync_batches b ON b.token='seed/crew_agents/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_agents/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_agents',CAST(json_array(t."id") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_agents" t JOIN sync_batches b ON b.token='seed/crew_agents/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_agents/*' AND l."column"='created_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_agents',CAST(json_array(t."id") AS BLOB),'spec',t."spec",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_agents" t JOIN sync_batches b ON b.token='seed/crew_agents/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_agents/*' AND l."column"='spec';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_items/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_items") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'at',t."at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'author_id',t."author_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='author_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'author_kind',t."author_kind",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='author_kind';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='body';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'id',t."id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'kind',t."kind",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='kind';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'op_id',t."op_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='op_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'reply_to',t."reply_to",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='reply_to';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_items',CAST(json_array(t."thread_id",t."seq") AS BLOB),'targets',t."targets",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_items" t JOIN sync_batches b ON b.token='seed/crew_items/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_items/*' AND l."column"='targets';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_members/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_members") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_members',CAST(json_array(t."thread_id",t."agent_id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_members" t JOIN sync_batches b ON b.token='seed/crew_members/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_members/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_members',CAST(json_array(t."thread_id",t."agent_id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_members" t JOIN sync_batches b ON b.token='seed/crew_members/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_members/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_members',CAST(json_array(t."thread_id",t."agent_id") AS BLOB),'spec',t."spec",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_members" t JOIN sync_batches b ON b.token='seed/crew_members/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,CASE WHEN json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_members/*' AND l."column"='spec';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_memories/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_memories") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'author',t."author",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='author';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'kind',t."kind",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='kind';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'recorded_at',t."recorded_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='recorded_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'scope',t."scope",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='scope';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'scope_id',t."scope_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='scope_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'source_quote',t."source_quote",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='source_quote';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'source_seq',t."source_seq",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='source_seq';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'source_thread',t."source_thread",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='source_thread';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'state',t."state",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='state';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'stated',t."stated",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='stated';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'supersedes',t."supersedes",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='supersedes';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'text',t."text",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='text';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_memories',CAST(json_array(t."id") AS BLOB),'valid_from',t."valid_from",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_memories" t JOIN sync_batches b ON b.token='seed/crew_memories/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_memories/*' AND l."column"='valid_from';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_threads/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_threads") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_threads',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_threads" t JOIN sync_batches b ON b.token='seed/crew_threads/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_threads/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_threads',CAST(json_array(t."id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_threads" t JOIN sync_batches b ON b.token='seed/crew_threads/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_threads/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_threads',CAST(json_array(t."id") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_threads" t JOIN sync_batches b ON b.token='seed/crew_threads/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_threads/*' AND l."column"='created_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_threads',CAST(json_array(t."id") AS BLOB),'node_id',t."node_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_threads" t JOIN sync_batches b ON b.token='seed/crew_threads/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_threads/*' AND l."column"='node_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_threads',CAST(json_array(t."id") AS BLOB),'spec',t."spec",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_threads" t JOIN sync_batches b ON b.token='seed/crew_threads/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,CASE WHEN json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_threads/*' AND l."column"='spec';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_turns/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_turns") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'agent_id',t."agent_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='agent_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'chain_depth',t."chain_depth",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='chain_depth';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'chain_root',t."chain_root",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='chain_root';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'execution',t."execution",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,CASE WHEN json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='execution';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'thread_id',t."thread_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='thread_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_turns',CAST(json_array(t."id") AS BLOB),'trigger_seq',t."trigger_seq",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_turns" t JOIN sync_batches b ON b.token='seed/crew_turns/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_turns/*' AND l."column"='trigger_seq';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_wake_runs/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_wake_runs") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_wake_runs',CAST(json_array(t."wake_id",t."slot") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_wake_runs" t JOIN sync_batches b ON b.token='seed/crew_wake_runs/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_wake_runs/*' AND l."column"='account';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/crew_wakes/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "crew_wakes") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_wakes',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_wakes" t JOIN sync_batches b ON b.token='seed/crew_wakes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_wakes/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_wakes',CAST(json_array(t."id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_wakes" t JOIN sync_batches b ON b.token='seed/crew_wakes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_wakes/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_wakes',CAST(json_array(t."id") AS BLOB),'agent_id',t."agent_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_wakes" t JOIN sync_batches b ON b.token='seed/crew_wakes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_wakes/*' AND l."column"='agent_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_wakes',CAST(json_array(t."id") AS BLOB),'runtime',t."runtime",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_wakes" t JOIN sync_batches b ON b.token='seed/crew_wakes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_wakes/*' AND l."column"='runtime';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_wakes',CAST(json_array(t."id") AS BLOB),'spec',t."spec",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_wakes" t JOIN sync_batches b ON b.token='seed/crew_wakes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_wakes/*' AND l."column"='spec';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'crew_wakes',CAST(json_array(t."id") AS BLOB),'thread_id',t."thread_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "crew_wakes" t JOIN sync_batches b ON b.token='seed/crew_wakes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/crew_wakes/*' AND l."column"='thread_id';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/git_identities/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "git_identities") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='created_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'created_node',t."created_node",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='created_node';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'email',t."email",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='email';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'label',t."label",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='label';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'name',t."name",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='name';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identities',CAST(json_array(t."id") AS BLOB),'secret',t."secret",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identities" t JOIN sync_batches b ON b.token='seed/git_identities/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,CASE WHEN json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identities/*' AND l."column"='secret';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/git_identity_bindings/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "git_identity_bindings") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identity_bindings',CAST(json_array(t."account",t."scope",t."target",t."node_id") AS BLOB),'identity_id',t."identity_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identity_bindings" t JOIN sync_batches b ON b.token='seed/git_identity_bindings/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identity_bindings/*' AND l."column"='identity_id';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/git_identity_defaults/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "git_identity_defaults") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'git_identity_defaults',CAST(json_array(t."account") AS BLOB),'identity_id',t."identity_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "git_identity_defaults" t JOIN sync_batches b ON b.token='seed/git_identity_defaults/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/git_identity_defaults/*' AND l."column"='identity_id';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/issue_counts/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "issue_counts") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issue_counts',CAST(json_array(t."fingerprint",t."node_id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issue_counts" t JOIN sync_batches b ON b.token='seed/issue_counts/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issue_counts/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issue_counts',CAST(json_array(t."fingerprint",t."node_id") AS BLOB),'count',t."count",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issue_counts" t JOIN sync_batches b ON b.token='seed/issue_counts/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issue_counts/*' AND l."column"='count';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issue_counts',CAST(json_array(t."fingerprint",t."node_id") AS BLOB),'first_seen',t."first_seen",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issue_counts" t JOIN sync_batches b ON b.token='seed/issue_counts/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issue_counts/*' AND l."column"='first_seen';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issue_counts',CAST(json_array(t."fingerprint",t."node_id") AS BLOB),'last_seen',t."last_seen",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issue_counts" t JOIN sync_batches b ON b.token='seed/issue_counts/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issue_counts/*' AND l."column"='last_seen';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issue_counts',CAST(json_array(t."fingerprint",t."node_id") AS BLOB),'last_trace',t."last_trace",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issue_counts" t JOIN sync_batches b ON b.token='seed/issue_counts/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issue_counts/*' AND l."column"='last_trace';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issue_counts',CAST(json_array(t."fingerprint",t."node_id") AS BLOB),'last_version',t."last_version",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issue_counts" t JOIN sync_batches b ON b.token='seed/issue_counts/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issue_counts/*' AND l."column"='last_version';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/issues/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "issues") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'first_seen',t."first_seen",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='first_seen';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'kind',t."kind",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='kind';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'note',t."note",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='note';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'regressed',t."regressed",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='regressed';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'resolved_at',t."resolved_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='resolved_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'resolved_by',t."resolved_by",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='resolved_by';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'resolved_version',t."resolved_version",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='resolved_version';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'sample',t."sample",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='sample';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'status',t."status",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='status';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'issues',CAST(json_array(t."fingerprint") AS BLOB),'title',t."title",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "issues" t JOIN sync_batches b ON b.token='seed/issues/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/issues/*' AND l."column"='title';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/limit_samples/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "limit_samples") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'limit_samples',CAST(json_array(t."hour",t."node_id",t."harness",t."window_id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "limit_samples" t JOIN sync_batches b ON b.token='seed/limit_samples/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/limit_samples/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'limit_samples',CAST(json_array(t."hour",t."node_id",t."harness",t."window_id") AS BLOB),'reset_at',t."reset_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "limit_samples" t JOIN sync_batches b ON b.token='seed/limit_samples/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/limit_samples/*' AND l."column"='reset_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'limit_samples',CAST(json_array(t."hour",t."node_id",t."harness",t."window_id") AS BLOB),'used_percent',t."used_percent",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "limit_samples" t JOIN sync_batches b ON b.token='seed/limit_samples/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/limit_samples/*' AND l."column"='used_percent';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/limits/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "limits") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'limits',CAST(json_array(t."node_id",t."harness") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "limits" t JOIN sync_batches b ON b.token='seed/limits/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/limits/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'limits',CAST(json_array(t."node_id",t."harness") AS BLOB),'collected_at',t."collected_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "limits" t JOIN sync_batches b ON b.token='seed/limits/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/limits/*' AND l."column"='collected_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'limits',CAST(json_array(t."node_id",t."harness") AS BLOB),'snapshot',t."snapshot",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "limits" t JOIN sync_batches b ON b.token='seed/limits/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/limits/*' AND l."column"='snapshot';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/mcp_credential_approvals/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "mcp_credential_approvals") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credential_approvals',CAST(json_array(t."credential_id",t."module") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credential_approvals" t JOIN sync_batches b ON b.token='seed/mcp_credential_approvals/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credential_approvals/*' AND l."column"='created_at';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/mcp_credentials/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "mcp_credentials") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'account',t."account",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='account';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'client',t."client",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='client';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='created_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'created_node',t."created_node",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='created_node';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'kind',t."kind",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='kind';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'label',t."label",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='label';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'match',t."match",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='match';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mcp_credentials',CAST(json_array(t."id") AS BLOB),'state',t."state",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mcp_credentials" t JOIN sync_batches b ON b.token='seed/mcp_credentials/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,CASE WHEN json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mcp_credentials/*' AND l."column"='state';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/mesh_nodes/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "mesh_nodes") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mesh_nodes',CAST(json_array(t."node_id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mesh_nodes" t JOIN sync_batches b ON b.token='seed/mesh_nodes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mesh_nodes/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mesh_nodes',CAST(json_array(t."node_id") AS BLOB),'app_version',t."app_version",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mesh_nodes" t JOIN sync_batches b ON b.token='seed/mesh_nodes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mesh_nodes/*' AND l."column"='app_version';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mesh_nodes',CAST(json_array(t."node_id") AS BLOB),'name',t."name",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mesh_nodes" t JOIN sync_batches b ON b.token='seed/mesh_nodes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mesh_nodes/*' AND l."column"='name';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mesh_nodes',CAST(json_array(t."node_id") AS BLOB),'schema_version',t."schema_version",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mesh_nodes" t JOIN sync_batches b ON b.token='seed/mesh_nodes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mesh_nodes/*' AND l."column"='schema_version';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mesh_nodes',CAST(json_array(t."node_id") AS BLOB),'site_id',t."site_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mesh_nodes" t JOIN sync_batches b ON b.token='seed/mesh_nodes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mesh_nodes/*' AND l."column"='site_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mesh_nodes',CAST(json_array(t."node_id") AS BLOB),'updated_at',t."updated_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mesh_nodes" t JOIN sync_batches b ON b.token='seed/mesh_nodes/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mesh_nodes/*' AND l."column"='updated_at';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/mesh_settings/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "mesh_settings") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'mesh_settings',CAST(json_array(t."key") AS BLOB),'value',t."value",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "mesh_settings" t JOIN sync_batches b ON b.token='seed/mesh_settings/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/mesh_settings/*' AND l."column"='value';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/node_settings/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "node_settings") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'node_settings',CAST(json_array(t."node_id",t."key") AS BLOB),'value',t."value",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "node_settings" t JOIN sync_batches b ON b.token='seed/node_settings/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/node_settings/*' AND l."column"='value';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/omp_settings/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "omp_settings") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'omp_settings',CAST(json_array(t."key") AS BLOB),'value',t."value",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "omp_settings" t JOIN sync_batches b ON b.token='seed/omp_settings/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/omp_settings/*' AND l."column"='value';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/project_app_configs/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "project_app_configs") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'project_app_configs',CAST(json_array(t."project_key") AS BLOB),'spec',t."spec",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "project_app_configs" t JOIN sync_batches b ON b.token='seed/project_app_configs/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/project_app_configs/*' AND l."column"='spec';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/project_app_secret_bindings/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "project_app_secret_bindings") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'project_app_secret_bindings',CAST(json_array(t."project_key",t."account_id",t."name") AS BLOB),'credential_id',t."credential_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "project_app_secret_bindings" t JOIN sync_batches b ON b.token='seed/project_app_secret_bindings/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/project_app_secret_bindings/*' AND l."column"='credential_id';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/project_packs/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "project_packs") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'project_packs',CAST(json_array(t."key") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "project_packs" t JOIN sync_batches b ON b.token='seed/project_packs/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/project_packs/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'project_packs',CAST(json_array(t."key") AS BLOB),'agentpack_id',t."agentpack_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "project_packs" t JOIN sync_batches b ON b.token='seed/project_packs/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/project_packs/*' AND l."column"='agentpack_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'project_packs',CAST(json_array(t."key") AS BLOB),'location',t."location",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "project_packs" t JOIN sync_batches b ON b.token='seed/project_packs/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/project_packs/*' AND l."column"='location';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'project_packs',CAST(json_array(t."key") AS BLOB),'name',t."name",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "project_packs" t JOIN sync_batches b ON b.token='seed/project_packs/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/project_packs/*' AND l."column"='name';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/push_keys/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "push_keys") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_keys',CAST(json_array(t."public_key") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_keys" t JOIN sync_batches b ON b.token='seed/push_keys/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_keys/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_keys',CAST(json_array(t."public_key") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_keys" t JOIN sync_batches b ON b.token='seed/push_keys/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_keys/*' AND l."column"='created_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_keys',CAST(json_array(t."public_key") AS BLOB),'private_key',t."private_key",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_keys" t JOIN sync_batches b ON b.token='seed/push_keys/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_keys/*' AND l."column"='private_key';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/push_subscriptions/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "push_subscriptions") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'auth',t."auth",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='auth';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='created_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'created_node',t."created_node",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='created_node';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'email',t."email",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='email';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'event_mask',t."event_mask",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='event_mask';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'p256dh',t."p256dh",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='p256dh';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'push_subscriptions',CAST(json_array(t."endpoint") AS BLOB),'public_key',t."public_key",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "push_subscriptions" t JOIN sync_batches b ON b.token='seed/push_subscriptions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/push_subscriptions/*' AND l."column"='public_key';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/registry_drafts/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "registry_drafts") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'registry_drafts',CAST(json_array(t."id") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "registry_drafts" t JOIN sync_batches b ON b.token='seed/registry_drafts/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/registry_drafts/*' AND l."column"='body';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/registry_heads/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "registry_heads") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'registry_heads',CAST(json_array(t."agentpack_id") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "registry_heads" t JOIN sync_batches b ON b.token='seed/registry_heads/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/registry_heads/*' AND l."column"='body';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/registry_names/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "registry_names") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'registry_names',CAST(json_array(t."digest") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "registry_names" t JOIN sync_batches b ON b.token='seed/registry_names/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/registry_names/*' AND l."column"='body';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/registry_objects/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "registry_objects") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'registry_objects',CAST(json_array(t."digest") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "registry_objects" t JOIN sync_batches b ON b.token='seed/registry_objects/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/registry_objects/*' AND l."column"='body';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/registry_tombstones/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "registry_tombstones") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'registry_tombstones',CAST(json_array(t."digest") AS BLOB),'body',t."body",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "registry_tombstones" t JOIN sync_batches b ON b.token='seed/registry_tombstones/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/registry_tombstones/*' AND l."column"='body';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/sessions/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "sessions") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'account_private',t."account_private",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='account_private';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'agent_capabilities',t."agent_capabilities",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='agent_capabilities';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'agent_session_id',t."agent_session_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='agent_session_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'archived_at',t."archived_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='archived_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'archived_seq',t."archived_seq",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='archived_seq';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'cache_read_tokens',t."cache_read_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='cache_read_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'cache_write_tokens',t."cache_write_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='cache_write_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'closed_at',t."closed_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='closed_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'code_mode',t."code_mode",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='code_mode';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'conversation_state',t."conversation_state",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='conversation_state';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'conversation_truncated',t."conversation_truncated",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='conversation_truncated';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'cost_micros',t."cost_micros",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='cost_micros';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'crew_link',t."crew_link",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='crew_link';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'definition_root',t."definition_root",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='definition_root';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'directory',t."directory",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='directory';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'ended_at',t."ended_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='ended_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'folder_id',t."folder_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='folder_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'git_identity',t."git_identity",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='git_identity';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'goal',t."goal",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='goal';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'harness',t."harness",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='harness';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'hidden',t."hidden",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='hidden';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'input_tokens',t."input_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='input_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'keep_native_subagents',t."keep_native_subagents",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='keep_native_subagents';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'last_event_at',t."last_event_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='last_event_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'last_seq',t."last_seq",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='last_seq';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'last_used',t."last_used",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='last_used';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'mode',t."mode",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='mode';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'model',t."model",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='model';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'name',t."name",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='name';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'node_id',t."node_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='node_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'origin_id',t."origin_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='origin_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'output_tokens',t."output_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='output_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'owner_email',t."owner_email",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='owner_email';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'parent_id',t."parent_id",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='parent_id';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'project_key',t."project_key",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='project_key';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'project_origin',t."project_origin",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='project_origin';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'replace_shell',t."replace_shell",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='replace_shell';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'started_at',t."started_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='started_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'started_by',t."started_by",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='started_by';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'state',t."state",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='state';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'subagents',t."subagents",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='subagents';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'title',t."title",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='title';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'tools',t."tools",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='tools';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'transport',t."transport",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='transport';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'turns',t."turns",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='turns';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'waiting',t."waiting",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='waiting';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'wanted_config',t."wanted_config",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='wanted_config';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'sessions',CAST(json_array(t."id") AS BLOB),'worktree_of',t."worktree_of",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "sessions" t JOIN sync_batches b ON b.token='seed/sessions/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/sessions/*' AND l."column"='worktree_of';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/usage_hourly/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "usage_hourly") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'agent_ms',t."agent_ms",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='agent_ms';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'cache_read_tokens',t."cache_read_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='cache_read_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'cache_write_tokens',t."cache_write_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='cache_write_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'cost_micros',t."cost_micros",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='cost_micros';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'input_tokens',t."input_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='input_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'output_tokens',t."output_tokens",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='output_tokens';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'sessions',t."sessions",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='sessions';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'usage_hourly',CAST(json_array(t."hour",t."node_id",t."harness",t."folder_id",t."model") AS BLOB),'turns',t."turns",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "usage_hourly" t JOIN sync_batches b ON b.token='seed/usage_hourly/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/usage_hourly/*' AND l."column"='turns';
INSERT INTO sync_batches(origin,seq,token)
		SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'seed/users/'||bucket
		FROM (SELECT DISTINCT rowid/64 AS bucket FROM "users") CROSS JOIN sync_meta;
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'users',CAST(json_array(t."email") AS BLOB),'-row',NULL,1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "users" t JOIN sync_batches b ON b.token='seed/users/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/users/*' AND l."column"='-row';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'users',CAST(json_array(t."email") AS BLOB),'created_at',t."created_at",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "users" t JOIN sync_batches b ON b.token='seed/users/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/users/*' AND l."column"='created_at';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'users',CAST(json_array(t."email") AS BLOB),'disabled',t."disabled",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "users" t JOIN sync_batches b ON b.token='seed/users/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/users/*' AND l."column"='disabled';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'users',CAST(json_array(t."email") AS BLOB),'incarnation',t."incarnation",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "users" t JOIN sync_batches b ON b.token='seed/users/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/users/*' AND l."column"='incarnation';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'users',CAST(json_array(t."email") AS BLOB),'password_hash',t."password_hash",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "users" t JOIN sync_batches b ON b.token='seed/users/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/users/*' AND l."column"='password_hash';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'users',CAST(json_array(t."email") AS BLOB),'role',t."role",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "users" t JOIN sync_batches b ON b.token='seed/users/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/users/*' AND l."column"='role';
INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
			SELECT b.id,'users',CAST(json_array(t."email") AS BLOB),'sessions_valid_after',t."sessions_valid_after",1,(SELECT node_id FROM local_node WHERE id=1),'seed' FROM "users" t JOIN sync_batches b ON b.token='seed/users/'||(t.rowid/64) ORDER BY t.rowid;
INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
			SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,0
			FROM sync_batches b INDEXED BY sqlite_autoindex_sync_batches_1 JOIN sync_log l ON l.batch=b.id
			WHERE b.token GLOB 'seed/users/*' AND l."column"='sessions_valid_after';
INSERT INTO sync_batches(origin,seq,token)
	 SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches)+row_number() OVER(ORDER BY bucket),'legacy-delete/'||bucket
	 FROM (SELECT DISTINCT rowid/64 AS bucket FROM legacy_deletes) CROSS JOIN sync_meta;
	 INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,op)
	 SELECT b.id,l."table",l.pk,'-1',NULL,2,(SELECT node_id FROM local_node WHERE id=1),'seed_delete'
	 FROM legacy_deletes l JOIN sync_batches b ON b.token='legacy-delete/'||(l.rowid/64);
	 INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,deleted)
	 SELECT l."table",l.pk,l."column",l.hlc,l.node,b.origin,b.id,1
	 FROM sync_batches b JOIN sync_log l ON l.batch=b.id WHERE b.token GLOB 'legacy-delete/*' AND l."table"<>'conversation_events';
	 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
	 SELECT l.pk,l.hlc,l.node,b.origin,b.id,1
	 FROM sync_batches b JOIN sync_log l ON l.batch=b.id WHERE b.token GLOB 'legacy-delete/*' AND l."table"='conversation_events';
	 DROP TABLE legacy_deletes;;
UPDATE sync_batches SET token=NULL;
  INSERT INTO peer_positions SELECT site,(SELECT coalesce(max(seq),0) FROM sync_batches) FROM sync_meta;
  INSERT INTO sync_table_versions SELECT "table",max(batch) FROM sync_log WHERE "table" GLOB 'registry_*' GROUP BY "table";;
CREATE TRIGGER IF NOT EXISTS sync_local_batch AFTER INSERT ON sync_batches
	WHEN NEW.token IS NOT NULL BEGIN
		UPDATE sync_meta SET token=NEW.token,batch=NEW.id,
		 hlc=max(hlc+1,CAST(unixepoch('subsec')*1000 AS INTEGER)*65536),
		 stamp=max(hlc+1,CAST(unixepoch('subsec')*1000 AS INTEGER)*65536) WHERE id=1;
		INSERT INTO peer_positions(origin,seq) VALUES (NEW.origin,NEW.seq)
		 ON CONFLICT(origin) DO UPDATE SET seq=excluded.seq;
	END;;
DROP TRIGGER IF EXISTS "sync_capture_acp_session_owners_insert";
CREATE TRIGGER "sync_capture_acp_session_owners_insert" AFTER insert ON "acp_session_owners" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'acp_session_owners',CAST(json_array(NEW."node_id",NEW."key") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('folder_id',NEW."folder_id",NEW."folder_id" IS NOT ('')),('harness',NEW."harness",NEW."harness" IS NOT ('')),('owner_email',NEW."owner_email",NEW."owner_email" IS NOT ('')),('started_by',NEW."started_by",NEW."started_by" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-5 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='acp_session_owners' AND l.pk=CAST(json_array(NEW."node_id",NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_acp_session_owners_update";
CREATE TRIGGER "sync_capture_acp_session_owners_update" AFTER update ON "acp_session_owners" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."key" IS NEW."key" COLLATE BINARY AND (OLD."folder_id" IS NOT NEW."folder_id" OR OLD."harness" IS NOT NEW."harness" OR OLD."owner_email" IS NOT NEW."owner_email" OR OLD."started_by" IS NOT NEW."started_by") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'acp_session_owners',CAST(json_array(NEW."node_id",NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('folder_id',NEW."folder_id",NEW."folder_id" IS NOT OLD."folder_id"),('harness',NEW."harness",NEW."harness" IS NOT OLD."harness"),('owner_email',NEW."owner_email",NEW."owner_email" IS NOT OLD."owner_email"),('started_by',NEW."started_by",NEW."started_by" IS NOT OLD."started_by")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='acp_session_owners' AND l.pk=CAST(json_array(NEW."node_id",NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_acp_session_owners_delete";
CREATE TRIGGER "sync_capture_acp_session_owners_delete" AFTER delete ON "acp_session_owners" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'acp_session_owners',CAST(json_array(OLD."node_id",OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='acp_session_owners' AND l.pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='acp_session_owners' AND pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_acp_session_owners_rekey";
CREATE TRIGGER "sync_capture_acp_session_owners_rekey" AFTER UPDATE ON "acp_session_owners" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."key" IS NEW."key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'acp_session_owners',CAST(json_array(OLD."node_id",OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='acp_session_owners' AND l.pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='acp_session_owners' AND pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'acp_session_owners',CAST(json_array(NEW."node_id",NEW."key") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('folder_id',NEW."folder_id",NEW."folder_id" IS NOT ('')),('harness',NEW."harness",NEW."harness" IS NOT ('')),('owner_email',NEW."owner_email",NEW."owner_email" IS NOT ('')),('started_by',NEW."started_by",NEW."started_by" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-5 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='acp_session_owners' AND l.pk=CAST(json_array(NEW."node_id",NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_credentials_insert";
CREATE TRIGGER "sync_capture_agent_credentials_insert" AFTER insert ON "agent_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_credentials',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='value' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_credentials' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_credentials_update";
CREATE TRIGGER "sync_capture_agent_credentials_update" AFTER update ON "agent_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."key" IS NEW."key" COLLATE BINARY AND (OLD."value" IS NOT NEW."value") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_credentials',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('value',NEW."value",NEW."value" IS NOT OLD."value")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='value' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_credentials' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_credentials_delete";
CREATE TRIGGER "sync_capture_agent_credentials_delete" AFTER delete ON "agent_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_credentials',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_credentials' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='agent_credentials' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_credentials_rekey";
CREATE TRIGGER "sync_capture_agent_credentials_rekey" AFTER UPDATE ON "agent_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."key" IS NEW."key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_credentials',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_credentials' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='agent_credentials' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_credentials',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='value' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_credentials' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_defaults_insert";
CREATE TRIGGER "sync_capture_agent_defaults_insert" AFTER insert ON "agent_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_defaults',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (1))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_defaults' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_defaults_update";
CREATE TRIGGER "sync_capture_agent_defaults_update" AFTER update ON "agent_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."key" IS NEW."key" COLLATE BINARY AND (OLD."value" IS NOT NEW."value") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_defaults',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('value',NEW."value",NEW."value" IS NOT OLD."value")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_defaults' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_defaults_delete";
CREATE TRIGGER "sync_capture_agent_defaults_delete" AFTER delete ON "agent_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_defaults',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_defaults' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='agent_defaults' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_defaults_rekey";
CREATE TRIGGER "sync_capture_agent_defaults_rekey" AFTER UPDATE ON "agent_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."key" IS NEW."key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_defaults',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_defaults' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='agent_defaults' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_defaults',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (1))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_defaults' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_snapshots_insert";
CREATE TRIGGER "sync_capture_agent_snapshots_insert" AFTER insert ON "agent_snapshots" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_snapshots',CAST(json_array(NEW."node_id",NEW."harness",NEW."definition_root",NEW."mode",NEW."agent_version") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('snapshot',NEW."snapshot",NEW."snapshot" IS NOT ('{}')),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_snapshots' AND l.pk=CAST(json_array(NEW."node_id",NEW."harness",NEW."definition_root",NEW."mode",NEW."agent_version") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_snapshots_update";
CREATE TRIGGER "sync_capture_agent_snapshots_update" AFTER update ON "agent_snapshots" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY AND OLD."definition_root" IS NEW."definition_root" COLLATE BINARY AND OLD."mode" IS NEW."mode" COLLATE BINARY AND OLD."agent_version" IS NEW."agent_version" COLLATE BINARY AND (OLD."snapshot" IS NOT NEW."snapshot" OR OLD."updated_at" IS NOT NEW."updated_at") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_snapshots',CAST(json_array(NEW."node_id",NEW."harness",NEW."definition_root",NEW."mode",NEW."agent_version") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('snapshot',NEW."snapshot",NEW."snapshot" IS NOT OLD."snapshot"),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT OLD."updated_at")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_snapshots' AND l.pk=CAST(json_array(NEW."node_id",NEW."harness",NEW."definition_root",NEW."mode",NEW."agent_version") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_snapshots_delete";
CREATE TRIGGER "sync_capture_agent_snapshots_delete" AFTER delete ON "agent_snapshots" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_snapshots',CAST(json_array(OLD."node_id",OLD."harness",OLD."definition_root",OLD."mode",OLD."agent_version") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_snapshots' AND l.pk=CAST(json_array(OLD."node_id",OLD."harness",OLD."definition_root",OLD."mode",OLD."agent_version") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='agent_snapshots' AND pk=CAST(json_array(OLD."node_id",OLD."harness",OLD."definition_root",OLD."mode",OLD."agent_version") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_agent_snapshots_rekey";
CREATE TRIGGER "sync_capture_agent_snapshots_rekey" AFTER UPDATE ON "agent_snapshots" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY AND OLD."definition_root" IS NEW."definition_root" COLLATE BINARY AND OLD."mode" IS NEW."mode" COLLATE BINARY AND OLD."agent_version" IS NEW."agent_version" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_snapshots',CAST(json_array(OLD."node_id",OLD."harness",OLD."definition_root",OLD."mode",OLD."agent_version") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_snapshots' AND l.pk=CAST(json_array(OLD."node_id",OLD."harness",OLD."definition_root",OLD."mode",OLD."agent_version") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='agent_snapshots' AND pk=CAST(json_array(OLD."node_id",OLD."harness",OLD."definition_root",OLD."mode",OLD."agent_version") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'agent_snapshots',CAST(json_array(NEW."node_id",NEW."harness",NEW."definition_root",NEW."mode",NEW."agent_version") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('snapshot',NEW."snapshot",NEW."snapshot" IS NOT ('{}')),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='agent_snapshots' AND l.pk=CAST(json_array(NEW."node_id",NEW."harness",NEW."definition_root",NEW."mode",NEW."agent_version") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_app_instances_insert";
CREATE TRIGGER "sync_capture_app_instances_insert" AFTER insert ON "app_instances" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'app_instances',CAST(json_array(NEW."node_id",NEW."directory",NEW."name") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account_id',NEW."account_id",NEW."account_id" IS NOT (NULL)),('ended_at',NEW."ended_at",NEW."ended_at" IS NOT (0)),('error_code',NEW."error_code",NEW."error_code" IS NOT ('')),('exit_code',NEW."exit_code",NEW."exit_code" IS NOT (NULL)),('port',NEW."port",NEW."port" IS NOT (NULL)),('project_key',NEW."project_key",NEW."project_key" IS NOT (NULL)),('run_id',NEW."run_id",NEW."run_id" IS NOT (NULL)),('started_at',NEW."started_at",NEW."started_at" IS NOT (NULL)),('state',NEW."state",NEW."state" IS NOT (NULL)),('trace_id',NEW."trace_id",NEW."trace_id" IS NOT ('')),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT (NULL)),('url_path',NEW."url_path",NEW."url_path" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-13 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='app_instances' AND l.pk=CAST(json_array(NEW."node_id",NEW."directory",NEW."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_app_instances_update";
CREATE TRIGGER "sync_capture_app_instances_update" AFTER update ON "app_instances" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."directory" IS NEW."directory" COLLATE BINARY AND OLD."name" IS NEW."name" COLLATE BINARY AND (OLD."account_id" IS NOT NEW."account_id" OR OLD."ended_at" IS NOT NEW."ended_at" OR OLD."error_code" IS NOT NEW."error_code" OR OLD."exit_code" IS NOT NEW."exit_code" OR OLD."port" IS NOT NEW."port" OR OLD."project_key" IS NOT NEW."project_key" OR OLD."run_id" IS NOT NEW."run_id" OR OLD."started_at" IS NOT NEW."started_at" OR OLD."state" IS NOT NEW."state" OR OLD."trace_id" IS NOT NEW."trace_id" OR OLD."updated_at" IS NOT NEW."updated_at" OR OLD."url_path" IS NOT NEW."url_path") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'app_instances',CAST(json_array(NEW."node_id",NEW."directory",NEW."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account_id',NEW."account_id",NEW."account_id" IS NOT OLD."account_id"),('ended_at',NEW."ended_at",NEW."ended_at" IS NOT OLD."ended_at"),('error_code',NEW."error_code",NEW."error_code" IS NOT OLD."error_code"),('exit_code',NEW."exit_code",NEW."exit_code" IS NOT OLD."exit_code"),('port',NEW."port",NEW."port" IS NOT OLD."port"),('project_key',NEW."project_key",NEW."project_key" IS NOT OLD."project_key"),('run_id',NEW."run_id",NEW."run_id" IS NOT OLD."run_id"),('started_at',NEW."started_at",NEW."started_at" IS NOT OLD."started_at"),('state',NEW."state",NEW."state" IS NOT OLD."state"),('trace_id',NEW."trace_id",NEW."trace_id" IS NOT OLD."trace_id"),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT OLD."updated_at"),('url_path',NEW."url_path",NEW."url_path" IS NOT OLD."url_path")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-12 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='app_instances' AND l.pk=CAST(json_array(NEW."node_id",NEW."directory",NEW."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_app_instances_delete";
CREATE TRIGGER "sync_capture_app_instances_delete" AFTER delete ON "app_instances" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'app_instances',CAST(json_array(OLD."node_id",OLD."directory",OLD."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='app_instances' AND l.pk=CAST(json_array(OLD."node_id",OLD."directory",OLD."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='app_instances' AND pk=CAST(json_array(OLD."node_id",OLD."directory",OLD."name") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_app_instances_rekey";
CREATE TRIGGER "sync_capture_app_instances_rekey" AFTER UPDATE ON "app_instances" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."directory" IS NEW."directory" COLLATE BINARY AND OLD."name" IS NEW."name" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'app_instances',CAST(json_array(OLD."node_id",OLD."directory",OLD."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='app_instances' AND l.pk=CAST(json_array(OLD."node_id",OLD."directory",OLD."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='app_instances' AND pk=CAST(json_array(OLD."node_id",OLD."directory",OLD."name") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'app_instances',CAST(json_array(NEW."node_id",NEW."directory",NEW."name") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account_id',NEW."account_id",NEW."account_id" IS NOT (NULL)),('ended_at',NEW."ended_at",NEW."ended_at" IS NOT (0)),('error_code',NEW."error_code",NEW."error_code" IS NOT ('')),('exit_code',NEW."exit_code",NEW."exit_code" IS NOT (NULL)),('port',NEW."port",NEW."port" IS NOT (NULL)),('project_key',NEW."project_key",NEW."project_key" IS NOT (NULL)),('run_id',NEW."run_id",NEW."run_id" IS NOT (NULL)),('started_at',NEW."started_at",NEW."started_at" IS NOT (NULL)),('state',NEW."state",NEW."state" IS NOT (NULL)),('trace_id',NEW."trace_id",NEW."trace_id" IS NOT ('')),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT (NULL)),('url_path',NEW."url_path",NEW."url_path" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-13 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='app_instances' AND l.pk=CAST(json_array(NEW."node_id",NEW."directory",NEW."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_blobs_insert";
CREATE TRIGGER "sync_capture_archive_blobs_insert" AFTER insert ON "archive_blobs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_blobs',CAST(json_array(NEW."session_id",NEW."sha") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_blobs' AND l.pk=CAST(json_array(NEW."session_id",NEW."sha") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_blobs_update";
DROP TRIGGER IF EXISTS "sync_capture_archive_blobs_delete";
CREATE TRIGGER "sync_capture_archive_blobs_delete" AFTER delete ON "archive_blobs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_blobs',CAST(json_array(OLD."session_id",OLD."sha") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_blobs' AND l.pk=CAST(json_array(OLD."session_id",OLD."sha") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='archive_blobs' AND pk=CAST(json_array(OLD."session_id",OLD."sha") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_blobs_rekey";
CREATE TRIGGER "sync_capture_archive_blobs_rekey" AFTER UPDATE ON "archive_blobs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."session_id" IS NEW."session_id" COLLATE BINARY AND OLD."sha" IS NEW."sha" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_blobs',CAST(json_array(OLD."session_id",OLD."sha") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_blobs' AND l.pk=CAST(json_array(OLD."session_id",OLD."sha") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='archive_blobs' AND pk=CAST(json_array(OLD."session_id",OLD."sha") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_blobs',CAST(json_array(NEW."session_id",NEW."sha") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_blobs' AND l.pk=CAST(json_array(NEW."session_id",NEW."sha") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_edits_insert";
CREATE TRIGGER "sync_capture_archive_edits_insert" AFTER insert ON "archive_edits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_edits',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('body',NEW."body",NEW."body" IS NOT ('')),('edit',NEW."edit",NEW."edit" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_edits' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_edits_update";
CREATE TRIGGER "sync_capture_archive_edits_update" AFTER update ON "archive_edits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."body" IS NOT NEW."body" OR OLD."edit" IS NOT NEW."edit") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_edits',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",NEW."body" IS NOT OLD."body"),('edit',NEW."edit",NEW."edit" IS NOT OLD."edit")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_edits' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_edits_delete";
CREATE TRIGGER "sync_capture_archive_edits_delete" AFTER delete ON "archive_edits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_edits',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_edits' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='archive_edits' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_edits_rekey";
CREATE TRIGGER "sync_capture_archive_edits_rekey" AFTER UPDATE ON "archive_edits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_edits',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_edits' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='archive_edits' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_edits',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('body',NEW."body",NEW."body" IS NOT ('')),('edit',NEW."edit",NEW."edit" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_edits' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_event_clocks_insert";
CREATE TRIGGER "sync_capture_archive_event_clocks_insert" AFTER insert ON "archive_event_clocks" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_event_clocks',CAST(json_array(hex(NEW."pk")) AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('clock',NEW."clock",NEW."clock" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_event_clocks' AND l.pk=CAST(json_array(hex(NEW."pk")) AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_event_clocks_update";
CREATE TRIGGER "sync_capture_archive_event_clocks_update" AFTER update ON "archive_event_clocks" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."pk" IS NEW."pk" COLLATE BINARY AND (OLD."clock" IS NOT NEW."clock") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_event_clocks',CAST(json_array(hex(NEW."pk")) AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('clock',NEW."clock",NEW."clock" IS NOT OLD."clock")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_event_clocks' AND l.pk=CAST(json_array(hex(NEW."pk")) AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_event_clocks_delete";
CREATE TRIGGER "sync_capture_archive_event_clocks_delete" AFTER delete ON "archive_event_clocks" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_event_clocks',CAST(json_array(hex(OLD."pk")) AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_event_clocks' AND l.pk=CAST(json_array(hex(OLD."pk")) AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='archive_event_clocks' AND pk=CAST(json_array(hex(OLD."pk")) AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_archive_event_clocks_rekey";
CREATE TRIGGER "sync_capture_archive_event_clocks_rekey" AFTER UPDATE ON "archive_event_clocks" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."pk" IS NEW."pk" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_event_clocks',CAST(json_array(hex(OLD."pk")) AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_event_clocks' AND l.pk=CAST(json_array(hex(OLD."pk")) AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='archive_event_clocks' AND pk=CAST(json_array(hex(OLD."pk")) AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'archive_event_clocks',CAST(json_array(hex(NEW."pk")) AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('clock',NEW."clock",NEW."clock" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='archive_event_clocks' AND l.pk=CAST(json_array(hex(NEW."pk")) AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_blob_locations_insert";
CREATE TRIGGER "sync_capture_blob_locations_insert" AFTER insert ON "blob_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'blob_locations',CAST(json_array(NEW."sha",NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('session_id',NEW."session_id",NEW."session_id" IS NOT ('')),('size',NEW."size",NEW."size" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='blob_locations' AND l.pk=CAST(json_array(NEW."sha",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_blob_locations_update";
CREATE TRIGGER "sync_capture_blob_locations_update" AFTER update ON "blob_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."sha" IS NEW."sha" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND (OLD."session_id" IS NOT NEW."session_id" OR OLD."size" IS NOT NEW."size") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'blob_locations',CAST(json_array(NEW."sha",NEW."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('session_id',NEW."session_id",NEW."session_id" IS NOT OLD."session_id"),('size',NEW."size",NEW."size" IS NOT OLD."size")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='blob_locations' AND l.pk=CAST(json_array(NEW."sha",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_blob_locations_delete";
CREATE TRIGGER "sync_capture_blob_locations_delete" AFTER delete ON "blob_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'blob_locations',CAST(json_array(OLD."sha",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='blob_locations' AND l.pk=CAST(json_array(OLD."sha",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='blob_locations' AND pk=CAST(json_array(OLD."sha",OLD."node_id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_blob_locations_rekey";
CREATE TRIGGER "sync_capture_blob_locations_rekey" AFTER UPDATE ON "blob_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."sha" IS NEW."sha" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'blob_locations',CAST(json_array(OLD."sha",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='blob_locations' AND l.pk=CAST(json_array(OLD."sha",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='blob_locations' AND pk=CAST(json_array(OLD."sha",OLD."node_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'blob_locations',CAST(json_array(NEW."sha",NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('session_id',NEW."session_id",NEW."session_id" IS NOT ('')),('size',NEW."size",NEW."size" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='blob_locations' AND l.pk=CAST(json_array(NEW."sha",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_cache_locations_insert";
CREATE TRIGGER "sync_capture_cache_locations_insert" AFTER insert ON "cache_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'cache_locations',CAST(json_array(NEW."cache_key",NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('content_hash',NEW."content_hash",NEW."content_hash" IS NOT ('')),('size',NEW."size",NEW."size" IS NOT (0)),('verified_at',NEW."verified_at",NEW."verified_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='cache_locations' AND l.pk=CAST(json_array(NEW."cache_key",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_cache_locations_update";
CREATE TRIGGER "sync_capture_cache_locations_update" AFTER update ON "cache_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."cache_key" IS NEW."cache_key" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND (OLD."content_hash" IS NOT NEW."content_hash" OR OLD."size" IS NOT NEW."size" OR OLD."verified_at" IS NOT NEW."verified_at") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'cache_locations',CAST(json_array(NEW."cache_key",NEW."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('content_hash',NEW."content_hash",NEW."content_hash" IS NOT OLD."content_hash"),('size',NEW."size",NEW."size" IS NOT OLD."size"),('verified_at',NEW."verified_at",NEW."verified_at" IS NOT OLD."verified_at")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='cache_locations' AND l.pk=CAST(json_array(NEW."cache_key",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_cache_locations_delete";
CREATE TRIGGER "sync_capture_cache_locations_delete" AFTER delete ON "cache_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'cache_locations',CAST(json_array(OLD."cache_key",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='cache_locations' AND l.pk=CAST(json_array(OLD."cache_key",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='cache_locations' AND pk=CAST(json_array(OLD."cache_key",OLD."node_id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_cache_locations_rekey";
CREATE TRIGGER "sync_capture_cache_locations_rekey" AFTER UPDATE ON "cache_locations" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."cache_key" IS NEW."cache_key" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'cache_locations',CAST(json_array(OLD."cache_key",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='cache_locations' AND l.pk=CAST(json_array(OLD."cache_key",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='cache_locations' AND pk=CAST(json_array(OLD."cache_key",OLD."node_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'cache_locations',CAST(json_array(NEW."cache_key",NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('content_hash',NEW."content_hash",NEW."content_hash" IS NOT ('')),('size',NEW."size",NEW."size" IS NOT (0)),('verified_at',NEW."verified_at",NEW."verified_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='cache_locations' AND l.pk=CAST(json_array(NEW."cache_key",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_conversation_events_insert";
CREATE TRIGGER "sync_capture_conversation_events_insert" AFTER insert ON "conversation_events" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		 SELECT batch,'conversation_events',CAST(json_array(NEW."session_id",NEW."seq") AS BLOB),'body',NEW.body,stamp,(SELECT node_id FROM local_node WHERE id=1),coalesce((SELECT node_id FROM sessions WHERE id=NEW.session_id),''),coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(NEW.session_id) AS BLOB) AND "column"='node_id'),0),'insert' FROM sync_meta WHERE id=1;
		 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
		 SELECT l.pk,l.hlc,l.node,m.site,l.batch,l.op IN ('delete','prune')
		 FROM sync_log l CROSS JOIN sync_meta m WHERE l.id=last_insert_rowid() AND m.id=1
		 ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
		 version=excluded.version,visibility=0,deleted=excluded.deleted;
			END;
DROP TRIGGER IF EXISTS "sync_capture_conversation_events_update";
CREATE TRIGGER "sync_capture_conversation_events_update" AFTER update ON "conversation_events" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."session_id" IS NEW."session_id" COLLATE BINARY AND OLD."seq" IS NEW."seq" COLLATE BINARY AND (OLD."body" IS NOT NEW."body") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		 SELECT batch,'conversation_events',CAST(json_array(NEW."session_id",NEW."seq") AS BLOB),'body',NEW.body,stamp,(SELECT node_id FROM local_node WHERE id=1),coalesce((SELECT node_id FROM sessions WHERE id=NEW.session_id),''),coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(NEW.session_id) AS BLOB) AND "column"='node_id'),0),'update' FROM sync_meta WHERE id=1;
		 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
		 SELECT l.pk,l.hlc,l.node,m.site,l.batch,l.op IN ('delete','prune')
		 FROM sync_log l CROSS JOIN sync_meta m WHERE l.id=last_insert_rowid() AND m.id=1
		 ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
		 version=excluded.version,visibility=0,deleted=excluded.deleted;
			END;
DROP TRIGGER IF EXISTS "sync_capture_conversation_events_delete";
CREATE TRIGGER "sync_capture_conversation_events_delete" AFTER delete ON "conversation_events" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		 SELECT batch,'conversation_events',CAST(json_array(OLD."session_id",OLD."seq") AS BLOB),'-1',NULL,stamp,(SELECT node_id FROM local_node WHERE id=1),coalesce((SELECT node_id FROM sessions WHERE id=OLD.session_id),''),coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(OLD.session_id) AS BLOB) AND "column"='node_id'),0),CASE prune WHEN 1 THEN 'prune' ELSE 'delete' END FROM sync_meta WHERE id=1;
		 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
		 SELECT l.pk,l.hlc,l.node,m.site,l.batch,l.op IN ('delete','prune')
		 FROM sync_log l CROSS JOIN sync_meta m WHERE l.id=last_insert_rowid() AND m.id=1
		 ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
		 version=excluded.version,visibility=0,deleted=excluded.deleted;
			END;
DROP TRIGGER IF EXISTS "sync_capture_conversation_events_rekey";
CREATE TRIGGER "sync_capture_conversation_events_rekey" AFTER UPDATE OF session_id, seq ON "conversation_events" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."session_id" IS NEW."session_id" COLLATE BINARY AND OLD."seq" IS NEW."seq" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		 SELECT batch,'conversation_events',CAST(json_array(OLD."session_id",OLD."seq") AS BLOB),'-1',NULL,stamp,(SELECT node_id FROM local_node WHERE id=1),coalesce((SELECT node_id FROM sessions WHERE id=OLD.session_id),''),coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(OLD.session_id) AS BLOB) AND "column"='node_id'),0),CASE prune WHEN 1 THEN 'prune' ELSE 'delete' END FROM sync_meta WHERE id=1;
		 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
		 SELECT l.pk,l.hlc,l.node,m.site,l.batch,l.op IN ('delete','prune')
		 FROM sync_log l CROSS JOIN sync_meta m WHERE l.id=last_insert_rowid() AND m.id=1
		 ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
		 version=excluded.version,visibility=0,deleted=excluded.deleted;INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		 SELECT batch,'conversation_events',CAST(json_array(NEW."session_id",NEW."seq") AS BLOB),'body',NEW.body,stamp,(SELECT node_id FROM local_node WHERE id=1),coalesce((SELECT node_id FROM sessions WHERE id=NEW.session_id),''),coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(NEW.session_id) AS BLOB) AND "column"='node_id'),0),'insert' FROM sync_meta WHERE id=1;
		 INSERT INTO event_clock(pk,hlc,node,origin,version,deleted)
		 SELECT l.pk,l.hlc,l.node,m.site,l.batch,l.op IN ('delete','prune')
		 FROM sync_log l CROSS JOIN sync_meta m WHERE l.id=last_insert_rowid() AND m.id=1
		 ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
		 version=excluded.version,visibility=0,deleted=excluded.deleted;
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_agents_insert";
CREATE TRIGGER "sync_capture_crew_agents_insert" AFTER insert ON "crew_agents" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_agents',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('spec',NEW."spec",NEW."spec" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_agents' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_agents_update";
CREATE TRIGGER "sync_capture_crew_agents_update" AFTER update ON "crew_agents" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."created_at" IS NOT NEW."created_at" OR OLD."spec" IS NOT NEW."spec") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_agents',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at"),('spec',NEW."spec",NEW."spec" IS NOT OLD."spec")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_agents' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_agents_delete";
CREATE TRIGGER "sync_capture_crew_agents_delete" AFTER delete ON "crew_agents" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_agents',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_agents' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_agents' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_agents_rekey";
CREATE TRIGGER "sync_capture_crew_agents_rekey" AFTER UPDATE ON "crew_agents" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_agents',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_agents' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_agents' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_agents',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('spec',NEW."spec",NEW."spec" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_agents' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_items_insert";
CREATE TRIGGER "sync_capture_crew_items_insert" AFTER insert ON "crew_items" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_items',CAST(json_array(NEW."thread_id",NEW."seq") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('at',NEW."at",NEW."at" IS NOT (0)),('author_id',NEW."author_id",NEW."author_id" IS NOT ('')),('author_kind',NEW."author_kind",NEW."author_kind" IS NOT ('')),('body',NEW."body",NEW."body" IS NOT ('null')),('id',NEW."id",NEW."id" IS NOT ('')),('kind',NEW."kind",NEW."kind" IS NOT ('')),('op_id',NEW."op_id",NEW."op_id" IS NOT ('')),('reply_to',NEW."reply_to",NEW."reply_to" IS NOT (0)),('targets',NEW."targets",NEW."targets" IS NOT ('[]'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-11 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_items' AND l.pk=CAST(json_array(NEW."thread_id",NEW."seq") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_items_update";
CREATE TRIGGER "sync_capture_crew_items_update" AFTER update ON "crew_items" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."thread_id" IS NEW."thread_id" COLLATE BINARY AND OLD."seq" IS NEW."seq" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."at" IS NOT NEW."at" OR OLD."author_id" IS NOT NEW."author_id" OR OLD."author_kind" IS NOT NEW."author_kind" OR OLD."body" IS NOT NEW."body" OR OLD."id" IS NOT NEW."id" OR OLD."kind" IS NOT NEW."kind" OR OLD."op_id" IS NOT NEW."op_id" OR OLD."reply_to" IS NOT NEW."reply_to" OR OLD."targets" IS NOT NEW."targets") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_items',CAST(json_array(NEW."thread_id",NEW."seq") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('at',NEW."at",NEW."at" IS NOT OLD."at"),('author_id',NEW."author_id",NEW."author_id" IS NOT OLD."author_id"),('author_kind',NEW."author_kind",NEW."author_kind" IS NOT OLD."author_kind"),('body',NEW."body",NEW."body" IS NOT OLD."body"),('id',NEW."id",NEW."id" IS NOT OLD."id"),('kind',NEW."kind",NEW."kind" IS NOT OLD."kind"),('op_id',NEW."op_id",NEW."op_id" IS NOT OLD."op_id"),('reply_to',NEW."reply_to",NEW."reply_to" IS NOT OLD."reply_to"),('targets',NEW."targets",NEW."targets" IS NOT OLD."targets")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-10 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_items' AND l.pk=CAST(json_array(NEW."thread_id",NEW."seq") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_items_delete";
CREATE TRIGGER "sync_capture_crew_items_delete" AFTER delete ON "crew_items" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_items',CAST(json_array(OLD."thread_id",OLD."seq") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_items' AND l.pk=CAST(json_array(OLD."thread_id",OLD."seq") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_items' AND pk=CAST(json_array(OLD."thread_id",OLD."seq") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_items_rekey";
CREATE TRIGGER "sync_capture_crew_items_rekey" AFTER UPDATE ON "crew_items" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."thread_id" IS NEW."thread_id" COLLATE BINARY AND OLD."seq" IS NEW."seq" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_items',CAST(json_array(OLD."thread_id",OLD."seq") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_items' AND l.pk=CAST(json_array(OLD."thread_id",OLD."seq") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_items' AND pk=CAST(json_array(OLD."thread_id",OLD."seq") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_items',CAST(json_array(NEW."thread_id",NEW."seq") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('at',NEW."at",NEW."at" IS NOT (0)),('author_id',NEW."author_id",NEW."author_id" IS NOT ('')),('author_kind',NEW."author_kind",NEW."author_kind" IS NOT ('')),('body',NEW."body",NEW."body" IS NOT ('null')),('id',NEW."id",NEW."id" IS NOT ('')),('kind',NEW."kind",NEW."kind" IS NOT ('')),('op_id',NEW."op_id",NEW."op_id" IS NOT ('')),('reply_to',NEW."reply_to",NEW."reply_to" IS NOT (0)),('targets',NEW."targets",NEW."targets" IS NOT ('[]'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-11 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_items' AND l.pk=CAST(json_array(NEW."thread_id",NEW."seq") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_members_insert";
CREATE TRIGGER "sync_capture_crew_members_insert" AFTER insert ON "crew_members" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_members',CAST(json_array(NEW."thread_id",NEW."agent_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('spec',NEW."spec",NEW."spec" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='spec' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_members' AND l.pk=CAST(json_array(NEW."thread_id",NEW."agent_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_members_update";
CREATE TRIGGER "sync_capture_crew_members_update" AFTER update ON "crew_members" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."thread_id" IS NEW."thread_id" COLLATE BINARY AND OLD."agent_id" IS NEW."agent_id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."spec" IS NOT NEW."spec") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_members',CAST(json_array(NEW."thread_id",NEW."agent_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('spec',NEW."spec",NEW."spec" IS NOT OLD."spec")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='spec' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_members' AND l.pk=CAST(json_array(NEW."thread_id",NEW."agent_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_members_delete";
CREATE TRIGGER "sync_capture_crew_members_delete" AFTER delete ON "crew_members" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_members',CAST(json_array(OLD."thread_id",OLD."agent_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_members' AND l.pk=CAST(json_array(OLD."thread_id",OLD."agent_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_members' AND pk=CAST(json_array(OLD."thread_id",OLD."agent_id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_members_rekey";
CREATE TRIGGER "sync_capture_crew_members_rekey" AFTER UPDATE ON "crew_members" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."thread_id" IS NEW."thread_id" COLLATE BINARY AND OLD."agent_id" IS NEW."agent_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_members',CAST(json_array(OLD."thread_id",OLD."agent_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_members' AND l.pk=CAST(json_array(OLD."thread_id",OLD."agent_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_members' AND pk=CAST(json_array(OLD."thread_id",OLD."agent_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_members',CAST(json_array(NEW."thread_id",NEW."agent_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('spec',NEW."spec",NEW."spec" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='spec' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_members' AND l.pk=CAST(json_array(NEW."thread_id",NEW."agent_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_memories_insert";
CREATE TRIGGER "sync_capture_crew_memories_insert" AFTER insert ON "crew_memories" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_memories',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('author',NEW."author",NEW."author" IS NOT ('')),('kind',NEW."kind",NEW."kind" IS NOT ('')),('recorded_at',NEW."recorded_at",NEW."recorded_at" IS NOT (0)),('scope',NEW."scope",NEW."scope" IS NOT ('')),('scope_id',NEW."scope_id",NEW."scope_id" IS NOT ('')),('source_quote',NEW."source_quote",NEW."source_quote" IS NOT ('')),('source_seq',NEW."source_seq",NEW."source_seq" IS NOT (0)),('source_thread',NEW."source_thread",NEW."source_thread" IS NOT ('')),('state',NEW."state",NEW."state" IS NOT ('{}')),('stated',NEW."stated",NEW."stated" IS NOT (0)),('supersedes',NEW."supersedes",NEW."supersedes" IS NOT ('')),('text',NEW."text",NEW."text" IS NOT ('')),('valid_from',NEW."valid_from",NEW."valid_from" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-15 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_memories' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_memories_update";
CREATE TRIGGER "sync_capture_crew_memories_update" AFTER update ON "crew_memories" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."author" IS NOT NEW."author" OR OLD."kind" IS NOT NEW."kind" OR OLD."recorded_at" IS NOT NEW."recorded_at" OR OLD."scope" IS NOT NEW."scope" OR OLD."scope_id" IS NOT NEW."scope_id" OR OLD."source_quote" IS NOT NEW."source_quote" OR OLD."source_seq" IS NOT NEW."source_seq" OR OLD."source_thread" IS NOT NEW."source_thread" OR OLD."state" IS NOT NEW."state" OR OLD."stated" IS NOT NEW."stated" OR OLD."supersedes" IS NOT NEW."supersedes" OR OLD."text" IS NOT NEW."text" OR OLD."valid_from" IS NOT NEW."valid_from") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_memories',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('author',NEW."author",NEW."author" IS NOT OLD."author"),('kind',NEW."kind",NEW."kind" IS NOT OLD."kind"),('recorded_at',NEW."recorded_at",NEW."recorded_at" IS NOT OLD."recorded_at"),('scope',NEW."scope",NEW."scope" IS NOT OLD."scope"),('scope_id',NEW."scope_id",NEW."scope_id" IS NOT OLD."scope_id"),('source_quote',NEW."source_quote",NEW."source_quote" IS NOT OLD."source_quote"),('source_seq',NEW."source_seq",NEW."source_seq" IS NOT OLD."source_seq"),('source_thread',NEW."source_thread",NEW."source_thread" IS NOT OLD."source_thread"),('state',NEW."state",NEW."state" IS NOT OLD."state"),('stated',NEW."stated",NEW."stated" IS NOT OLD."stated"),('supersedes',NEW."supersedes",NEW."supersedes" IS NOT OLD."supersedes"),('text',NEW."text",NEW."text" IS NOT OLD."text"),('valid_from',NEW."valid_from",NEW."valid_from" IS NOT OLD."valid_from")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-14 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_memories' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_memories_delete";
CREATE TRIGGER "sync_capture_crew_memories_delete" AFTER delete ON "crew_memories" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_memories',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_memories' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_memories' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_memories_rekey";
CREATE TRIGGER "sync_capture_crew_memories_rekey" AFTER UPDATE ON "crew_memories" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_memories',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_memories' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_memories' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_memories',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('author',NEW."author",NEW."author" IS NOT ('')),('kind',NEW."kind",NEW."kind" IS NOT ('')),('recorded_at',NEW."recorded_at",NEW."recorded_at" IS NOT (0)),('scope',NEW."scope",NEW."scope" IS NOT ('')),('scope_id',NEW."scope_id",NEW."scope_id" IS NOT ('')),('source_quote',NEW."source_quote",NEW."source_quote" IS NOT ('')),('source_seq',NEW."source_seq",NEW."source_seq" IS NOT (0)),('source_thread',NEW."source_thread",NEW."source_thread" IS NOT ('')),('state',NEW."state",NEW."state" IS NOT ('{}')),('stated',NEW."stated",NEW."stated" IS NOT (0)),('supersedes',NEW."supersedes",NEW."supersedes" IS NOT ('')),('text',NEW."text",NEW."text" IS NOT ('')),('valid_from',NEW."valid_from",NEW."valid_from" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-15 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_memories' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_threads_insert";
CREATE TRIGGER "sync_capture_crew_threads_insert" AFTER insert ON "crew_threads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_threads',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('node_id',NEW."node_id",NEW."node_id" IS NOT ('')),('spec',NEW."spec",NEW."spec" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='spec' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-5 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_threads' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_threads_update";
CREATE TRIGGER "sync_capture_crew_threads_update" AFTER update ON "crew_threads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."created_at" IS NOT NEW."created_at" OR OLD."node_id" IS NOT NEW."node_id" OR OLD."spec" IS NOT NEW."spec") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_threads',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,coalesce((SELECT hlc FROM field_clock WHERE "table"='crew_threads' AND pk=CAST(json_array(NEW."id") AS BLOB) AND "column"='node_id'),0),'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at"),('node_id',NEW."node_id",NEW."node_id" IS NOT OLD."node_id"),('spec',NEW."spec",NEW."spec" IS NOT OLD."spec")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='spec' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_threads' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_threads_delete";
CREATE TRIGGER "sync_capture_crew_threads_delete" AFTER delete ON "crew_threads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_threads',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_threads' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_threads' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_threads_rekey";
CREATE TRIGGER "sync_capture_crew_threads_rekey" AFTER UPDATE ON "crew_threads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_threads',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_threads' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_threads' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_threads',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('node_id',NEW."node_id",NEW."node_id" IS NOT ('')),('spec',NEW."spec",NEW."spec" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='spec' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-5 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_threads' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_turns_insert";
CREATE TRIGGER "sync_capture_crew_turns_insert" AFTER insert ON "crew_turns" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_turns',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('agent_id',NEW."agent_id",NEW."agent_id" IS NOT ('')),('chain_depth',NEW."chain_depth",NEW."chain_depth" IS NOT (0)),('chain_root',NEW."chain_root",NEW."chain_root" IS NOT ('')),('execution',NEW."execution",NEW."execution" IS NOT ('{}')),('thread_id',NEW."thread_id",NEW."thread_id" IS NOT ('')),('trigger_seq',NEW."trigger_seq",NEW."trigger_seq" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='execution' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_turns' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_turns_update";
CREATE TRIGGER "sync_capture_crew_turns_update" AFTER update ON "crew_turns" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."agent_id" IS NOT NEW."agent_id" OR OLD."chain_depth" IS NOT NEW."chain_depth" OR OLD."chain_root" IS NOT NEW."chain_root" OR OLD."execution" IS NOT NEW."execution" OR OLD."thread_id" IS NOT NEW."thread_id" OR OLD."trigger_seq" IS NOT NEW."trigger_seq") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_turns',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('agent_id',NEW."agent_id",NEW."agent_id" IS NOT OLD."agent_id"),('chain_depth',NEW."chain_depth",NEW."chain_depth" IS NOT OLD."chain_depth"),('chain_root',NEW."chain_root",NEW."chain_root" IS NOT OLD."chain_root"),('execution',NEW."execution",NEW."execution" IS NOT OLD."execution"),('thread_id',NEW."thread_id",NEW."thread_id" IS NOT OLD."thread_id"),('trigger_seq',NEW."trigger_seq",NEW."trigger_seq" IS NOT OLD."trigger_seq")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='execution' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-7 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_turns' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_turns_delete";
CREATE TRIGGER "sync_capture_crew_turns_delete" AFTER delete ON "crew_turns" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_turns',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_turns' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_turns' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_turns_rekey";
CREATE TRIGGER "sync_capture_crew_turns_rekey" AFTER UPDATE ON "crew_turns" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_turns',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_turns' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_turns' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_turns',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('agent_id',NEW."agent_id",NEW."agent_id" IS NOT ('')),('chain_depth',NEW."chain_depth",NEW."chain_depth" IS NOT (0)),('chain_root',NEW."chain_root",NEW."chain_root" IS NOT ('')),('execution',NEW."execution",NEW."execution" IS NOT ('{}')),('thread_id',NEW."thread_id",NEW."thread_id" IS NOT ('')),('trigger_seq',NEW."trigger_seq",NEW."trigger_seq" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='execution' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.rev'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_turns' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wake_runs_insert";
CREATE TRIGGER "sync_capture_crew_wake_runs_insert" AFTER insert ON "crew_wake_runs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wake_runs',CAST(json_array(NEW."wake_id",NEW."slot") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wake_runs' AND l.pk=CAST(json_array(NEW."wake_id",NEW."slot") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wake_runs_update";
CREATE TRIGGER "sync_capture_crew_wake_runs_update" AFTER update ON "crew_wake_runs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."wake_id" IS NEW."wake_id" COLLATE BINARY AND OLD."slot" IS NEW."slot" COLLATE BINARY AND (OLD."account" IS NOT NEW."account") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wake_runs',CAST(json_array(NEW."wake_id",NEW."slot") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wake_runs' AND l.pk=CAST(json_array(NEW."wake_id",NEW."slot") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wake_runs_delete";
CREATE TRIGGER "sync_capture_crew_wake_runs_delete" AFTER delete ON "crew_wake_runs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wake_runs',CAST(json_array(OLD."wake_id",OLD."slot") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wake_runs' AND l.pk=CAST(json_array(OLD."wake_id",OLD."slot") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_wake_runs' AND pk=CAST(json_array(OLD."wake_id",OLD."slot") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wake_runs_rekey";
CREATE TRIGGER "sync_capture_crew_wake_runs_rekey" AFTER UPDATE ON "crew_wake_runs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."wake_id" IS NEW."wake_id" COLLATE BINARY AND OLD."slot" IS NEW."slot" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wake_runs',CAST(json_array(OLD."wake_id",OLD."slot") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wake_runs' AND l.pk=CAST(json_array(OLD."wake_id",OLD."slot") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_wake_runs' AND pk=CAST(json_array(OLD."wake_id",OLD."slot") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wake_runs',CAST(json_array(NEW."wake_id",NEW."slot") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wake_runs' AND l.pk=CAST(json_array(NEW."wake_id",NEW."slot") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wakes_insert";
CREATE TRIGGER "sync_capture_crew_wakes_insert" AFTER insert ON "crew_wakes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wakes',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('agent_id',NEW."agent_id",NEW."agent_id" IS NOT ('')),('runtime',NEW."runtime",NEW."runtime" IS NOT ('{}')),('spec',NEW."spec",NEW."spec" IS NOT ('{}')),('thread_id',NEW."thread_id",NEW."thread_id" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-6 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wakes' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wakes_update";
CREATE TRIGGER "sync_capture_crew_wakes_update" AFTER update ON "crew_wakes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."agent_id" IS NOT NEW."agent_id" OR OLD."runtime" IS NOT NEW."runtime" OR OLD."spec" IS NOT NEW."spec" OR OLD."thread_id" IS NOT NEW."thread_id") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wakes',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('agent_id',NEW."agent_id",NEW."agent_id" IS NOT OLD."agent_id"),('runtime',NEW."runtime",NEW."runtime" IS NOT OLD."runtime"),('spec',NEW."spec",NEW."spec" IS NOT OLD."spec"),('thread_id',NEW."thread_id",NEW."thread_id" IS NOT OLD."thread_id")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-5 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wakes' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wakes_delete";
CREATE TRIGGER "sync_capture_crew_wakes_delete" AFTER delete ON "crew_wakes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wakes',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wakes' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_wakes' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_crew_wakes_rekey";
CREATE TRIGGER "sync_capture_crew_wakes_rekey" AFTER UPDATE ON "crew_wakes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wakes',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wakes' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='crew_wakes' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'crew_wakes',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('agent_id',NEW."agent_id",NEW."agent_id" IS NOT ('')),('runtime',NEW."runtime",NEW."runtime" IS NOT ('{}')),('spec',NEW."spec",NEW."spec" IS NOT ('{}')),('thread_id',NEW."thread_id",NEW."thread_id" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-6 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='crew_wakes' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identities_insert";
CREATE TRIGGER "sync_capture_git_identities_insert" AFTER insert ON "git_identities" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identities',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('created_node',NEW."created_node",NEW."created_node" IS NOT ('')),('email',NEW."email",NEW."email" IS NOT ('')),('label',NEW."label",NEW."label" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT ('')),('secret',NEW."secret",NEW."secret" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='secret' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identities' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identities_update";
CREATE TRIGGER "sync_capture_git_identities_update" AFTER update ON "git_identities" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."created_at" IS NOT NEW."created_at" OR OLD."created_node" IS NOT NEW."created_node" OR OLD."email" IS NOT NEW."email" OR OLD."label" IS NOT NEW."label" OR OLD."name" IS NOT NEW."name" OR OLD."secret" IS NOT NEW."secret") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identities',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at"),('created_node',NEW."created_node",NEW."created_node" IS NOT OLD."created_node"),('email',NEW."email",NEW."email" IS NOT OLD."email"),('label',NEW."label",NEW."label" IS NOT OLD."label"),('name',NEW."name",NEW."name" IS NOT OLD."name"),('secret',NEW."secret",NEW."secret" IS NOT OLD."secret")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='secret' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-7 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identities' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identities_delete";
CREATE TRIGGER "sync_capture_git_identities_delete" AFTER delete ON "git_identities" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identities',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identities' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='git_identities' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identities_rekey";
CREATE TRIGGER "sync_capture_git_identities_rekey" AFTER UPDATE ON "git_identities" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identities',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identities' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='git_identities' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identities',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('created_node',NEW."created_node",NEW."created_node" IS NOT ('')),('email',NEW."email",NEW."email" IS NOT ('')),('label',NEW."label",NEW."label" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT ('')),('secret',NEW."secret",NEW."secret" IS NOT ('{}'))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='secret' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identities' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_bindings_insert";
CREATE TRIGGER "sync_capture_git_identity_bindings_insert" AFTER insert ON "git_identity_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_bindings',CAST(json_array(NEW."account",NEW."scope",NEW."target",NEW."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('identity_id',NEW."identity_id",NEW."identity_id" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_bindings' AND l.pk=CAST(json_array(NEW."account",NEW."scope",NEW."target",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_bindings_update";
CREATE TRIGGER "sync_capture_git_identity_bindings_update" AFTER update ON "git_identity_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."account" IS NEW."account" COLLATE BINARY AND OLD."scope" IS NEW."scope" COLLATE BINARY AND OLD."target" IS NEW."target" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND (OLD."identity_id" IS NOT NEW."identity_id") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_bindings',CAST(json_array(NEW."account",NEW."scope",NEW."target",NEW."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('identity_id',NEW."identity_id",NEW."identity_id" IS NOT OLD."identity_id")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_bindings' AND l.pk=CAST(json_array(NEW."account",NEW."scope",NEW."target",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_bindings_delete";
CREATE TRIGGER "sync_capture_git_identity_bindings_delete" AFTER delete ON "git_identity_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_bindings',CAST(json_array(OLD."account",OLD."scope",OLD."target",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_bindings' AND l.pk=CAST(json_array(OLD."account",OLD."scope",OLD."target",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='git_identity_bindings' AND pk=CAST(json_array(OLD."account",OLD."scope",OLD."target",OLD."node_id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_bindings_rekey";
CREATE TRIGGER "sync_capture_git_identity_bindings_rekey" AFTER UPDATE ON "git_identity_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."account" IS NEW."account" COLLATE BINARY AND OLD."scope" IS NEW."scope" COLLATE BINARY AND OLD."target" IS NEW."target" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_bindings',CAST(json_array(OLD."account",OLD."scope",OLD."target",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_bindings' AND l.pk=CAST(json_array(OLD."account",OLD."scope",OLD."target",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='git_identity_bindings' AND pk=CAST(json_array(OLD."account",OLD."scope",OLD."target",OLD."node_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_bindings',CAST(json_array(NEW."account",NEW."scope",NEW."target",NEW."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('identity_id',NEW."identity_id",NEW."identity_id" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_bindings' AND l.pk=CAST(json_array(NEW."account",NEW."scope",NEW."target",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_defaults_insert";
CREATE TRIGGER "sync_capture_git_identity_defaults_insert" AFTER insert ON "git_identity_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_defaults',CAST(json_array(NEW."account") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('identity_id',NEW."identity_id",NEW."identity_id" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_defaults' AND l.pk=CAST(json_array(NEW."account") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_defaults_update";
CREATE TRIGGER "sync_capture_git_identity_defaults_update" AFTER update ON "git_identity_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."account" IS NEW."account" COLLATE BINARY AND (OLD."identity_id" IS NOT NEW."identity_id") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_defaults',CAST(json_array(NEW."account") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('identity_id',NEW."identity_id",NEW."identity_id" IS NOT OLD."identity_id")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_defaults' AND l.pk=CAST(json_array(NEW."account") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_defaults_delete";
CREATE TRIGGER "sync_capture_git_identity_defaults_delete" AFTER delete ON "git_identity_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_defaults',CAST(json_array(OLD."account") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_defaults' AND l.pk=CAST(json_array(OLD."account") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='git_identity_defaults' AND pk=CAST(json_array(OLD."account") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_git_identity_defaults_rekey";
CREATE TRIGGER "sync_capture_git_identity_defaults_rekey" AFTER UPDATE ON "git_identity_defaults" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."account" IS NEW."account" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_defaults',CAST(json_array(OLD."account") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_defaults' AND l.pk=CAST(json_array(OLD."account") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='git_identity_defaults' AND pk=CAST(json_array(OLD."account") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'git_identity_defaults',CAST(json_array(NEW."account") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('identity_id',NEW."identity_id",NEW."identity_id" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='git_identity_defaults' AND l.pk=CAST(json_array(NEW."account") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_issue_counts_insert";
CREATE TRIGGER "sync_capture_issue_counts_insert" AFTER insert ON "issue_counts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issue_counts',CAST(json_array(NEW."fingerprint",NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('count',NEW."count",NEW."count" IS NOT (0)),('first_seen',NEW."first_seen",NEW."first_seen" IS NOT (0)),('last_seen',NEW."last_seen",NEW."last_seen" IS NOT (0)),('last_trace',NEW."last_trace",NEW."last_trace" IS NOT (NULL)),('last_version',NEW."last_version",NEW."last_version" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-6 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issue_counts' AND l.pk=CAST(json_array(NEW."fingerprint",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_issue_counts_update";
CREATE TRIGGER "sync_capture_issue_counts_update" AFTER update ON "issue_counts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."fingerprint" IS NEW."fingerprint" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND (OLD."count" IS NOT NEW."count" OR OLD."first_seen" IS NOT NEW."first_seen" OR OLD."last_seen" IS NOT NEW."last_seen" OR OLD."last_trace" IS NOT NEW."last_trace" OR OLD."last_version" IS NOT NEW."last_version") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issue_counts',CAST(json_array(NEW."fingerprint",NEW."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('count',NEW."count",NEW."count" IS NOT OLD."count"),('first_seen',NEW."first_seen",NEW."first_seen" IS NOT OLD."first_seen"),('last_seen',NEW."last_seen",NEW."last_seen" IS NOT OLD."last_seen"),('last_trace',NEW."last_trace",NEW."last_trace" IS NOT OLD."last_trace"),('last_version',NEW."last_version",NEW."last_version" IS NOT OLD."last_version")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-5 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issue_counts' AND l.pk=CAST(json_array(NEW."fingerprint",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_issue_counts_delete";
CREATE TRIGGER "sync_capture_issue_counts_delete" AFTER delete ON "issue_counts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issue_counts',CAST(json_array(OLD."fingerprint",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issue_counts' AND l.pk=CAST(json_array(OLD."fingerprint",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='issue_counts' AND pk=CAST(json_array(OLD."fingerprint",OLD."node_id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_issue_counts_rekey";
CREATE TRIGGER "sync_capture_issue_counts_rekey" AFTER UPDATE ON "issue_counts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."fingerprint" IS NEW."fingerprint" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issue_counts',CAST(json_array(OLD."fingerprint",OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issue_counts' AND l.pk=CAST(json_array(OLD."fingerprint",OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='issue_counts' AND pk=CAST(json_array(OLD."fingerprint",OLD."node_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issue_counts',CAST(json_array(NEW."fingerprint",NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('count',NEW."count",NEW."count" IS NOT (0)),('first_seen',NEW."first_seen",NEW."first_seen" IS NOT (0)),('last_seen',NEW."last_seen",NEW."last_seen" IS NOT (0)),('last_trace',NEW."last_trace",NEW."last_trace" IS NOT (NULL)),('last_version',NEW."last_version",NEW."last_version" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-6 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issue_counts' AND l.pk=CAST(json_array(NEW."fingerprint",NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_issues_insert";
CREATE TRIGGER "sync_capture_issues_insert" AFTER insert ON "issues" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issues',CAST(json_array(NEW."fingerprint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('first_seen',NEW."first_seen",NEW."first_seen" IS NOT (0)),('kind',NEW."kind",NEW."kind" IS NOT ('')),('note',NEW."note",NEW."note" IS NOT ('')),('regressed',NEW."regressed",NEW."regressed" IS NOT (0)),('resolved_at',NEW."resolved_at",NEW."resolved_at" IS NOT (0)),('resolved_by',NEW."resolved_by",NEW."resolved_by" IS NOT ('')),('resolved_version',NEW."resolved_version",NEW."resolved_version" IS NOT ('')),('sample',NEW."sample",NEW."sample" IS NOT ('')),('status',NEW."status",NEW."status" IS NOT ('open')),('title',NEW."title",NEW."title" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-11 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issues' AND l.pk=CAST(json_array(NEW."fingerprint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_issues_update";
CREATE TRIGGER "sync_capture_issues_update" AFTER update ON "issues" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."fingerprint" IS NEW."fingerprint" COLLATE BINARY AND (OLD."first_seen" IS NOT NEW."first_seen" OR OLD."kind" IS NOT NEW."kind" OR OLD."note" IS NOT NEW."note" OR OLD."regressed" IS NOT NEW."regressed" OR OLD."resolved_at" IS NOT NEW."resolved_at" OR OLD."resolved_by" IS NOT NEW."resolved_by" OR OLD."resolved_version" IS NOT NEW."resolved_version" OR OLD."sample" IS NOT NEW."sample" OR OLD."status" IS NOT NEW."status" OR OLD."title" IS NOT NEW."title") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issues',CAST(json_array(NEW."fingerprint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('first_seen',NEW."first_seen",NEW."first_seen" IS NOT OLD."first_seen"),('kind',NEW."kind",NEW."kind" IS NOT OLD."kind"),('note',NEW."note",NEW."note" IS NOT OLD."note"),('regressed',NEW."regressed",NEW."regressed" IS NOT OLD."regressed"),('resolved_at',NEW."resolved_at",NEW."resolved_at" IS NOT OLD."resolved_at"),('resolved_by',NEW."resolved_by",NEW."resolved_by" IS NOT OLD."resolved_by"),('resolved_version',NEW."resolved_version",NEW."resolved_version" IS NOT OLD."resolved_version"),('sample',NEW."sample",NEW."sample" IS NOT OLD."sample"),('status',NEW."status",NEW."status" IS NOT OLD."status"),('title',NEW."title",NEW."title" IS NOT OLD."title")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-10 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issues' AND l.pk=CAST(json_array(NEW."fingerprint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_issues_delete";
CREATE TRIGGER "sync_capture_issues_delete" AFTER delete ON "issues" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issues',CAST(json_array(OLD."fingerprint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issues' AND l.pk=CAST(json_array(OLD."fingerprint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='issues' AND pk=CAST(json_array(OLD."fingerprint") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_issues_rekey";
CREATE TRIGGER "sync_capture_issues_rekey" AFTER UPDATE ON "issues" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."fingerprint" IS NEW."fingerprint" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issues',CAST(json_array(OLD."fingerprint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issues' AND l.pk=CAST(json_array(OLD."fingerprint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='issues' AND pk=CAST(json_array(OLD."fingerprint") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'issues',CAST(json_array(NEW."fingerprint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('first_seen',NEW."first_seen",NEW."first_seen" IS NOT (0)),('kind',NEW."kind",NEW."kind" IS NOT ('')),('note',NEW."note",NEW."note" IS NOT ('')),('regressed',NEW."regressed",NEW."regressed" IS NOT (0)),('resolved_at',NEW."resolved_at",NEW."resolved_at" IS NOT (0)),('resolved_by',NEW."resolved_by",NEW."resolved_by" IS NOT ('')),('resolved_version',NEW."resolved_version",NEW."resolved_version" IS NOT ('')),('sample',NEW."sample",NEW."sample" IS NOT ('')),('status',NEW."status",NEW."status" IS NOT ('open')),('title',NEW."title",NEW."title" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-11 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='issues' AND l.pk=CAST(json_array(NEW."fingerprint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_limit_samples_insert";
CREATE TRIGGER "sync_capture_limit_samples_insert" AFTER insert ON "limit_samples" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limit_samples',CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."window_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('reset_at',NEW."reset_at",NEW."reset_at" IS NOT (0)),('used_percent',NEW."used_percent",NEW."used_percent" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limit_samples' AND l.pk=CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."window_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_limit_samples_update";
CREATE TRIGGER "sync_capture_limit_samples_update" AFTER update ON "limit_samples" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."hour" IS NEW."hour" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY AND OLD."window_id" IS NEW."window_id" COLLATE BINARY AND (OLD."reset_at" IS NOT NEW."reset_at" OR OLD."used_percent" IS NOT NEW."used_percent") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limit_samples',CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."window_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('reset_at',NEW."reset_at",NEW."reset_at" IS NOT OLD."reset_at"),('used_percent',NEW."used_percent",NEW."used_percent" IS NOT OLD."used_percent")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limit_samples' AND l.pk=CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."window_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_limit_samples_delete";
CREATE TRIGGER "sync_capture_limit_samples_delete" AFTER delete ON "limit_samples" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limit_samples',CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."window_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limit_samples' AND l.pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."window_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='limit_samples' AND pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."window_id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_limit_samples_rekey";
CREATE TRIGGER "sync_capture_limit_samples_rekey" AFTER UPDATE ON "limit_samples" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."hour" IS NEW."hour" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY AND OLD."window_id" IS NEW."window_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limit_samples',CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."window_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limit_samples' AND l.pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."window_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='limit_samples' AND pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."window_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limit_samples',CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."window_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('reset_at',NEW."reset_at",NEW."reset_at" IS NOT (0)),('used_percent',NEW."used_percent",NEW."used_percent" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limit_samples' AND l.pk=CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."window_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_limits_insert";
CREATE TRIGGER "sync_capture_limits_insert" AFTER insert ON "limits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limits',CAST(json_array(NEW."node_id",NEW."harness") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('collected_at',NEW."collected_at",NEW."collected_at" IS NOT (0)),('snapshot',NEW."snapshot",NEW."snapshot" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limits' AND l.pk=CAST(json_array(NEW."node_id",NEW."harness") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_limits_update";
CREATE TRIGGER "sync_capture_limits_update" AFTER update ON "limits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY AND (OLD."collected_at" IS NOT NEW."collected_at" OR OLD."snapshot" IS NOT NEW."snapshot") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limits',CAST(json_array(NEW."node_id",NEW."harness") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('collected_at',NEW."collected_at",NEW."collected_at" IS NOT OLD."collected_at"),('snapshot',NEW."snapshot",NEW."snapshot" IS NOT OLD."snapshot")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limits' AND l.pk=CAST(json_array(NEW."node_id",NEW."harness") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_limits_delete";
CREATE TRIGGER "sync_capture_limits_delete" AFTER delete ON "limits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limits',CAST(json_array(OLD."node_id",OLD."harness") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limits' AND l.pk=CAST(json_array(OLD."node_id",OLD."harness") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='limits' AND pk=CAST(json_array(OLD."node_id",OLD."harness") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_limits_rekey";
CREATE TRIGGER "sync_capture_limits_rekey" AFTER UPDATE ON "limits" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limits',CAST(json_array(OLD."node_id",OLD."harness") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limits' AND l.pk=CAST(json_array(OLD."node_id",OLD."harness") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='limits' AND pk=CAST(json_array(OLD."node_id",OLD."harness") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'limits',CAST(json_array(NEW."node_id",NEW."harness") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('collected_at',NEW."collected_at",NEW."collected_at" IS NOT (0)),('snapshot',NEW."snapshot",NEW."snapshot" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='limits' AND l.pk=CAST(json_array(NEW."node_id",NEW."harness") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credential_approvals_insert";
CREATE TRIGGER "sync_capture_mcp_credential_approvals_insert" AFTER insert ON "mcp_credential_approvals" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credential_approvals',CAST(json_array(NEW."credential_id",NEW."module") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('created_at',NEW."created_at",NEW."created_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credential_approvals' AND l.pk=CAST(json_array(NEW."credential_id",NEW."module") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credential_approvals_update";
CREATE TRIGGER "sync_capture_mcp_credential_approvals_update" AFTER update ON "mcp_credential_approvals" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."credential_id" IS NEW."credential_id" COLLATE BINARY AND OLD."module" IS NEW."module" COLLATE BINARY AND (OLD."created_at" IS NOT NEW."created_at") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credential_approvals',CAST(json_array(NEW."credential_id",NEW."module") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credential_approvals' AND l.pk=CAST(json_array(NEW."credential_id",NEW."module") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credential_approvals_delete";
CREATE TRIGGER "sync_capture_mcp_credential_approvals_delete" AFTER delete ON "mcp_credential_approvals" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credential_approvals',CAST(json_array(OLD."credential_id",OLD."module") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credential_approvals' AND l.pk=CAST(json_array(OLD."credential_id",OLD."module") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mcp_credential_approvals' AND pk=CAST(json_array(OLD."credential_id",OLD."module") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credential_approvals_rekey";
CREATE TRIGGER "sync_capture_mcp_credential_approvals_rekey" AFTER UPDATE ON "mcp_credential_approvals" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."credential_id" IS NEW."credential_id" COLLATE BINARY AND OLD."module" IS NEW."module" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credential_approvals',CAST(json_array(OLD."credential_id",OLD."module") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credential_approvals' AND l.pk=CAST(json_array(OLD."credential_id",OLD."module") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mcp_credential_approvals' AND pk=CAST(json_array(OLD."credential_id",OLD."module") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credential_approvals',CAST(json_array(NEW."credential_id",NEW."module") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('created_at',NEW."created_at",NEW."created_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credential_approvals' AND l.pk=CAST(json_array(NEW."credential_id",NEW."module") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credentials_insert";
CREATE TRIGGER "sync_capture_mcp_credentials_insert" AFTER insert ON "mcp_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credentials',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('client',NEW."client",NEW."client" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('created_node',NEW."created_node",NEW."created_node" IS NOT ('')),('kind',NEW."kind",NEW."kind" IS NOT ('')),('label',NEW."label",NEW."label" IS NOT ('')),('match',NEW."match",NEW."match" IS NOT ('')),('state',NEW."state",NEW."state" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='state' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-9 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credentials' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credentials_update";
CREATE TRIGGER "sync_capture_mcp_credentials_update" AFTER update ON "mcp_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account" IS NOT NEW."account" OR OLD."client" IS NOT NEW."client" OR OLD."created_at" IS NOT NEW."created_at" OR OLD."created_node" IS NOT NEW."created_node" OR OLD."kind" IS NOT NEW."kind" OR OLD."label" IS NOT NEW."label" OR OLD."match" IS NOT NEW."match" OR OLD."state" IS NOT NEW."state") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credentials',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account',NEW."account",NEW."account" IS NOT OLD."account"),('client',NEW."client",NEW."client" IS NOT OLD."client"),('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at"),('created_node',NEW."created_node",NEW."created_node" IS NOT OLD."created_node"),('kind',NEW."kind",NEW."kind" IS NOT OLD."kind"),('label',NEW."label",NEW."label" IS NOT OLD."label"),('match',NEW."match",NEW."match" IS NOT OLD."match"),('state',NEW."state",NEW."state" IS NOT OLD."state")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='state' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credentials' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credentials_delete";
CREATE TRIGGER "sync_capture_mcp_credentials_delete" AFTER delete ON "mcp_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credentials',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credentials' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mcp_credentials' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_mcp_credentials_rekey";
CREATE TRIGGER "sync_capture_mcp_credentials_rekey" AFTER UPDATE ON "mcp_credentials" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credentials',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credentials' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mcp_credentials' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mcp_credentials',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account',NEW."account",NEW."account" IS NOT ('')),('client',NEW."client",NEW."client" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('created_node',NEW."created_node",NEW."created_node" IS NOT ('')),('kind',NEW."kind",NEW."kind" IS NOT ('')),('label',NEW."label",NEW."label" IS NOT ('')),('match',NEW."match",NEW."match" IS NOT ('')),('state',NEW."state",NEW."state" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,CASE WHEN l."column"='state' AND json_valid(l.value) THEN coalesce(json_extract(l.value,'$.generation'),0) ELSE 0 END,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-9 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mcp_credentials' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_nodes_insert";
CREATE TRIGGER "sync_capture_mesh_nodes_insert" AFTER insert ON "mesh_nodes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_nodes',CAST(json_array(NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('app_version',NEW."app_version",NEW."app_version" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT ('')),('schema_version',NEW."schema_version",NEW."schema_version" IS NOT (0)),('site_id',NEW."site_id",NEW."site_id" IS NOT (NULL)),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-6 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_nodes' AND l.pk=CAST(json_array(NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_nodes_update";
CREATE TRIGGER "sync_capture_mesh_nodes_update" AFTER update ON "mesh_nodes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND (OLD."app_version" IS NOT NEW."app_version" OR OLD."name" IS NOT NEW."name" OR OLD."schema_version" IS NOT NEW."schema_version" OR OLD."site_id" IS NOT NEW."site_id" OR OLD."updated_at" IS NOT NEW."updated_at") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_nodes',CAST(json_array(NEW."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('app_version',NEW."app_version",NEW."app_version" IS NOT OLD."app_version"),('name',NEW."name",NEW."name" IS NOT OLD."name"),('schema_version',NEW."schema_version",NEW."schema_version" IS NOT OLD."schema_version"),('site_id',NEW."site_id",NEW."site_id" IS NOT OLD."site_id"),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT OLD."updated_at")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-5 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_nodes' AND l.pk=CAST(json_array(NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_nodes_delete";
CREATE TRIGGER "sync_capture_mesh_nodes_delete" AFTER delete ON "mesh_nodes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_nodes',CAST(json_array(OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_nodes' AND l.pk=CAST(json_array(OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mesh_nodes' AND pk=CAST(json_array(OLD."node_id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_nodes_rekey";
CREATE TRIGGER "sync_capture_mesh_nodes_rekey" AFTER UPDATE ON "mesh_nodes" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."node_id" IS NEW."node_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_nodes',CAST(json_array(OLD."node_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_nodes' AND l.pk=CAST(json_array(OLD."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mesh_nodes' AND pk=CAST(json_array(OLD."node_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_nodes',CAST(json_array(NEW."node_id") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('app_version',NEW."app_version",NEW."app_version" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT ('')),('schema_version',NEW."schema_version",NEW."schema_version" IS NOT (0)),('site_id',NEW."site_id",NEW."site_id" IS NOT (NULL)),('updated_at',NEW."updated_at",NEW."updated_at" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-6 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_nodes' AND l.pk=CAST(json_array(NEW."node_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_settings_insert";
CREATE TRIGGER "sync_capture_mesh_settings_insert" AFTER insert ON "mesh_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_settings',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_settings' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_settings_update";
CREATE TRIGGER "sync_capture_mesh_settings_update" AFTER update ON "mesh_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."key" IS NEW."key" COLLATE BINARY AND (OLD."value" IS NOT NEW."value") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_settings',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('value',NEW."value",NEW."value" IS NOT OLD."value")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_settings' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_settings_delete";
CREATE TRIGGER "sync_capture_mesh_settings_delete" AFTER delete ON "mesh_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_settings',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_settings' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mesh_settings' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_mesh_settings_rekey";
CREATE TRIGGER "sync_capture_mesh_settings_rekey" AFTER UPDATE ON "mesh_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."key" IS NEW."key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_settings',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_settings' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='mesh_settings' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'mesh_settings',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='mesh_settings' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_node_settings_insert";
CREATE TRIGGER "sync_capture_node_settings_insert" AFTER insert ON "node_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'node_settings',CAST(json_array(NEW."node_id",NEW."key") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='node_settings' AND l.pk=CAST(json_array(NEW."node_id",NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_node_settings_update";
CREATE TRIGGER "sync_capture_node_settings_update" AFTER update ON "node_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."key" IS NEW."key" COLLATE BINARY AND (OLD."value" IS NOT NEW."value") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'node_settings',CAST(json_array(NEW."node_id",NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('value',NEW."value",NEW."value" IS NOT OLD."value")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='node_settings' AND l.pk=CAST(json_array(NEW."node_id",NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_node_settings_delete";
CREATE TRIGGER "sync_capture_node_settings_delete" AFTER delete ON "node_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'node_settings',CAST(json_array(OLD."node_id",OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='node_settings' AND l.pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='node_settings' AND pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_node_settings_rekey";
CREATE TRIGGER "sync_capture_node_settings_rekey" AFTER UPDATE ON "node_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."key" IS NEW."key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'node_settings',CAST(json_array(OLD."node_id",OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='node_settings' AND l.pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='node_settings' AND pk=CAST(json_array(OLD."node_id",OLD."key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'node_settings',CAST(json_array(NEW."node_id",NEW."key") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='node_settings' AND l.pk=CAST(json_array(NEW."node_id",NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_omp_settings_insert";
CREATE TRIGGER "sync_capture_omp_settings_insert" AFTER insert ON "omp_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'omp_settings',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='omp_settings' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_omp_settings_update";
CREATE TRIGGER "sync_capture_omp_settings_update" AFTER update ON "omp_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."key" IS NEW."key" COLLATE BINARY AND (OLD."value" IS NOT NEW."value") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'omp_settings',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('value',NEW."value",NEW."value" IS NOT OLD."value")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='omp_settings' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_omp_settings_delete";
CREATE TRIGGER "sync_capture_omp_settings_delete" AFTER delete ON "omp_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'omp_settings',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='omp_settings' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='omp_settings' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_omp_settings_rekey";
CREATE TRIGGER "sync_capture_omp_settings_rekey" AFTER UPDATE ON "omp_settings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."key" IS NEW."key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'omp_settings',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='omp_settings' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='omp_settings' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'omp_settings',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('value',NEW."value",NEW."value" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='omp_settings' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_configs_insert";
CREATE TRIGGER "sync_capture_project_app_configs_insert" AFTER insert ON "project_app_configs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_configs',CAST(json_array(NEW."project_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('spec',NEW."spec",NEW."spec" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_configs' AND l.pk=CAST(json_array(NEW."project_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_configs_update";
CREATE TRIGGER "sync_capture_project_app_configs_update" AFTER update ON "project_app_configs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."project_key" IS NEW."project_key" COLLATE BINARY AND (OLD."spec" IS NOT NEW."spec") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_configs',CAST(json_array(NEW."project_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('spec',NEW."spec",NEW."spec" IS NOT OLD."spec")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_configs' AND l.pk=CAST(json_array(NEW."project_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_configs_delete";
CREATE TRIGGER "sync_capture_project_app_configs_delete" AFTER delete ON "project_app_configs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_configs',CAST(json_array(OLD."project_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_configs' AND l.pk=CAST(json_array(OLD."project_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='project_app_configs' AND pk=CAST(json_array(OLD."project_key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_configs_rekey";
CREATE TRIGGER "sync_capture_project_app_configs_rekey" AFTER UPDATE ON "project_app_configs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."project_key" IS NEW."project_key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_configs',CAST(json_array(OLD."project_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_configs' AND l.pk=CAST(json_array(OLD."project_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='project_app_configs' AND pk=CAST(json_array(OLD."project_key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_configs',CAST(json_array(NEW."project_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('spec',NEW."spec",NEW."spec" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_configs' AND l.pk=CAST(json_array(NEW."project_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_secret_bindings_insert";
CREATE TRIGGER "sync_capture_project_app_secret_bindings_insert" AFTER insert ON "project_app_secret_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_secret_bindings',CAST(json_array(NEW."project_key",NEW."account_id",NEW."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('credential_id',NEW."credential_id",NEW."credential_id" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_secret_bindings' AND l.pk=CAST(json_array(NEW."project_key",NEW."account_id",NEW."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_secret_bindings_update";
CREATE TRIGGER "sync_capture_project_app_secret_bindings_update" AFTER update ON "project_app_secret_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."project_key" IS NEW."project_key" COLLATE BINARY AND OLD."account_id" IS NEW."account_id" COLLATE BINARY AND OLD."name" IS NEW."name" COLLATE BINARY AND (OLD."credential_id" IS NOT NEW."credential_id") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_secret_bindings',CAST(json_array(NEW."project_key",NEW."account_id",NEW."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('credential_id',NEW."credential_id",NEW."credential_id" IS NOT OLD."credential_id")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_secret_bindings' AND l.pk=CAST(json_array(NEW."project_key",NEW."account_id",NEW."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_secret_bindings_delete";
CREATE TRIGGER "sync_capture_project_app_secret_bindings_delete" AFTER delete ON "project_app_secret_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_secret_bindings',CAST(json_array(OLD."project_key",OLD."account_id",OLD."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_secret_bindings' AND l.pk=CAST(json_array(OLD."project_key",OLD."account_id",OLD."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='project_app_secret_bindings' AND pk=CAST(json_array(OLD."project_key",OLD."account_id",OLD."name") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_app_secret_bindings_rekey";
CREATE TRIGGER "sync_capture_project_app_secret_bindings_rekey" AFTER UPDATE ON "project_app_secret_bindings" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."project_key" IS NEW."project_key" COLLATE BINARY AND OLD."account_id" IS NEW."account_id" COLLATE BINARY AND OLD."name" IS NEW."name" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_secret_bindings',CAST(json_array(OLD."project_key",OLD."account_id",OLD."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_secret_bindings' AND l.pk=CAST(json_array(OLD."project_key",OLD."account_id",OLD."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='project_app_secret_bindings' AND pk=CAST(json_array(OLD."project_key",OLD."account_id",OLD."name") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_app_secret_bindings',CAST(json_array(NEW."project_key",NEW."account_id",NEW."name") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('credential_id',NEW."credential_id",NEW."credential_id" IS NOT (NULL))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_app_secret_bindings' AND l.pk=CAST(json_array(NEW."project_key",NEW."account_id",NEW."name") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_packs_insert";
CREATE TRIGGER "sync_capture_project_packs_insert" AFTER insert ON "project_packs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_packs',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('agentpack_id',NEW."agentpack_id",NEW."agentpack_id" IS NOT ('')),('location',NEW."location",NEW."location" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_packs' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_packs_update";
CREATE TRIGGER "sync_capture_project_packs_update" AFTER update ON "project_packs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."key" IS NEW."key" COLLATE BINARY AND (OLD."agentpack_id" IS NOT NEW."agentpack_id" OR OLD."location" IS NOT NEW."location" OR OLD."name" IS NOT NEW."name") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_packs',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('agentpack_id',NEW."agentpack_id",NEW."agentpack_id" IS NOT OLD."agentpack_id"),('location',NEW."location",NEW."location" IS NOT OLD."location"),('name',NEW."name",NEW."name" IS NOT OLD."name")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_packs' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_packs_delete";
CREATE TRIGGER "sync_capture_project_packs_delete" AFTER delete ON "project_packs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_packs',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_packs' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='project_packs' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_project_packs_rekey";
CREATE TRIGGER "sync_capture_project_packs_rekey" AFTER UPDATE ON "project_packs" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."key" IS NEW."key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_packs',CAST(json_array(OLD."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_packs' AND l.pk=CAST(json_array(OLD."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='project_packs' AND pk=CAST(json_array(OLD."key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'project_packs',CAST(json_array(NEW."key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('agentpack_id',NEW."agentpack_id",NEW."agentpack_id" IS NOT ('')),('location',NEW."location",NEW."location" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-4 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='project_packs' AND l.pk=CAST(json_array(NEW."key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_keys_insert";
CREATE TRIGGER "sync_capture_push_keys_insert" AFTER insert ON "push_keys" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_keys',CAST(json_array(NEW."public_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('private_key',NEW."private_key",NEW."private_key" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_keys' AND l.pk=CAST(json_array(NEW."public_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_keys_update";
CREATE TRIGGER "sync_capture_push_keys_update" AFTER update ON "push_keys" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."public_key" IS NEW."public_key" COLLATE BINARY AND (OLD."created_at" IS NOT NEW."created_at" OR OLD."private_key" IS NOT NEW."private_key") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_keys',CAST(json_array(NEW."public_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at"),('private_key',NEW."private_key",NEW."private_key" IS NOT OLD."private_key")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-2 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_keys' AND l.pk=CAST(json_array(NEW."public_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_keys_delete";
CREATE TRIGGER "sync_capture_push_keys_delete" AFTER delete ON "push_keys" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_keys',CAST(json_array(OLD."public_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_keys' AND l.pk=CAST(json_array(OLD."public_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='push_keys' AND pk=CAST(json_array(OLD."public_key") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_keys_rekey";
CREATE TRIGGER "sync_capture_push_keys_rekey" AFTER UPDATE ON "push_keys" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."public_key" IS NEW."public_key" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_keys',CAST(json_array(OLD."public_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_keys' AND l.pk=CAST(json_array(OLD."public_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='push_keys' AND pk=CAST(json_array(OLD."public_key") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_keys',CAST(json_array(NEW."public_key") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('private_key',NEW."private_key",NEW."private_key" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-3 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_keys' AND l.pk=CAST(json_array(NEW."public_key") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_subscriptions_insert";
CREATE TRIGGER "sync_capture_push_subscriptions_insert" AFTER insert ON "push_subscriptions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_subscriptions',CAST(json_array(NEW."endpoint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('auth',NEW."auth",NEW."auth" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('created_node',NEW."created_node",NEW."created_node" IS NOT ('')),('email',NEW."email",NEW."email" IS NOT ('')),('event_mask',NEW."event_mask",NEW."event_mask" IS NOT (3)),('p256dh',NEW."p256dh",NEW."p256dh" IS NOT ('')),('public_key',NEW."public_key",NEW."public_key" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_subscriptions' AND l.pk=CAST(json_array(NEW."endpoint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_subscriptions_update";
CREATE TRIGGER "sync_capture_push_subscriptions_update" AFTER update ON "push_subscriptions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."endpoint" IS NEW."endpoint" COLLATE BINARY AND (OLD."auth" IS NOT NEW."auth" OR OLD."created_at" IS NOT NEW."created_at" OR OLD."created_node" IS NOT NEW."created_node" OR OLD."email" IS NOT NEW."email" OR OLD."event_mask" IS NOT NEW."event_mask" OR OLD."p256dh" IS NOT NEW."p256dh" OR OLD."public_key" IS NOT NEW."public_key") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_subscriptions',CAST(json_array(NEW."endpoint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('auth',NEW."auth",NEW."auth" IS NOT OLD."auth"),('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at"),('created_node',NEW."created_node",NEW."created_node" IS NOT OLD."created_node"),('email',NEW."email",NEW."email" IS NOT OLD."email"),('event_mask',NEW."event_mask",NEW."event_mask" IS NOT OLD."event_mask"),('p256dh',NEW."p256dh",NEW."p256dh" IS NOT OLD."p256dh"),('public_key',NEW."public_key",NEW."public_key" IS NOT OLD."public_key")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-7 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_subscriptions' AND l.pk=CAST(json_array(NEW."endpoint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_subscriptions_delete";
CREATE TRIGGER "sync_capture_push_subscriptions_delete" AFTER delete ON "push_subscriptions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_subscriptions',CAST(json_array(OLD."endpoint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_subscriptions' AND l.pk=CAST(json_array(OLD."endpoint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='push_subscriptions' AND pk=CAST(json_array(OLD."endpoint") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_push_subscriptions_rekey";
CREATE TRIGGER "sync_capture_push_subscriptions_rekey" AFTER UPDATE ON "push_subscriptions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."endpoint" IS NEW."endpoint" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_subscriptions',CAST(json_array(OLD."endpoint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_subscriptions' AND l.pk=CAST(json_array(OLD."endpoint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='push_subscriptions' AND pk=CAST(json_array(OLD."endpoint") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'push_subscriptions',CAST(json_array(NEW."endpoint") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('auth',NEW."auth",NEW."auth" IS NOT ('')),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('created_node',NEW."created_node",NEW."created_node" IS NOT ('')),('email',NEW."email",NEW."email" IS NOT ('')),('event_mask',NEW."event_mask",NEW."event_mask" IS NOT (3)),('p256dh',NEW."p256dh",NEW."p256dh" IS NOT ('')),('public_key',NEW."public_key",NEW."public_key" IS NOT (''))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='push_subscriptions' AND l.pk=CAST(json_array(NEW."endpoint") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_drafts_insert";
CREATE TRIGGER "sync_capture_registry_drafts_insert" AFTER insert ON "registry_drafts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_drafts',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_drafts' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_drafts',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_drafts_update";
CREATE TRIGGER "sync_capture_registry_drafts_update" AFTER update ON "registry_drafts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."body" IS NOT NEW."body") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_drafts',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",NEW."body" IS NOT OLD."body")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_drafts' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_drafts',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_drafts_delete";
CREATE TRIGGER "sync_capture_registry_drafts_delete" AFTER delete ON "registry_drafts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_drafts',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_drafts' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_drafts' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_drafts',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_drafts_rekey";
CREATE TRIGGER "sync_capture_registry_drafts_rekey" AFTER UPDATE ON "registry_drafts" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_drafts',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_drafts' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_drafts' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_drafts',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_drafts' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_drafts',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_heads_insert";
CREATE TRIGGER "sync_capture_registry_heads_insert" AFTER insert ON "registry_heads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_heads',CAST(json_array(NEW."agentpack_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_heads' AND l.pk=CAST(json_array(NEW."agentpack_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_heads',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_heads_update";
CREATE TRIGGER "sync_capture_registry_heads_update" AFTER update ON "registry_heads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."agentpack_id" IS NEW."agentpack_id" COLLATE BINARY AND (OLD."body" IS NOT NEW."body") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_heads',CAST(json_array(NEW."agentpack_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",NEW."body" IS NOT OLD."body")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_heads' AND l.pk=CAST(json_array(NEW."agentpack_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_heads',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_heads_delete";
CREATE TRIGGER "sync_capture_registry_heads_delete" AFTER delete ON "registry_heads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_heads',CAST(json_array(OLD."agentpack_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_heads' AND l.pk=CAST(json_array(OLD."agentpack_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_heads' AND pk=CAST(json_array(OLD."agentpack_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_heads',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_heads_rekey";
CREATE TRIGGER "sync_capture_registry_heads_rekey" AFTER UPDATE ON "registry_heads" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."agentpack_id" IS NEW."agentpack_id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_heads',CAST(json_array(OLD."agentpack_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_heads' AND l.pk=CAST(json_array(OLD."agentpack_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_heads' AND pk=CAST(json_array(OLD."agentpack_id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_heads',CAST(json_array(NEW."agentpack_id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_heads' AND l.pk=CAST(json_array(NEW."agentpack_id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_heads',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_names_insert";
CREATE TRIGGER "sync_capture_registry_names_insert" AFTER insert ON "registry_names" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_names',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_names' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_names',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_names_update";
CREATE TRIGGER "sync_capture_registry_names_update" AFTER update ON "registry_names" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."digest" IS NEW."digest" COLLATE BINARY AND (OLD."body" IS NOT NEW."body") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_names',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",NEW."body" IS NOT OLD."body")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_names' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_names',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_names_delete";
CREATE TRIGGER "sync_capture_registry_names_delete" AFTER delete ON "registry_names" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_names',CAST(json_array(OLD."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_names' AND l.pk=CAST(json_array(OLD."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_names' AND pk=CAST(json_array(OLD."digest") AS BLOB) AND "column"<>'-1';INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_names',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_names_rekey";
CREATE TRIGGER "sync_capture_registry_names_rekey" AFTER UPDATE ON "registry_names" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."digest" IS NEW."digest" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_names',CAST(json_array(OLD."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_names' AND l.pk=CAST(json_array(OLD."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_names' AND pk=CAST(json_array(OLD."digest") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_names',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_names' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_names',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_objects_insert";
CREATE TRIGGER "sync_capture_registry_objects_insert" AFTER insert ON "registry_objects" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_objects',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_objects' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_objects',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_objects_update";
CREATE TRIGGER "sync_capture_registry_objects_update" AFTER update ON "registry_objects" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."digest" IS NEW."digest" COLLATE BINARY AND (OLD."body" IS NOT NEW."body") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_objects',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",NEW."body" IS NOT OLD."body")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_objects' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_objects',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_objects_delete";
CREATE TRIGGER "sync_capture_registry_objects_delete" AFTER delete ON "registry_objects" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_objects',CAST(json_array(OLD."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_objects' AND l.pk=CAST(json_array(OLD."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_objects' AND pk=CAST(json_array(OLD."digest") AS BLOB) AND "column"<>'-1';INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_objects',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_objects_rekey";
CREATE TRIGGER "sync_capture_registry_objects_rekey" AFTER UPDATE ON "registry_objects" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."digest" IS NEW."digest" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_objects',CAST(json_array(OLD."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_objects' AND l.pk=CAST(json_array(OLD."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_objects' AND pk=CAST(json_array(OLD."digest") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_objects',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_objects' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_objects',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_tombstones_insert";
CREATE TRIGGER "sync_capture_registry_tombstones_insert" AFTER insert ON "registry_tombstones" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_tombstones',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_tombstones' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_tombstones',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_tombstones_update";
CREATE TRIGGER "sync_capture_registry_tombstones_update" AFTER update ON "registry_tombstones" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."digest" IS NEW."digest" COLLATE BINARY AND (OLD."body" IS NOT NEW."body") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_tombstones',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",NEW."body" IS NOT OLD."body")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_tombstones' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_tombstones',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_tombstones_delete";
CREATE TRIGGER "sync_capture_registry_tombstones_delete" AFTER delete ON "registry_tombstones" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_tombstones',CAST(json_array(OLD."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_tombstones' AND l.pk=CAST(json_array(OLD."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_tombstones' AND pk=CAST(json_array(OLD."digest") AS BLOB) AND "column"<>'-1';INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_tombstones',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_registry_tombstones_rekey";
CREATE TRIGGER "sync_capture_registry_tombstones_rekey" AFTER UPDATE ON "registry_tombstones" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."digest" IS NEW."digest" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_tombstones',CAST(json_array(OLD."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_tombstones' AND l.pk=CAST(json_array(OLD."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='registry_tombstones' AND pk=CAST(json_array(OLD."digest") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'registry_tombstones',CAST(json_array(NEW."digest") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('body',NEW."body",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='registry_tombstones' AND l.pk=CAST(json_array(NEW."digest") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	INSERT INTO sync_table_versions("table",version)
				SELECT 'registry_tombstones',batch FROM sync_meta WHERE id=1
				ON CONFLICT("table") DO UPDATE SET version=version+1;
			END;
DROP TRIGGER IF EXISTS "sync_capture_sessions_insert";
CREATE TRIGGER "sync_capture_sessions_insert" AFTER insert ON "sessions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'sessions',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account_private',NEW."account_private",NEW."account_private" IS NOT (0)),('agent_capabilities',NEW."agent_capabilities",NEW."agent_capabilities" IS NOT ('')),('agent_session_id',NEW."agent_session_id",NEW."agent_session_id" IS NOT ('')),('archived_at',NEW."archived_at",NEW."archived_at" IS NOT (0)),('archived_seq',NEW."archived_seq",NEW."archived_seq" IS NOT (0)),('cache_read_tokens',NEW."cache_read_tokens",NEW."cache_read_tokens" IS NOT (0)),('cache_write_tokens',NEW."cache_write_tokens",NEW."cache_write_tokens" IS NOT (0)),('closed_at',NEW."closed_at",NEW."closed_at" IS NOT (0)),('code_mode',NEW."code_mode",NEW."code_mode" IS NOT (0)),('conversation_state',NEW."conversation_state",NEW."conversation_state" IS NOT ('')),('conversation_truncated',NEW."conversation_truncated",NEW."conversation_truncated" IS NOT (0)),('cost_micros',NEW."cost_micros",NEW."cost_micros" IS NOT (-1)),('crew_link',NEW."crew_link",NEW."crew_link" IS NOT ('')),('definition_root',NEW."definition_root",NEW."definition_root" IS NOT ('')),('directory',NEW."directory",NEW."directory" IS NOT ('')),('ended_at',NEW."ended_at",NEW."ended_at" IS NOT (0)),('folder_id',NEW."folder_id",NEW."folder_id" IS NOT ('')),('git_identity',NEW."git_identity",NEW."git_identity" IS NOT (NULL)),('goal',NEW."goal",NEW."goal" IS NOT ('')),('harness',NEW."harness",NEW."harness" IS NOT ('')),('hidden',NEW."hidden",NEW."hidden" IS NOT (0)),('input_tokens',NEW."input_tokens",NEW."input_tokens" IS NOT (0)),('keep_native_subagents',NEW."keep_native_subagents",NEW."keep_native_subagents" IS NOT (0)),('last_event_at',NEW."last_event_at",NEW."last_event_at" IS NOT (0)),('last_seq',NEW."last_seq",NEW."last_seq" IS NOT (0)),('last_used',NEW."last_used",NEW."last_used" IS NOT (0)),('mode',NEW."mode",NEW."mode" IS NOT ('')),('model',NEW."model",NEW."model" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT ('')),('origin_id',NEW."origin_id",NEW."origin_id" IS NOT ('')),('output_tokens',NEW."output_tokens",NEW."output_tokens" IS NOT (0)),('owner_email',NEW."owner_email",NEW."owner_email" IS NOT ('')),('parent_id',NEW."parent_id",NEW."parent_id" IS NOT ('')),('project_key',NEW."project_key",NEW."project_key" IS NOT ('')),('project_origin',NEW."project_origin",NEW."project_origin" IS NOT ('')),('replace_shell',NEW."replace_shell",NEW."replace_shell" IS NOT (0)),('started_at',NEW."started_at",NEW."started_at" IS NOT (0)),('started_by',NEW."started_by",NEW."started_by" IS NOT ('')),('state',NEW."state",NEW."state" IS NOT ('')),('subagents',NEW."subagents",NEW."subagents" IS NOT ('')),('title',NEW."title",NEW."title" IS NOT ('')),('tools',NEW."tools",NEW."tools" IS NOT (0)),('transport',NEW."transport",NEW."transport" IS NOT ('')),('turns',NEW."turns",NEW."turns" IS NOT (0)),('waiting',NEW."waiting",NEW."waiting" IS NOT ('')),('wanted_config',NEW."wanted_config",NEW."wanted_config" IS NOT ('{}')),('worktree_of',NEW."worktree_of",NEW."worktree_of" IS NOT ('')),('node_id',NEW."node_id",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-49 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='sessions' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_sessions_update";
CREATE TRIGGER "sync_capture_sessions_update" AFTER update ON "sessions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."id" IS NEW."id" COLLATE BINARY AND (OLD."account_private" IS NOT NEW."account_private" OR OLD."agent_capabilities" IS NOT NEW."agent_capabilities" OR OLD."agent_session_id" IS NOT NEW."agent_session_id" OR OLD."archived_at" IS NOT NEW."archived_at" OR OLD."archived_seq" IS NOT NEW."archived_seq" OR OLD."cache_read_tokens" IS NOT NEW."cache_read_tokens" OR OLD."cache_write_tokens" IS NOT NEW."cache_write_tokens" OR OLD."closed_at" IS NOT NEW."closed_at" OR OLD."code_mode" IS NOT NEW."code_mode" OR OLD."conversation_state" IS NOT NEW."conversation_state" OR OLD."conversation_truncated" IS NOT NEW."conversation_truncated" OR OLD."cost_micros" IS NOT NEW."cost_micros" OR OLD."crew_link" IS NOT NEW."crew_link" OR OLD."definition_root" IS NOT NEW."definition_root" OR OLD."directory" IS NOT NEW."directory" OR OLD."ended_at" IS NOT NEW."ended_at" OR OLD."folder_id" IS NOT NEW."folder_id" OR OLD."git_identity" IS NOT NEW."git_identity" OR OLD."goal" IS NOT NEW."goal" OR OLD."harness" IS NOT NEW."harness" OR OLD."hidden" IS NOT NEW."hidden" OR OLD."input_tokens" IS NOT NEW."input_tokens" OR OLD."keep_native_subagents" IS NOT NEW."keep_native_subagents" OR OLD."last_event_at"/60000000000 IS NOT NEW."last_event_at"/60000000000 OR OLD."last_used" IS NOT NEW."last_used" OR OLD."mode" IS NOT NEW."mode" OR OLD."model" IS NOT NEW."model" OR OLD."name" IS NOT NEW."name" OR OLD."node_id" IS NOT NEW."node_id" OR OLD."origin_id" IS NOT NEW."origin_id" OR OLD."output_tokens" IS NOT NEW."output_tokens" OR OLD."owner_email" IS NOT NEW."owner_email" OR OLD."parent_id" IS NOT NEW."parent_id" OR OLD."project_key" IS NOT NEW."project_key" OR OLD."project_origin" IS NOT NEW."project_origin" OR OLD."replace_shell" IS NOT NEW."replace_shell" OR OLD."started_at" IS NOT NEW."started_at" OR OLD."started_by" IS NOT NEW."started_by" OR OLD."state" IS NOT NEW."state" OR OLD."subagents" IS NOT NEW."subagents" OR OLD."title" IS NOT NEW."title" OR OLD."tools" IS NOT NEW."tools" OR OLD."transport" IS NOT NEW."transport" OR OLD."turns" IS NOT NEW."turns" OR OLD."waiting" IS NOT NEW."waiting" OR OLD."wanted_config" IS NOT NEW."wanted_config" OR OLD."worktree_of" IS NOT NEW."worktree_of") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'sessions',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(NEW."id") AS BLOB) AND "column"='node_id'),0),'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('account_private',NEW."account_private",NEW."account_private" IS NOT OLD."account_private"),('agent_capabilities',NEW."agent_capabilities",NEW."agent_capabilities" IS NOT OLD."agent_capabilities"),('agent_session_id',NEW."agent_session_id",NEW."agent_session_id" IS NOT OLD."agent_session_id"),('archived_at',NEW."archived_at",NEW."archived_at" IS NOT OLD."archived_at"),('archived_seq',NEW."archived_seq",NEW."archived_seq" IS NOT OLD."archived_seq"),('cache_read_tokens',NEW."cache_read_tokens",NEW."cache_read_tokens" IS NOT OLD."cache_read_tokens"),('cache_write_tokens',NEW."cache_write_tokens",NEW."cache_write_tokens" IS NOT OLD."cache_write_tokens"),('closed_at',NEW."closed_at",NEW."closed_at" IS NOT OLD."closed_at"),('code_mode',NEW."code_mode",NEW."code_mode" IS NOT OLD."code_mode"),('conversation_state',NEW."conversation_state",NEW."conversation_state" IS NOT OLD."conversation_state"),('conversation_truncated',NEW."conversation_truncated",NEW."conversation_truncated" IS NOT OLD."conversation_truncated"),('cost_micros',NEW."cost_micros",NEW."cost_micros" IS NOT OLD."cost_micros"),('crew_link',NEW."crew_link",NEW."crew_link" IS NOT OLD."crew_link"),('definition_root',NEW."definition_root",NEW."definition_root" IS NOT OLD."definition_root"),('directory',NEW."directory",NEW."directory" IS NOT OLD."directory"),('ended_at',NEW."ended_at",NEW."ended_at" IS NOT OLD."ended_at"),('folder_id',NEW."folder_id",NEW."folder_id" IS NOT OLD."folder_id"),('git_identity',NEW."git_identity",NEW."git_identity" IS NOT OLD."git_identity"),('goal',NEW."goal",NEW."goal" IS NOT OLD."goal"),('harness',NEW."harness",NEW."harness" IS NOT OLD."harness"),('hidden',NEW."hidden",NEW."hidden" IS NOT OLD."hidden"),('input_tokens',NEW."input_tokens",NEW."input_tokens" IS NOT OLD."input_tokens"),('keep_native_subagents',NEW."keep_native_subagents",NEW."keep_native_subagents" IS NOT OLD."keep_native_subagents"),('last_event_at',NEW."last_event_at",NEW."last_event_at" IS NOT OLD."last_event_at" OR NEW."last_event_at"<>0 AND OLD.node_id IS (SELECT node_id FROM local_node WHERE id=1)),('last_seq',NEW."last_seq",NEW."last_seq" IS NOT OLD."last_seq" OR NEW."last_seq"<>0 AND OLD.node_id IS (SELECT node_id FROM local_node WHERE id=1)),('last_used',NEW."last_used",NEW."last_used" IS NOT OLD."last_used"),('mode',NEW."mode",NEW."mode" IS NOT OLD."mode"),('model',NEW."model",NEW."model" IS NOT OLD."model"),('name',NEW."name",NEW."name" IS NOT OLD."name"),('origin_id',NEW."origin_id",NEW."origin_id" IS NOT OLD."origin_id"),('output_tokens',NEW."output_tokens",NEW."output_tokens" IS NOT OLD."output_tokens"),('owner_email',NEW."owner_email",NEW."owner_email" IS NOT OLD."owner_email"),('parent_id',NEW."parent_id",NEW."parent_id" IS NOT OLD."parent_id"),('project_key',NEW."project_key",NEW."project_key" IS NOT OLD."project_key"),('project_origin',NEW."project_origin",NEW."project_origin" IS NOT OLD."project_origin"),('replace_shell',NEW."replace_shell",NEW."replace_shell" IS NOT OLD."replace_shell"),('started_at',NEW."started_at",NEW."started_at" IS NOT OLD."started_at"),('started_by',NEW."started_by",NEW."started_by" IS NOT OLD."started_by"),('state',NEW."state",NEW."state" IS NOT OLD."state"),('subagents',NEW."subagents",NEW."subagents" IS NOT OLD."subagents"),('title',NEW."title",NEW."title" IS NOT OLD."title"),('tools',NEW."tools",NEW."tools" IS NOT OLD."tools"),('transport',NEW."transport",NEW."transport" IS NOT OLD."transport"),('turns',NEW."turns",NEW."turns" IS NOT OLD."turns"),('waiting',NEW."waiting",NEW."waiting" IS NOT OLD."waiting"),('wanted_config',NEW."wanted_config",NEW."wanted_config" IS NOT OLD."wanted_config"),('worktree_of',NEW."worktree_of",NEW."worktree_of" IS NOT OLD."worktree_of"),('node_id',NEW."node_id",NEW."node_id" IS NOT OLD."node_id")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-48 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='sessions' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_sessions_delete";
CREATE TRIGGER "sync_capture_sessions_delete" AFTER delete ON "sessions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'sessions',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"='node_id'),0),'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='sessions' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_sessions_rekey";
CREATE TRIGGER "sync_capture_sessions_rekey" AFTER UPDATE OF id ON "sessions" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."id" IS NEW."id" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'sessions',CAST(json_array(OLD."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,coalesce((SELECT hlc FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"='node_id'),0),'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='sessions' AND l.pk=CAST(json_array(OLD."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='sessions' AND pk=CAST(json_array(OLD."id") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'sessions',CAST(json_array(NEW."id") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('account_private',NEW."account_private",NEW."account_private" IS NOT (0)),('agent_capabilities',NEW."agent_capabilities",NEW."agent_capabilities" IS NOT ('')),('agent_session_id',NEW."agent_session_id",NEW."agent_session_id" IS NOT ('')),('archived_at',NEW."archived_at",NEW."archived_at" IS NOT (0)),('archived_seq',NEW."archived_seq",NEW."archived_seq" IS NOT (0)),('cache_read_tokens',NEW."cache_read_tokens",NEW."cache_read_tokens" IS NOT (0)),('cache_write_tokens',NEW."cache_write_tokens",NEW."cache_write_tokens" IS NOT (0)),('closed_at',NEW."closed_at",NEW."closed_at" IS NOT (0)),('code_mode',NEW."code_mode",NEW."code_mode" IS NOT (0)),('conversation_state',NEW."conversation_state",NEW."conversation_state" IS NOT ('')),('conversation_truncated',NEW."conversation_truncated",NEW."conversation_truncated" IS NOT (0)),('cost_micros',NEW."cost_micros",NEW."cost_micros" IS NOT (-1)),('crew_link',NEW."crew_link",NEW."crew_link" IS NOT ('')),('definition_root',NEW."definition_root",NEW."definition_root" IS NOT ('')),('directory',NEW."directory",NEW."directory" IS NOT ('')),('ended_at',NEW."ended_at",NEW."ended_at" IS NOT (0)),('folder_id',NEW."folder_id",NEW."folder_id" IS NOT ('')),('git_identity',NEW."git_identity",NEW."git_identity" IS NOT (NULL)),('goal',NEW."goal",NEW."goal" IS NOT ('')),('harness',NEW."harness",NEW."harness" IS NOT ('')),('hidden',NEW."hidden",NEW."hidden" IS NOT (0)),('input_tokens',NEW."input_tokens",NEW."input_tokens" IS NOT (0)),('keep_native_subagents',NEW."keep_native_subagents",NEW."keep_native_subagents" IS NOT (0)),('last_event_at',NEW."last_event_at",NEW."last_event_at" IS NOT (0)),('last_seq',NEW."last_seq",NEW."last_seq" IS NOT (0)),('last_used',NEW."last_used",NEW."last_used" IS NOT (0)),('mode',NEW."mode",NEW."mode" IS NOT ('')),('model',NEW."model",NEW."model" IS NOT ('')),('name',NEW."name",NEW."name" IS NOT ('')),('origin_id',NEW."origin_id",NEW."origin_id" IS NOT ('')),('output_tokens',NEW."output_tokens",NEW."output_tokens" IS NOT (0)),('owner_email',NEW."owner_email",NEW."owner_email" IS NOT ('')),('parent_id',NEW."parent_id",NEW."parent_id" IS NOT ('')),('project_key',NEW."project_key",NEW."project_key" IS NOT ('')),('project_origin',NEW."project_origin",NEW."project_origin" IS NOT ('')),('replace_shell',NEW."replace_shell",NEW."replace_shell" IS NOT (0)),('started_at',NEW."started_at",NEW."started_at" IS NOT (0)),('started_by',NEW."started_by",NEW."started_by" IS NOT ('')),('state',NEW."state",NEW."state" IS NOT ('')),('subagents',NEW."subagents",NEW."subagents" IS NOT ('')),('title',NEW."title",NEW."title" IS NOT ('')),('tools',NEW."tools",NEW."tools" IS NOT (0)),('transport',NEW."transport",NEW."transport" IS NOT ('')),('turns',NEW."turns",NEW."turns" IS NOT (0)),('waiting',NEW."waiting",NEW."waiting" IS NOT ('')),('wanted_config',NEW."wanted_config",NEW."wanted_config" IS NOT ('{}')),('worktree_of',NEW."worktree_of",NEW."worktree_of" IS NOT ('')),('node_id',NEW."node_id",1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-49 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='sessions' AND l.pk=CAST(json_array(NEW."id") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_usage_hourly_insert";
CREATE TRIGGER "sync_capture_usage_hourly_insert" AFTER insert ON "usage_hourly" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'usage_hourly',CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."folder_id",NEW."model") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('agent_ms',NEW."agent_ms",NEW."agent_ms" IS NOT (0)),('cache_read_tokens',NEW."cache_read_tokens",NEW."cache_read_tokens" IS NOT (0)),('cache_write_tokens',NEW."cache_write_tokens",NEW."cache_write_tokens" IS NOT (0)),('cost_micros',NEW."cost_micros",NEW."cost_micros" IS NOT (0)),('input_tokens',NEW."input_tokens",NEW."input_tokens" IS NOT (0)),('output_tokens',NEW."output_tokens",NEW."output_tokens" IS NOT (0)),('sessions',NEW."sessions",NEW."sessions" IS NOT (0)),('turns',NEW."turns",NEW."turns" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-9 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='usage_hourly' AND l.pk=CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."folder_id",NEW."model") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_usage_hourly_update";
CREATE TRIGGER "sync_capture_usage_hourly_update" AFTER update ON "usage_hourly" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."hour" IS NEW."hour" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY AND OLD."folder_id" IS NEW."folder_id" COLLATE BINARY AND OLD."model" IS NEW."model" COLLATE BINARY AND (OLD."agent_ms" IS NOT NEW."agent_ms" OR OLD."cache_read_tokens" IS NOT NEW."cache_read_tokens" OR OLD."cache_write_tokens" IS NOT NEW."cache_write_tokens" OR OLD."cost_micros" IS NOT NEW."cost_micros" OR OLD."input_tokens" IS NOT NEW."input_tokens" OR OLD."output_tokens" IS NOT NEW."output_tokens" OR OLD."sessions" IS NOT NEW."sessions" OR OLD."turns" IS NOT NEW."turns") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'usage_hourly',CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."folder_id",NEW."model") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('agent_ms',NEW."agent_ms",NEW."agent_ms" IS NOT OLD."agent_ms"),('cache_read_tokens',NEW."cache_read_tokens",NEW."cache_read_tokens" IS NOT OLD."cache_read_tokens"),('cache_write_tokens',NEW."cache_write_tokens",NEW."cache_write_tokens" IS NOT OLD."cache_write_tokens"),('cost_micros',NEW."cost_micros",NEW."cost_micros" IS NOT OLD."cost_micros"),('input_tokens',NEW."input_tokens",NEW."input_tokens" IS NOT OLD."input_tokens"),('output_tokens',NEW."output_tokens",NEW."output_tokens" IS NOT OLD."output_tokens"),('sessions',NEW."sessions",NEW."sessions" IS NOT OLD."sessions"),('turns',NEW."turns",NEW."turns" IS NOT OLD."turns")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-8 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='usage_hourly' AND l.pk=CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."folder_id",NEW."model") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_usage_hourly_delete";
CREATE TRIGGER "sync_capture_usage_hourly_delete" AFTER delete ON "usage_hourly" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'usage_hourly',CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."folder_id",OLD."model") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='usage_hourly' AND l.pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."folder_id",OLD."model") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='usage_hourly' AND pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."folder_id",OLD."model") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_usage_hourly_rekey";
CREATE TRIGGER "sync_capture_usage_hourly_rekey" AFTER UPDATE ON "usage_hourly" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."hour" IS NEW."hour" COLLATE BINARY AND OLD."node_id" IS NEW."node_id" COLLATE BINARY AND OLD."harness" IS NEW."harness" COLLATE BINARY AND OLD."folder_id" IS NEW."folder_id" COLLATE BINARY AND OLD."model" IS NEW."model" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'usage_hourly',CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."folder_id",OLD."model") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),OLD.node_id,0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='usage_hourly' AND l.pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."folder_id",OLD."model") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='usage_hourly' AND pk=CAST(json_array(OLD."hour",OLD."node_id",OLD."harness",OLD."folder_id",OLD."model") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'usage_hourly',CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."folder_id",NEW."model") AS BLOB),col,val,stamp,CASE WHEN binding=NEW.node_id AND binding<>'' THEN binding ELSE (SELECT node_id FROM local_node WHERE id=1) END,NEW.node_id,0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('agent_ms',NEW."agent_ms",NEW."agent_ms" IS NOT (0)),('cache_read_tokens',NEW."cache_read_tokens",NEW."cache_read_tokens" IS NOT (0)),('cache_write_tokens',NEW."cache_write_tokens",NEW."cache_write_tokens" IS NOT (0)),('cost_micros',NEW."cost_micros",NEW."cost_micros" IS NOT (0)),('input_tokens',NEW."input_tokens",NEW."input_tokens" IS NOT (0)),('output_tokens',NEW."output_tokens",NEW."output_tokens" IS NOT (0)),('sessions',NEW."sessions",NEW."sessions" IS NOT (0)),('turns',NEW."turns",NEW."turns" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-9 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='usage_hourly' AND l.pk=CAST(json_array(NEW."hour",NEW."node_id",NEW."harness",NEW."folder_id",NEW."model") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_users_insert";
CREATE TRIGGER "sync_capture_users_insert" AFTER insert ON "users" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'users',CAST(json_array(NEW."email") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('disabled',NEW."disabled",NEW."disabled" IS NOT (0)),('incarnation',NEW."incarnation",NEW."incarnation" IS NOT ('')),('password_hash',NEW."password_hash",NEW."password_hash" IS NOT ('')),('role',NEW."role",NEW."role" IS NOT ('member')),('sessions_valid_after',NEW."sessions_valid_after",NEW."sessions_valid_after" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-7 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='users' AND l.pk=CAST(json_array(NEW."email") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_users_update";
CREATE TRIGGER "sync_capture_users_update" AFTER update ON "users" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND OLD."email" IS NEW."email" COLLATE BINARY AND (OLD."created_at" IS NOT NEW."created_at" OR OLD."disabled" IS NOT NEW."disabled" OR OLD."incarnation" IS NOT NEW."incarnation" OR OLD."password_hash" IS NOT NEW."password_hash" OR OLD."role" IS NOT NEW."role" OR OLD."sessions_valid_after" IS NOT NEW."sessions_valid_after") BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'users',CAST(json_array(NEW."email") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'update'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('created_at',NEW."created_at",NEW."created_at" IS NOT OLD."created_at"),('disabled',NEW."disabled",NEW."disabled" IS NOT OLD."disabled"),('incarnation',NEW."incarnation",NEW."incarnation" IS NOT OLD."incarnation"),('password_hash',NEW."password_hash",NEW."password_hash" IS NOT OLD."password_hash"),('role',NEW."role",NEW."role" IS NOT OLD."role"),('sessions_valid_after',NEW."sessions_valid_after",NEW."sessions_valid_after" IS NOT OLD."sessions_valid_after")) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-6 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='users' AND l.pk=CAST(json_array(NEW."email") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
DROP TRIGGER IF EXISTS "sync_capture_users_delete";
CREATE TRIGGER "sync_capture_users_delete" AFTER delete ON "users" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'users',CAST(json_array(OLD."email") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='users' AND l.pk=CAST(json_array(OLD."email") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='users' AND pk=CAST(json_array(OLD."email") AS BLOB) AND "column"<>'-1';
			END;
DROP TRIGGER IF EXISTS "sync_capture_users_rekey";
CREATE TRIGGER "sync_capture_users_rekey" AFTER UPDATE ON "users" WHEN (SELECT applying=0 FROM sync_meta WHERE id=1) AND NOT (OLD."email" IS NEW."email" COLLATE BINARY) BEGIN
				INSERT INTO sync_batches(origin,seq,token)
				SELECT site,coalesce((SELECT seq FROM peer_positions WHERE origin=site),0)+1,replica_batch()
				FROM sync_meta WHERE id=1 AND token IS NOT replica_batch();
				INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'users',CAST(json_array(OLD."email") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'delete'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-1',NULL,1)) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-1 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='users' AND l.pk=CAST(json_array(OLD."email") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	DELETE FROM field_clock WHERE "table"='users' AND pk=CAST(json_array(OLD."email") AS BLOB) AND "column"<>'-1';INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
		SELECT batch,'users',CAST(json_array(NEW."email") AS BLOB),col,val,stamp,(SELECT node_id FROM local_node WHERE id=1),'',0,'insert'
		FROM sync_meta CROSS JOIN (
		 WITH entries(col,val,changed) AS (VALUES ('-row',NULL,1),('created_at',NEW."created_at",NEW."created_at" IS NOT (0)),('disabled',NEW."disabled",NEW."disabled" IS NOT (0)),('incarnation',NEW."incarnation",NEW."incarnation" IS NOT ('')),('password_hash',NEW."password_hash",NEW."password_hash" IS NOT ('')),('role',NEW."role",NEW."role" IS NOT ('member')),('sessions_valid_after',NEW."sessions_valid_after",NEW."sessions_valid_after" IS NOT (0))) SELECT col,val FROM entries WHERE changed
		) WHERE id=1;
	INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
		SELECT l."table",l.pk,l."column",l.hlc,l.node,m.site,l.batch,0,l.op IN ('delete','prune')
		FROM sync_log l CROSS JOIN sync_meta m
		WHERE l.id>last_insert_rowid()-7 AND l.id<=last_insert_rowid() AND m.id=1
		 AND l.batch=m.batch AND l."table"='users' AND l.pk=CAST(json_array(NEW."email") AS BLOB)
		ON CONFLICT("table",pk,"column") DO UPDATE SET
			hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted
			WHERE excluded.hlc>=field_clock.hlc;
	
			END;
UPDATE users SET incarnation='legacy:'||hex(json_array(email,created_at))
			WHERE incarnation='' AND EXISTS(SELECT 1 FROM field_clock WHERE "table"='users' AND "column"='-row'
			 AND pk=CAST(json_array(users.email) AS BLOB));
			UPDATE field_clock AS incarnation SET (hlc,node)=(creation.hlc,creation.node)
			FROM field_clock AS creation
			WHERE incarnation."table"='users' AND incarnation."column"='incarnation'
			 AND creation."table"='users' AND creation."column"='-row' AND creation.pk=incarnation.pk;

DROP TRIGGER IF EXISTS crew_fts_insert;
DROP TRIGGER IF EXISTS crew_fts_update;
DROP TRIGGER IF EXISTS crew_fts_delete;
CREATE VIRTUAL TABLE crew_memory_fts USING fts5(id UNINDEXED, text, source_quote);
INSERT INTO crew_memory_fts(rowid,id,text,source_quote)
 SELECT rowid,id,text,source_quote FROM crew_memories WHERE json_extract(state,'$.status')='active';
CREATE TRIGGER crew_fts_insert AFTER INSERT ON crew_memories
 WHEN json_extract(NEW.state,'$.status')='active' BEGIN
 INSERT INTO crew_memory_fts(rowid,id,text,source_quote) VALUES(NEW.rowid,NEW.id,NEW.text,NEW.source_quote);
END;
CREATE TRIGGER crew_fts_update AFTER UPDATE OF state,text,source_quote ON crew_memories
 WHEN json_extract(OLD.state,'$.status')='active' OR json_extract(NEW.state,'$.status')='active' BEGIN
 DELETE FROM crew_memory_fts WHERE rowid=OLD.rowid;
 INSERT INTO crew_memory_fts(rowid,id,text,source_quote) SELECT NEW.rowid,NEW.id,NEW.text,NEW.source_quote
  WHERE json_extract(NEW.state,'$.status')='active';
END;
CREATE TRIGGER crew_fts_delete AFTER DELETE ON crew_memories
 WHEN json_extract(OLD.state,'$.status')='active' BEGIN
 DELETE FROM crew_memory_fts WHERE rowid=OLD.rowid;
END;;

DROP TRIGGER IF EXISTS crew_items_fts_insert;
DROP TRIGGER IF EXISTS crew_items_fts_delete;
CREATE VIRTUAL TABLE crew_items_fts USING fts5(text);
INSERT INTO crew_items_fts(rowid,text) SELECT rowid,json_extract(body,'$.text') FROM crew_items
 WHERE kind='message' AND json_valid(body) AND json_type(body,'$.text')='text';
CREATE TRIGGER crew_items_fts_insert AFTER INSERT ON crew_items
 WHEN NEW.kind='message' AND json_valid(NEW.body) AND json_type(NEW.body,'$.text')='text' BEGIN
 INSERT INTO crew_items_fts(rowid,text) VALUES(NEW.rowid,json_extract(NEW.body,'$.text'));
END;
CREATE TRIGGER crew_items_fts_delete AFTER DELETE ON crew_items
 WHEN OLD.kind='message' BEGIN
 DELETE FROM crew_items_fts WHERE rowid=OLD.rowid;
END;;
