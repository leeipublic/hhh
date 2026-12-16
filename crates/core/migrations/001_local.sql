-- A database belongs to exactly one approved root.
CREATE TABLE roots (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    path BLOB NOT NULL,
    epoch INTEGER NOT NULL DEFAULT 0 CHECK (epoch >= 0)
) STRICT;

-- The newest version for each keyed path is its head. A null predecessor
-- begins a separate lineage, even on a path that was used previously.
CREATE TABLE versions (
    id INTEGER PRIMARY KEY,
    path_key BLOB NOT NULL CHECK (length(path_key) = 32),
    previous INTEGER REFERENCES versions(id) CHECK (previous < id),
    payload BLOB NOT NULL
) STRICT;
CREATE INDEX by_path ON versions (path_key, id DESC);

CREATE TABLE comparison_cache (
    version INTEGER PRIMARY KEY REFERENCES versions(id) ON DELETE CASCADE,
    tokens BLOB NOT NULL
) STRICT;

PRAGMA user_version = 1;
