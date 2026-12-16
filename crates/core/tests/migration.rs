//! Only the encrypted synthetic project is copied. Desktop approval bytes live
//! in a separate database and are never an input to migration.
use hhh_core::store::{Commit, Store, migration};
use rusqlite::Connection;
use std::{fs, path::Path};

const KEY: [u8; 32] = [17; 32];

fn fixture(source: &Path) -> Store {
    let mut store = Store::open(source, source.parent().unwrap(), KEY).unwrap();
    let epoch = store.begin_epoch().unwrap();
    for (hash, previous) in [
        ("a", None),
        ("b", Some(1)),
        ("b", None),
        ("a", Some(3)),
        ("a", Some(4)),
    ] {
        store
            .commit(Commit {
                epoch,
                previous,
                relative: "private-source.docx",
                identity: "private-file",
                hash,
                record: &serde_json::json!({"state":"private-observation"}),
                tokens: Some(&[[0x4f; 32]]),
            })
            .unwrap();
    }
    store
}

#[test]
fn never_promote_or_overwrite_a_v1_database() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("history");
    let copy = dir.path().join("copy");
    let store = fixture(&source);
    assert!(migration::prepare_copy(&source, &copy, KEY).is_err());
    assert!(!copy.exists());
    drop(store);
    assert!(migration::prepare_copy(&source, &copy, [0; 32]).is_err());
    assert!(!copy.exists());
    assert!(migration::backfill(&source, KEY, 1).is_err());
    assert!(migration::prepare_copy(&source, &source, KEY).is_err());
    assert_eq!(
        Store::open(&source, dir.path(), KEY)
            .unwrap()
            .rows()
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn resume_uses_authenticated_predecessors_not_paths_or_matching_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("history");
    let copy = dir.path().join("copy");
    let rows = fixture(&source).rows().unwrap();
    let approval = dir.path().join("outbox.sqlite");
    let outbox = Connection::open(&approval).unwrap();
    outbox.execute_batch("CREATE TABLE outbox(id TEXT PRIMARY KEY,payload BLOB NOT NULL) STRICT;INSERT INTO outbox VALUES('a',x'000a0dff');").unwrap();
    drop(outbox);
    let approved = fs::read(&approval).unwrap();
    let before = fs::read(&source).unwrap();
    migration::prepare_copy(&source, &copy, KEY).unwrap();
    assert_eq!(Store::open(&copy, dir.path(), KEY).err(), Some("schema"));
    assert_eq!(migration::read_rows(&copy, KEY).unwrap(), rows);
    assert!(migration::backfill(&copy, KEY, 0).is_err());
    assert!(migration::backfill(&copy, [1; 32], 1).is_err());
    assert_eq!(migration::backfill(&copy, KEY, 1), Ok(1));
    assert_eq!(migration::backfill(&copy, KEY, 2), Ok(2));
    assert_eq!(migration::backfill(&copy, KEY, 10), Ok(1));
    assert_eq!(migration::backfill(&copy, KEY, 10), Ok(0));
    assert_eq!(migration::read_rows(&copy, KEY).unwrap(), rows);
    assert_eq!(migration::read_rows(&source, KEY).unwrap(), rows);
    assert_eq!(fs::read(&approval).unwrap(), approved);
    assert_eq!(fs::read(&source).unwrap(), before);
    let db = Connection::open(&copy).unwrap();
    db.execute("ATTACH DATABASE ? AS old", [source.to_str().unwrap()])
        .unwrap();
    for name in [
        "roots",
        "versions",
        "bindings",
        "local_edits",
        "comparison_cache",
    ] {
        for (a, b) in [("main", "old"), ("old", "main")] {
            let query = format!(
                "SELECT count(*) FROM (SELECT * FROM {a}.{name}
                                 EXCEPT SELECT * FROM {b}.{name})"
            );
            let n: i64 = db.query_row(&query, [], |r| r.get(0)).unwrap();
            assert_eq!(n, 0);
        }
    }
    let query = "SELECT head FROM version_files
                JOIN logical_files USING(logical_file_id) ORDER BY version";
    let heads: Vec<i64> = db
        .prepare(query)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(heads, [2, 2, 4, 4]);
    assert_eq!(
        db.query_row("SELECT next_version FROM tracking_meta", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        5
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert!(
        !db.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
    for file in fs::read_dir(dir.path()).unwrap() {
        assert!(
            !fs::read(file.unwrap().path())
                .unwrap()
                .windows(8)
                .any(|s| s == b"private-")
        );
    }
}

#[test]
fn invalid_ciphertext_never_advances_the_batch_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let copy = dir.path().join("copy");
    drop(fixture(&source));
    migration::prepare_copy(&source, &copy, KEY).unwrap();
    Connection::open(&copy)
        .unwrap()
        .execute("UPDATE versions SET payload=zeroblob(32) WHERE id=2", [])
        .unwrap();
    assert_eq!(migration::backfill(&copy, KEY, 3), Err("decrypt"));
    let db = Connection::open(&copy).unwrap();
    for query in [
        "SELECT backfill_cursor FROM tracking_meta",
        "SELECT count(*) FROM version_files",
        "SELECT count(*) FROM logical_files",
    ] {
        assert_eq!(db.query_row(query, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}

#[test]
fn interrupted_copy_resumes_from_the_last_committed_batch() {
    const CHILD: &str = "HHH_SYNTHETIC_MIGRATION_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let db = Connection::open_with_flags(
            "fixture.sqlite",
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        db.execute_batch("BEGIN IMMEDIATE; UPDATE tracking_meta SET backfill_cursor=4; DELETE FROM version_files; PRAGMA cache_size=1;").unwrap();
        db.cache_flush().unwrap();
        // Exit before SQLite can close the handle or roll back the transaction.
        std::process::exit(42);
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let copy = dir.path().join("fixture.sqlite");
    drop(fixture(&source));
    migration::prepare_copy(&source, &copy, KEY).unwrap();
    assert_eq!(migration::backfill(&copy, KEY, 2), Ok(2));
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "interrupted_copy_resumes_from_the_last_committed_batch",
        ])
        .current_dir(dir.path())
        .env(CHILD, "1")
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(42));
    assert_eq!(migration::backfill(&copy, KEY, 10), Ok(2));
    assert_eq!(migration::backfill(&copy, KEY, 10), Ok(0));
}

#[test]
fn staged_upgrade_and_independent_restore_keep_the_v1_writer_available() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("history");
    let backup = dir.path().join("backup");
    let restored = dir.path().join("restored");
    let staged = dir.path().join("staged");
    let rows = fixture(&source).rows().unwrap();
    migration::backup_v1(&source, &backup, KEY).unwrap();
    assert!(migration::backup_v1(&source, &backup, KEY).is_err());
    migration::backup_v1(&backup, &restored, KEY).unwrap();
    let mut writer = Store::open(&restored, dir.path(), KEY).unwrap();
    assert_eq!(writer.rows().unwrap(), rows);
    writer.begin_epoch().unwrap();
    let status = migration::stage_upgrade(&source, &staged, KEY, 2).unwrap();
    assert_eq!(
        (status.mapped, status.total, status.complete),
        (2, 4, false)
    );
    assert_eq!(migration::upgrade_status(&staged, KEY).unwrap(), status);
    assert!(migration::resume_upgrade(&staged, [0; 32], 2).is_err());
    let status = migration::resume_upgrade(&staged, KEY, 2).unwrap();
    assert_eq!((status.mapped, status.total, status.complete), (4, 4, true));
    assert_eq!(migration::resume_upgrade(&staged, KEY, 2).unwrap(), status);
    assert_eq!(migration::read_rows(&staged, KEY).unwrap(), rows);
    assert_eq!(
        Store::open(&source, dir.path(), KEY)
            .unwrap()
            .rows()
            .unwrap(),
        rows
    );
    Connection::open(&staged)
        .unwrap()
        .execute("DELETE FROM version_files WHERE version=1", [])
        .unwrap();
    assert_eq!(migration::upgrade_status(&staged, KEY), Err("integrity"));
}

#[test]
fn no_automatic_upgrade_of_unresolved_moves_or_unfinished_jobs() {
    for table in ["locations", "live_intents"] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("history");
        let destination = dir.path().join("copy");
        drop(fixture(&source));
        let db = Connection::open(&source).unwrap();
        db.execute_batch(&format!("DROP TABLE IF EXISTS {table}; CREATE TABLE {table}(id INTEGER PRIMARY KEY); INSERT INTO {table} VALUES(1)")).unwrap();
        drop(db);
        assert_eq!(
            migration::prepare_copy(&source, &destination, KEY),
            Err("incompatible_history")
        );
        assert!(!destination.exists());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn recovery_copy_replays_encrypted_move_and_pending_live_ticket() {
    use hhh_core::watch::Tracker;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let source = dir.path().join("source");
    let backup = dir.path().join("backup");
    let original = root.join("first.tscn");
    let moved = root.join("moved.tscn");
    fs::write(
        &original,
        b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
    )
    .unwrap();
    let mut tracker = Tracker::with_key(&root, &source, &[], KEY).unwrap();
    tracker.reconcile().unwrap();
    let mut rows = tracker.rows().unwrap();
    rows[0]["currentRelative"] = serde_json::json!("moved.tscn");
    fs::rename(&original, &moved).unwrap();
    tracker.reconcile().unwrap();
    drop(tracker);
    let mut store = Store::open(&source, &root, KEY).unwrap();
    assert_eq!(store.head("moved.tscn").unwrap().unwrap().id, 1);
    let epoch = store.begin_epoch().unwrap();
    store.recover_intents(epoch).unwrap();
    let seq = store.admit_intent(epoch, "moved.tscn").unwrap();
    drop(store);
    assert_eq!(
        migration::prepare_copy(&source, &backup, KEY),
        Err("incompatible_history")
    );
    migration::backup_v1(&source, &backup, KEY).unwrap();
    let mut recovered = Store::open(&backup, &root, KEY).unwrap();
    assert_eq!(recovered.rows().unwrap(), rows);
    assert!(recovered.head("first.tscn").unwrap().is_none());
    assert_eq!(recovered.head("moved.tscn").unwrap().unwrap().id, 1);
    assert_eq!(
        recovered.recover_intents(epoch).unwrap(),
        [(std::path::PathBuf::from("moved.tscn"), seq)]
    );
    let mut owner = Tracker::with_key(&root, &backup, &[], KEY).unwrap();
    owner.reconcile().unwrap();
    assert_eq!(owner.rows().unwrap(), rows);
    let original_db = Connection::open(&source).unwrap();
    assert_eq!(
        original_db
            .query_row("SELECT seq FROM live_intents", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        seq
    );
}

#[test]
fn status_is_read_only_and_recovery_is_bound_to_one_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let v1 = tmp.path().join("v1");
    let backup = tmp.path().join("backup");
    let staged = tmp.path().join("staged");
    let wrong = tmp.path().join("other");
    let restored = tmp.path().join("restored");
    let writer = fixture(&v1);
    let rows = writer.rows().unwrap();
    let status = migration::read_status(&v1, KEY).unwrap();
    assert_eq!(
        (
            status.schema,
            status.mapped,
            status.total,
            status.complete,
            status.forward_only
        ),
        (1, 0, 4, false, false)
    );
    assert!(migration::read_status(&v1, [4; 32]).is_err());
    assert!(migration::read_status(&wrong, KEY).is_err());
    assert!(!wrong.exists());
    drop(writer);
    migration::backup_v1(&v1, &backup, KEY).unwrap();
    migration::stage_upgrade(&v1, &staged, KEY, 2).unwrap();
    let before = fs::read(&staged).unwrap();
    let status = migration::read_status(&staged, KEY).unwrap();
    assert_eq!(
        (
            status.schema,
            status.mapped,
            status.total,
            status.complete,
            status.forward_only
        ),
        (2, 2, 4, false, false)
    );
    assert!(!serde_json::to_string(&status).unwrap().contains("private"));
    assert_eq!(fs::read(&staged).unwrap(), before);
    drop(fixture(&wrong));
    assert_eq!(
        migration::restore_v1(&staged, &wrong, &restored, KEY),
        Err("wrong_backup")
    );
    assert!(!restored.exists());
    migration::restore_v1(&staged, &backup, &restored, KEY).unwrap();
    assert_eq!(migration::read_rows(&restored, KEY).unwrap(), rows);
    assert!(migration::restore_v1(&staged, &backup, &restored, KEY).is_err());
    migration::resume_upgrade(&staged, KEY, 4).unwrap();
    let db = Connection::open(&staged).unwrap();
    db.execute_batch(
        "INSERT INTO analyses VALUES(1,'synthetic',1,'limited',x'01'); DELETE FROM analyses;",
    )
    .unwrap();
    drop(db);
    assert!(migration::read_status(&staged, KEY).unwrap().forward_only);
    assert_eq!(
        migration::restore_v1(&staged, &backup, &tmp.path().join("late"), KEY),
        Err("forward_only")
    );
    assert_eq!(migration::read_rows(&staged, KEY).unwrap(), rows);
}

#[test]
fn corrupted_cursor_group_or_auxiliary_ciphertext_is_never_ready() {
    for sql in [
        "UPDATE tracking_meta SET backfill_cursor=1",
        "UPDATE logical_files SET payload=zeroblob(length(payload))",
        "UPDATE comparison_cache SET tokens=zeroblob(length(tokens))",
        "UPDATE bindings SET identity=zeroblob(length(identity))",
        "UPDATE versions SET payload=zeroblob(length(payload)) WHERE id=1",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source");
        let staged = tmp.path().join("staged");
        let mut writer = fixture(&src);
        let epoch = writer.begin_epoch().unwrap();
        writer
            .commit(Commit {
                epoch,
                previous: Some(4),
                relative: "private-source.docx",
                identity: "updated",
                hash: "a",
                record: &serde_json::Value::Null,
                tokens: None,
            })
            .unwrap();
        drop(writer);
        migration::stage_upgrade(&src, &staged, KEY, 4).unwrap();
        let db = Connection::open(&staged).unwrap();
        assert!(db.execute(sql, []).unwrap() > 0);
        drop(db);
        assert!(migration::read_status(&staged, KEY).is_err(), "{sql}");
        assert!(migration::resume_upgrade(&staged, KEY, 2).is_err(), "{sql}");
        assert_eq!(migration::read_rows(&src, KEY).unwrap().len(), 4);
    }
}

#[path = "../../../fixtures/docx/mod.rs"]
mod docs;

#[test]
fn dates_and_manual_edges_are_separate_from_device_predecessors() {
    use hhh_core::{import::ImportBatch, scope::Scope};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("project");
    fs::create_dir(&root).unwrap();
    docs::write_docx(&root.join("private-a.docx"), "a", "1");
    docs::write_docx(&root.join("private-b.docx"), "ab", "2");
    let src = tmp.path().join("src");
    let copy = tmp.path().join("copy");
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let mut batch = ImportBatch::open(&root, &src, KEY, &[], &selected).unwrap();
    while batch.step().unwrap() {}
    drop(batch);
    let mut db = Store::open(&src, &root, KEY).unwrap();
    db.assign_day(1, Some("2016-02-29")).unwrap();
    db.confirm_edge(1, 2).unwrap();
    let before = db.rows().unwrap();
    drop(db);
    assert!(
        !migration::stage_upgrade(&src, &copy, KEY, 1)
            .unwrap()
            .complete
    );
    assert!(migration::resume_upgrade(&copy, KEY, 1).unwrap().complete);
    assert_eq!(migration::read_rows(&copy, KEY).unwrap(), before);
    let db = Connection::open(&copy).unwrap();
    for table in ["history_evidence", "corrections", "logical_files"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
    }
    db.execute(
        "UPDATE corrections SET payload=zeroblob(length(payload))",
        [],
    )
    .unwrap();
    drop(db);
    assert!(migration::upgrade_status(&copy, KEY).is_err());
    assert_eq!(migration::read_rows(&copy, KEY).unwrap(), before);
    for secret in [b"private-".as_slice(), b"2016-02-29"] {
        assert!(
            !fs::read(&copy)
                .unwrap()
                .windows(secret.len())
                .any(|w| w == secret)
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn moved_and_corrected_v1_is_readable_without_enabling_the_path_only_queue() {
    use hhh_core::{
        store::{Correction, queue::Queue},
        watch::Tracker,
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("project");
    fs::create_dir(&root).unwrap();
    let src = tmp.path().join("source");
    let copy = tmp.path().join("copy");
    let old = root.join("private-a.tscn");
    let new = root.join("private-b.tscn");
    fs::write(
        &old,
        b"[gd_scene format=3]\n[node name=\"First\" type=\"Node\"]\n",
    )
    .unwrap();
    let mut tracker = Tracker::with_key(&root, &src, &[], KEY).unwrap();
    tracker.reconcile().unwrap();
    fs::rename(&old, &new).unwrap();
    tracker.reconcile().unwrap();
    fs::write(
        &new,
        b"[gd_scene format=3]\n[node name=\"Second\" type=\"Node\"]\n",
    )
    .unwrap();
    tracker.reconcile().unwrap();
    assert_eq!(tracker.rows().unwrap()[1]["previous"], 1);
    drop(tracker);
    let mut store = Store::open(&src, &root, KEY).unwrap();
    store.correct(2, Correction::Separate).unwrap();
    store.correct(2, Correction::Restore).unwrap();
    store.correct(2, Correction::Separate).unwrap();
    let rows = store.rows().unwrap();
    assert_eq!(rows[1]["correction"], "separated");
    assert_eq!(migration::read_status(&src, KEY).unwrap().total, 2);
    drop(store);
    assert!(
        migration::stage_upgrade(&src, &copy, KEY, 99)
            .unwrap()
            .complete
    );
    assert_eq!(migration::read_rows(&copy, KEY).unwrap(), rows);
    assert_eq!(
        Queue::resume(&copy, &root, KEY).err(),
        Some("incompatible_history")
    );
    let db = Connection::open(&copy).unwrap();
    let counts: (i64, i64) = db
        .query_row(
            "SELECT (SELECT count(*) FROM logical_files),(SELECT count(*) FROM corrections)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (1, 3));
    drop(db);
    let db = Connection::open(&src).unwrap();
    db.execute(
        "UPDATE locations SET payload=zeroblob(length(payload)) WHERE head IS NULL",
        [],
    )
    .unwrap();
    drop(db);
    let damaged = tmp.path().join("damaged");
    assert_eq!(migration::prepare_copy(&src, &damaged, KEY), Err("decrypt"));
    assert!(!damaged.exists());
}

#[test]
fn committed_wal_survives_owner_exit_and_the_approval_ledger_is_untouched() {
    const CHILD: &str = "HHH_T04_SYNTHETIC_WAL_OWNER";
    if let Some(parent) = std::env::var_os(CHILD) {
        let _writer = fixture(&std::path::PathBuf::from(parent).join("history.sqlite"));
        std::process::exit(44);
    }
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "committed_wal_survives_owner_exit_and_the_approval_ledger_is_untouched",
        ])
        .env(CHILD, &base)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(44));
    assert!(fs::metadata(base.join("history.sqlite-wal")).unwrap().len() > 0);
    let approval = base.join("outbox.sqlite");
    let db = Connection::open(&approval).unwrap();
    db.execute_batch("CREATE TABLE requests(id TEXT PRIMARY KEY,payload BLOB NOT NULL); CREATE TABLE receipts(id TEXT PRIMARY KEY,payload BLOB NOT NULL); CREATE TABLE cancellations(id TEXT PRIMARY KEY); INSERT INTO receipts VALUES('sent',x'8000ff'); INSERT INTO cancellations VALUES('withdrawn');").unwrap();
    db.execute(
        "INSERT INTO requests VALUES('pending',?)",
        [include_bytes!("../../../fixtures/contracts/approved-docx.json").as_slice()],
    )
    .unwrap();
    drop(db);
    let approved = fs::read(&approval).unwrap();
    let source = base.join("history.sqlite");
    let backup = base.join("backup");
    let copy = base.join("staged");
    let restored = base.join("restored");
    migration::backup_v1(&source, &backup, KEY).unwrap();
    let status = migration::stage_upgrade(&source, &copy, KEY, 2).unwrap();
    assert_eq!((status.mapped, status.total), (2, 4));
    assert!(migration::resume_upgrade(&copy, KEY, 2).unwrap().complete);
    migration::restore_v1(&copy, &backup, &restored, KEY).unwrap();
    assert_eq!(
        migration::read_rows(&copy, KEY).unwrap(),
        migration::read_rows(&restored, KEY).unwrap()
    );
    assert_eq!(fs::read(&approval).unwrap(), approved);
    Connection::open(&copy)
        .unwrap()
        .execute_batch("PRAGMA user_version=1;")
        .unwrap();
    assert_eq!(Store::open(&copy, &base, KEY).err(), Some("schema"));
    assert_eq!(migration::read_status(&copy, KEY), Err("schema"));
    assert_eq!(
        migration::backup_v1(&copy, &base.join("invalid"), KEY),
        Err("schema")
    );
}

#[test]
fn a_clean_scan_from_a_retired_writer_does_not_authorize_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let target = dir.path().join("target");
    let mut writer = fixture(&source);
    let first = writer.begin_epoch().unwrap();
    writer.set_scan_dirty(first, false).unwrap();
    let next = writer.begin_epoch().unwrap();
    drop(writer);
    assert_eq!(
        migration::prepare_copy(&source, &target, KEY),
        Err("incompatible_history")
    );
    assert!(!target.exists());
    let mut writer = Store::open(&source, dir.path(), KEY).unwrap();
    writer.set_scan_dirty(next, false).unwrap();
    drop(writer);
    migration::prepare_copy(&source, &target, KEY).unwrap();
}

#[test]
fn replacing_the_origin_row_cannot_reopen_rollback_after_new_writes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let backup = dir.path().join("backup");
    let copy = dir.path().join("staged");
    let dest = dir.path().join("restored");
    let rows = fixture(&source).rows().unwrap();
    migration::backup_v1(&source, &backup, KEY).unwrap();
    migration::stage_upgrade(&source, &copy, KEY, 8).unwrap();
    let db = Connection::open(&copy).unwrap();
    db.execute_batch(
        "INSERT INTO analyses VALUES(1,'synthetic',1,'limited',x'01');
        DELETE FROM analyses;
        INSERT OR REPLACE INTO migration_origin(root,proof,forward_only)
            SELECT root,proof,0 FROM migration_origin;",
    )
    .unwrap();
    drop(db);
    assert_eq!(
        migration::restore_v1(&copy, &backup, &dest, KEY),
        Err("forward_only")
    );
    assert!(!dest.exists());
    assert!(migration::read_status(&copy, KEY).unwrap().forward_only);
    assert_eq!(migration::read_rows(&copy, KEY).unwrap(), rows);
}
