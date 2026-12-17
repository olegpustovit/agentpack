PRAGMA busy_timeout(5000);
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;

CREATE TABLE IF NOT EXISTS events (
 id INTEGER PRIMARY KEY, ts INTEGER NOT NULL, duration_us INTEGER NOT NULL,
 trace_id BLOB NOT NULL, span_id BLOB NOT NULL, node_id TEXT NOT NULL, proc TEXT NOT NULL,
 kind TEXT NOT NULL, name TEXT NOT NULL, level TEXT NOT NULL, status INTEGER NOT NULL,
 error_trace INTEGER NOT NULL DEFAULT 0,
 session_id TEXT, user TEXT NOT NULL, fingerprint TEXT, stack BLOB, attrs BLOB NOT NULL,
 UNIQUE(trace_id, span_id, node_id)
);
CREATE TABLE IF NOT EXISTS stacks (hash BLOB PRIMARY KEY, text TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS events_ts ON events(ts);
CREATE INDEX IF NOT EXISTS events_trace ON events(trace_id);
CREATE INDEX IF NOT EXISTS events_fingerprint ON events(fingerprint) WHERE fingerprint IS NOT NULL;
CREATE INDEX IF NOT EXISTS events_session ON events(session_id) WHERE session_id IS NOT NULL;
