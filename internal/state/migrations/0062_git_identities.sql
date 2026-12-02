CREATE TABLE git_identities (
    id TEXT NOT NULL PRIMARY KEY,
    account TEXT NOT NULL DEFAULT '',
    label TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL DEFAULT '',
    email TEXT NOT NULL DEFAULT '',
    created_node TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL DEFAULT 0,
    secret TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX git_identities_account ON git_identities(account, created_at, id);

CREATE TABLE git_identity_bindings (
    account TEXT NOT NULL,
    scope TEXT NOT NULL,
    target TEXT NOT NULL,
    node_id TEXT NOT NULL,
    identity_id TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (account, scope, target, node_id)
);

CREATE TABLE git_identity_defaults (
    account TEXT NOT NULL PRIMARY KEY,
    identity_id TEXT NOT NULL DEFAULT ''
);

ALTER TABLE sessions ADD COLUMN git_identity TEXT;

-- Local idempotency records, so retrying an older restart cannot roll back a newer override.
CREATE TABLE session_git_identity_restarts (
    session_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    identity_id TEXT NOT NULL,
    PRIMARY KEY (session_id, operation_id)
);
