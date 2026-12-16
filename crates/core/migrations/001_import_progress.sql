-- Disposable folder checkpoints. No plaintext path, identity, date or digest.
CREATE TABLE IF NOT EXISTS import_run (
    id INTEGER PRIMARY KEY CHECK(id=1),
    manifest BLOB NOT NULL CHECK(length(manifest)=32),
    owner BLOB NOT NULL CHECK(length(owner)=16)
) STRICT;
CREATE TABLE IF NOT EXISTS import_progress (
    ordinal INTEGER PRIMARY KEY CHECK(ordinal>=0),
    payload BLOB NOT NULL CHECK(length(payload)<=4096)
) STRICT;
