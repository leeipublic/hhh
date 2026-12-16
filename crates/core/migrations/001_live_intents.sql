-- Additive v1 extension. It never changes the observed versions or approval store.
-- A previous application can ignore the table; a current owner always rechecks
-- the grant and the latest head before using a ticket from another epoch.
CREATE TABLE IF NOT EXISTS live_intents (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    epoch INTEGER NOT NULL CHECK(epoch>0),
    path_key BLOB NOT NULL UNIQUE CHECK(length(path_key)=32),
    expected_head INTEGER REFERENCES versions(id),
    payload BLOB NOT NULL CHECK(length(payload)<=16412)
) STRICT;

-- Keep the original v1 ticket readable during rollback. The extension binds
-- claim and retry state to the ticket's sequence, epoch, path and head.
CREATE TABLE IF NOT EXISTS live_job_state (
    seq INTEGER PRIMARY KEY REFERENCES live_intents(seq) ON DELETE CASCADE,
    payload BLOB NOT NULL CHECK(length(payload)=30)
) STRICT;
-- Also clean up when older writers have foreign_keys disabled.
CREATE TRIGGER IF NOT EXISTS clean_live_job AFTER DELETE ON live_intents
BEGIN DELETE FROM live_job_state WHERE seq=OLD.seq; END;

CREATE TABLE IF NOT EXISTS live_scan_state (
    root INTEGER PRIMARY KEY CHECK(root=1),
    epoch INTEGER NOT NULL CHECK(epoch>0),
    payload BLOB NOT NULL CHECK(length(payload)=29)
) STRICT;

-- One completed root inventory, retained while a new scan is in progress.
-- AUTOINCREMENT survives deletion of the row and rejects stale row replay.
CREATE TABLE IF NOT EXISTS live_scan_checkpoint (
    generation INTEGER PRIMARY KEY AUTOINCREMENT,
    root INTEGER NOT NULL UNIQUE CHECK(root=1),
    epoch INTEGER NOT NULL CHECK(epoch>0),
    intent_seq INTEGER NOT NULL CHECK(intent_seq>=0),
    version_id INTEGER NOT NULL CHECK(version_id>=0),
    location_seq INTEGER NOT NULL CHECK(location_seq>=0),
    proof BLOB NOT NULL CHECK(length(proof)=28)
) STRICT;
