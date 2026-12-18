-- The source gateway owns the pending post and keeps its receipt for chat retries.
CREATE TABLE crew_tell_posts (
    op_id TEXT PRIMARY KEY,
    chat_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    text TEXT NOT NULL,
    seq INTEGER NOT NULL DEFAULT 0,
    failure INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX crew_tell_posts_pending ON crew_tell_posts (op_id) WHERE seq=0 AND failure=0;
