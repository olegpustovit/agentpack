-- Local interface-use counters for browsers signed in here. Not replicated: nothing a peer needs,
-- and leaving them local avoids a mesh schema change. Pruned hourly after 180 days.
CREATE TABLE ui_usage (
    day TEXT NOT NULL,
    id TEXT NOT NULL,
    route TEXT NOT NULL,
    device TEXT NOT NULL,
    n INTEGER NOT NULL,
    PRIMARY KEY (day, id, route, device)
) WITHOUT ROWID;
