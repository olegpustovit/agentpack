CREATE INDEX sessions_list_ended_parent ON sessions(parent_id)
WHERE hidden=0 AND ended_at>0 AND transport='acp' AND parent_id<>'';

CREATE INDEX sessions_list_ended_origin ON sessions(origin_id)
WHERE hidden=0 AND ended_at>0 AND transport='acp' AND parent_id='' AND origin_id<>'';
