-- Clone-only rehearsal. Run inside the exclusive migration transaction.
CREATE TABLE tracking_meta (
 root INTEGER PRIMARY KEY REFERENCES roots(id) CHECK(root=1),
 project_id BLOB UNIQUE NOT NULL CHECK(length(project_id)=16),
 next_seq INTEGER NOT NULL CHECK(next_seq>0), next_version INTEGER NOT NULL CHECK(next_version>0),
 revision INTEGER NOT NULL CHECK(revision>=0),
 backfill_cursor INTEGER NOT NULL DEFAULT 0 CHECK(backfill_cursor>=0)
) STRICT;
CREATE TABLE logical_files (
 logical_file_id BLOB PRIMARY KEY CHECK(length(logical_file_id)=16), head INTEGER REFERENCES versions(id),
 revision INTEGER NOT NULL, state TEXT NOT NULL, payload BLOB NOT NULL
) STRICT;
CREATE TABLE tracking_events (
 seq INTEGER PRIMARY KEY, epoch INTEGER NOT NULL, path_key BLOB CHECK(path_key IS NULL OR length(path_key)=32),
 generation INTEGER NOT NULL, kind TEXT NOT NULL, payload BLOB NOT NULL
) STRICT;
CREATE INDEX event_path ON tracking_events(path_key,epoch,generation,seq);
CREATE TABLE path_history (
 path_key BLOB NOT NULL CHECK(length(path_key)=32), from_seq INTEGER NOT NULL REFERENCES tracking_events(seq),
 to_seq INTEGER REFERENCES tracking_events(seq), logical_file_id BLOB REFERENCES logical_files,
 kind TEXT NOT NULL, payload BLOB NOT NULL, PRIMARY KEY(path_key,from_seq),
 CHECK(to_seq IS NULL OR to_seq>from_seq)
) STRICT;
CREATE UNIQUE INDEX open_path ON path_history(path_key) WHERE to_seq IS NULL;
CREATE INDEX file_path ON path_history(logical_file_id,from_seq);
CREATE TABLE analysis_jobs (
 seq INTEGER PRIMARY KEY REFERENCES tracking_events(seq), epoch INTEGER NOT NULL,
 path_key BLOB NOT NULL CHECK(length(path_key)=32), generation INTEGER NOT NULL, expected_head INTEGER REFERENCES versions(id),
 state TEXT NOT NULL, due_ms INTEGER NOT NULL, attempts INTEGER NOT NULL CHECK(attempts BETWEEN 0 AND 5), payload BLOB NOT NULL,
 UNIQUE(epoch,path_key,generation)
) STRICT;
CREATE INDEX ready_jobs ON analysis_jobs(state,due_ms,seq);
CREATE TABLE version_files (
 version INTEGER PRIMARY KEY REFERENCES versions(id), logical_file_id BLOB NOT NULL REFERENCES logical_files,
 seq INTEGER UNIQUE REFERENCES tracking_events(seq)
) STRICT;
CREATE INDEX file_versions ON version_files(logical_file_id,version DESC);
CREATE TABLE lineage_edges (
 id INTEGER PRIMARY KEY, child INTEGER NOT NULL REFERENCES versions(id),
 parent INTEGER NOT NULL REFERENCES versions(id), relation TEXT NOT NULL,
 status TEXT NOT NULL, proof BLOB NOT NULL, CHECK(child<>parent)
) STRICT;
CREATE UNIQUE INDEX one_parent ON lineage_edges(child)
 WHERE status='confirmed' AND relation='previous';
CREATE INDEX downstream ON lineage_edges(parent,status);
CREATE TABLE corrections (
 id INTEGER PRIMARY KEY, version INTEGER NOT NULL REFERENCES versions(id),
 prior INTEGER REFERENCES corrections(id), payload BLOB NOT NULL, CHECK(prior<id)
) STRICT;
CREATE INDEX current_correction ON corrections(version,id DESC);
CREATE TABLE analyses (
 version INTEGER NOT NULL REFERENCES versions(id), rule TEXT NOT NULL, revision INTEGER NOT NULL,
 state TEXT NOT NULL, payload BLOB NOT NULL, PRIMARY KEY(version,rule,revision)
) STRICT;
CREATE TABLE history_evidence (
 version INTEGER PRIMARY KEY REFERENCES versions(id), payload BLOB NOT NULL
) STRICT;
CREATE TABLE asset_refs (
 version INTEGER NOT NULL REFERENCES versions(id), ordinal INTEGER NOT NULL,
 target BLOB REFERENCES logical_files, proof BLOB NOT NULL, PRIMARY KEY(version,ordinal)
) STRICT;
CREATE INDEX asset_uses ON asset_refs(target,version);
CREATE TABLE scan_checkpoints (
 epoch INTEGER PRIMARY KEY, committed_seq INTEGER NOT NULL, payload BLOB NOT NULL
) STRICT;
CREATE TABLE activity_spans (
 id BLOB PRIMARY KEY, logical_file_id BLOB REFERENCES logical_files, payload BLOB NOT NULL
) STRICT;
CREATE TABLE work_sessions (
 id BLOB PRIMARY KEY, policy TEXT NOT NULL, revision INTEGER NOT NULL, payload BLOB NOT NULL
) STRICT;
CREATE TABLE session_members (
 session_id BLOB NOT NULL REFERENCES work_sessions ON DELETE CASCADE,
 ordinal INTEGER NOT NULL, span BLOB REFERENCES activity_spans,
 version INTEGER REFERENCES versions(id), PRIMARY KEY(session_id,ordinal),
 CHECK((span IS NULL)<>(version IS NULL))
) STRICT;

PRAGMA user_version = 2;

-- Authenticated source snapshot and resumable prefix, never a destination path.
CREATE TABLE migration_origin (
 root INTEGER PRIMARY KEY REFERENCES roots(id) CHECK(root=1),
 proof BLOB NOT NULL,
 forward_only INTEGER NOT NULL DEFAULT 0 CHECK(forward_only IN (0,1))
) STRICT;
-- Backfill alone advances the cursor. An independent queue/rebind revision
-- closes rollback even if all subsequent work is cancelled.
CREATE TRIGGER migration_revision AFTER UPDATE ON tracking_meta
 WHEN NEW.backfill_cursor=OLD.backfill_cursor AND NEW.revision<>OLD.revision
 BEGIN UPDATE migration_origin SET forward_only=1; END;
CREATE TRIGGER migration_no_rewind BEFORE UPDATE OF forward_only ON migration_origin
 WHEN OLD.forward_only=1 AND NEW.forward_only=0
 BEGIN SELECT RAISE(ABORT,'forward_only'); END;

-- Keep a separate one-way record, including writes later cancelled or
-- deleted. Replacing the origin row must never re-enable rollback.
CREATE TABLE migration_writes (
 root INTEGER PRIMARY KEY CHECK(root=1)
) STRICT;
CREATE TRIGGER migration_first_write AFTER UPDATE OF forward_only ON migration_origin
 WHEN NEW.forward_only=1 AND NOT EXISTS(SELECT 1 FROM migration_writes)
 BEGIN INSERT INTO migration_writes(root) VALUES(1); END;
CREATE TRIGGER migration_keep_write BEFORE DELETE ON migration_writes
 BEGIN SELECT RAISE(ABORT,'forward_only'); END;
