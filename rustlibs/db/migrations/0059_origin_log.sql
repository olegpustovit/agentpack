CREATE TABLE sync_meta (
    id INTEGER PRIMARY KEY CHECK(id=1),
    site BLOB NOT NULL,
    hlc INTEGER NOT NULL DEFAULT 1,
    applying INTEGER NOT NULL DEFAULT 0,
    prune INTEGER NOT NULL DEFAULT 0,
    token TEXT,
    batch INTEGER NOT NULL DEFAULT 0,
    stamp INTEGER NOT NULL DEFAULT 1,
    binding TEXT NOT NULL DEFAULT ''
);
CREATE TABLE sync_batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    origin BLOB NOT NULL,
    seq INTEGER NOT NULL,
    token TEXT UNIQUE,
    UNIQUE (origin, seq)
);
CREATE TABLE peer_positions (
    origin BLOB PRIMARY KEY NOT NULL,
    seq INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE sync_peer_acks (
    peer TEXT NOT NULL,
    origin BLOB NOT NULL,
    seq INTEGER NOT NULL,
    PRIMARY KEY (peer, origin)
) WITHOUT ROWID;
CREATE TABLE field_clock (
    "table" TEXT NOT NULL,
    pk BLOB NOT NULL,
    "column" TEXT NOT NULL,
    hlc INTEGER NOT NULL,
    node TEXT NOT NULL,
    origin BLOB NOT NULL,
    version INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY ("table", pk, "column")
) WITHOUT ROWID;
-- Event bodies are single-writer, with one stamp per key.
CREATE TABLE event_clock (
    pk BLOB PRIMARY KEY NOT NULL,
    hlc INTEGER NOT NULL,
    node TEXT NOT NULL,
    origin BLOB NOT NULL,
    version INTEGER NOT NULL,
    visibility INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE sync_log (
    id INTEGER PRIMARY KEY,
    batch INTEGER NOT NULL,
    "table" TEXT NOT NULL,
    pk BLOB NOT NULL,
    "column" TEXT NOT NULL,
    value,
    hlc INTEGER NOT NULL,
    node TEXT NOT NULL,
    owner TEXT NOT NULL DEFAULT '',
    owner_hlc INTEGER NOT NULL DEFAULT 0,
    op TEXT NOT NULL
);
CREATE INDEX sync_log_batch ON sync_log(batch);
CREATE INDEX sync_log_deletes ON sync_log("table",pk,hlc) WHERE op IN ('delete','seed_delete');
CREATE TABLE sync_table_versions (
    "table" TEXT PRIMARY KEY NOT NULL,
    version INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE sync_source_cursors (site BLOB PRIMARY KEY NOT NULL, seq INTEGER NOT NULL) WITHOUT ROWID;
CREATE INDEX field_clock_deleted ON field_clock(origin,version) WHERE deleted AND "column"='-1';
CREATE INDEX event_clock_deleted ON event_clock(origin,version) WHERE deleted;
CREATE INDEX sync_log_event_keys ON sync_log(pk) WHERE "table"='conversation_events';
CREATE INDEX sync_log_archive_edit_keys ON sync_log(pk) WHERE "table"='archive_edits';
CREATE TABLE sync_replayed (
    batch INTEGER NOT NULL,
    "table" TEXT NOT NULL,
    "column" TEXT NOT NULL,
    PRIMARY KEY (batch, "table", "column")
) WITHOUT ROWID;
