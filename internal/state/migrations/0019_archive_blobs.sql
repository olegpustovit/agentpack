CREATE TABLE archive_blobs (
    session_id TEXT NOT NULL,
    sha TEXT NOT NULL,
    PRIMARY KEY (session_id, sha)
);

CREATE TABLE archive_cleanup (
    session_id TEXT NOT NULL PRIMARY KEY,
    archived_seq INTEGER NOT NULL
);
