-- Replication applies one column at a time. Defaults admit incomplete
-- intra-transaction rows; the store validates complete records before writing.
CREATE TABLE crew_authority (
    id INTEGER PRIMARY KEY CHECK(id=1),
    state TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE crew_agents (
    id TEXT PRIMARY KEY NOT NULL,
    account TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT 0,
    spec TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX crew_agents_account ON crew_agents(account, created_at, id);
CREATE TABLE crew_threads (
    id TEXT PRIMARY KEY NOT NULL,
    account TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT 0,
    spec TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX crew_threads_account ON crew_threads(account, created_at, id);
CREATE TABLE crew_members (
    thread_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    account TEXT NOT NULL DEFAULT '',
    spec TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY(thread_id,agent_id)
);
CREATE TABLE crew_items (
    thread_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    id TEXT NOT NULL DEFAULT '',
    account TEXT NOT NULL DEFAULT '',
    at INTEGER NOT NULL DEFAULT 0,
    author_kind TEXT NOT NULL DEFAULT '',
    author_id TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT 'null',
    targets TEXT NOT NULL DEFAULT '[]',
    reply_to INTEGER NOT NULL DEFAULT 0,
    op_id TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(thread_id,seq)
);
CREATE UNIQUE INDEX crew_item_id ON crew_items(id) WHERE id<>'';
CREATE UNIQUE INDEX crew_item_op ON crew_items(thread_id,op_id) WHERE op_id<>'';
CREATE TABLE crew_turns (
    id TEXT PRIMARY KEY NOT NULL,
    account TEXT NOT NULL DEFAULT '',
    thread_id TEXT NOT NULL DEFAULT '',
    agent_id TEXT NOT NULL DEFAULT '',
    trigger_seq INTEGER NOT NULL DEFAULT 0,
    chain_root TEXT NOT NULL DEFAULT '',
    chain_depth INTEGER NOT NULL DEFAULT 0,
    execution TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX crew_turns_queue ON crew_turns(account,thread_id,trigger_seq,id);
CREATE INDEX crew_turns_budget ON crew_turns(account,agent_id,json_extract(execution,'$.started_at'));
CREATE INDEX crew_live_turn ON crew_turns(thread_id)
 WHERE thread_id<>'' AND json_extract(execution,'$.status') IN ('running','needs_you');
CREATE TABLE crew_memories (
    id TEXT PRIMARY KEY NOT NULL,
    account TEXT NOT NULL DEFAULT '',
    scope TEXT NOT NULL DEFAULT '',
    scope_id TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL DEFAULT '',
    text TEXT NOT NULL DEFAULT '',
    stated INTEGER NOT NULL DEFAULT 0,
    supersedes TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    source_thread TEXT NOT NULL DEFAULT '',
    source_seq INTEGER NOT NULL DEFAULT 0,
    source_quote TEXT NOT NULL DEFAULT '',
    valid_from INTEGER NOT NULL DEFAULT 0,
    recorded_at INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX crew_memories_scope ON crew_memories(account,scope,scope_id,recorded_at,id);
CREATE INDEX crew_memories_successor ON crew_memories(account,supersedes);
CREATE TABLE crew_memory_use (
    id TEXT PRIMARY KEY NOT NULL,
    uses INTEGER NOT NULL DEFAULT 0,
    last_used INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE crew_wakes (
    id TEXT PRIMARY KEY NOT NULL,
    account TEXT NOT NULL DEFAULT '',
    agent_id TEXT NOT NULL DEFAULT '',
    thread_id TEXT NOT NULL DEFAULT '',
    spec TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX crew_wakes_due ON crew_wakes(account,json_extract(spec,'$.next_due'))
 WHERE json_extract(spec,'$.enabled')=1;
CREATE TABLE crew_wake_runs (
    wake_id TEXT NOT NULL,
    slot TEXT NOT NULL,
    account TEXT NOT NULL DEFAULT '',
    PRIMARY KEY(wake_id,slot)
);

-- Let the established Main activate at its existing epoch after upgrading.
CREATE TABLE crew_bootstrap (epoch INTEGER PRIMARY KEY);
INSERT INTO crew_bootstrap(epoch)
 SELECT CAST(value AS INTEGER) FROM mesh_settings WHERE key='main_epoch'
 AND (SELECT value FROM mesh_settings WHERE key='main_node')=(SELECT node_id FROM local_node WHERE id=1);
