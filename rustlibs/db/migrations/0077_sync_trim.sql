-- Local: when each peer last asked for changes, how far each origin's log is trimmed,
-- and one database size a day for `ap gateway storage`.
CREATE TABLE sync_peer_seen (peer TEXT PRIMARY KEY NOT NULL, at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE sync_trim (origin BLOB PRIMARY KEY NOT NULL, seq INTEGER NOT NULL, since INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE storage_samples (day INTEGER PRIMARY KEY NOT NULL, bytes INTEGER NOT NULL);
