CREATE TABLE project_app_configs (
    project_key TEXT PRIMARY KEY NOT NULL,
    spec TEXT NOT NULL
);

CREATE TABLE project_app_secret_bindings (
    project_key TEXT NOT NULL,
    account_id TEXT NOT NULL,
    name TEXT NOT NULL,
    credential_id TEXT NOT NULL,
    PRIMARY KEY (project_key, account_id, name)
);

CREATE TABLE app_instances (
    node_id TEXT NOT NULL,
    directory TEXT NOT NULL,
    name TEXT NOT NULL,
    project_key TEXT NOT NULL,
    run_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    state TEXT NOT NULL,
    port INTEGER NOT NULL,
    url_path TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    ended_at INTEGER NOT NULL DEFAULT 0,
    exit_code INTEGER,
    error_code TEXT NOT NULL DEFAULT '',
    trace_id TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (node_id, directory, name)
);
CREATE INDEX app_instances_project ON app_instances(project_key, node_id, account_id);

CREATE TABLE app_start_requests (
    directory TEXT NOT NULL,
    name TEXT NOT NULL,
    run_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    restart INTEGER NOT NULL,
    PRIMARY KEY (directory, name)
);
