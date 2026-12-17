#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
use fixture::write_docx;
use hhh_core::{
    import::ImportBatch,
    scope::Scope,
    store::{Store, migration},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const KEY: [u8; 32] = [41; 32];

fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    for n in 1..=3 {
        write_docx(
            &root.join(format!("private-{n}.docx")),
            "private-resume",
            &n.to_string(),
        );
    }
    let db = dir.path().join("history");
    (dir, root, db)
}

fn start(root: &Path, db: &Path) -> ImportBatch {
    let selected = Scope::new(root, &[]).unwrap().root_identity().unwrap();
    ImportBatch::open(root, db, KEY, &[], &selected).unwrap()
}

#[test]
fn resumed_batch_rechecks_content_and_restores_committed_counts() {
    let (dir, root, db) = project();
    let mut first = start(&root, &db);
    while first.report.processed < 2 {
        assert!(first.step().unwrap());
    }
    drop(first);
    for item in fs::read_dir(dir.path()).unwrap().flatten() {
        if item.path().is_file() {
            assert!(
                !fs::read(item.path())
                    .unwrap()
                    .windows(8)
                    .any(|w| w == b"private-")
            );
        }
    }
    let backup = dir.path().join("backup");
    assert_eq!(
        migration::prepare_copy(&db, &backup, KEY),
        Err("incompatible_history")
    );
    migration::backup_v1(&db, &backup, KEY).unwrap();
    write_docx(&root.join("private-1.docx"), "changed", "4");
    let mut resumed = start(&root, &backup);
    assert_eq!(
        (resumed.report.processed, resumed.report.new_versions),
        (2, 2)
    );
    assert_eq!(resumed.report.rechecking, 2);
    while resumed.step().unwrap() {}
    assert_eq!(resumed.report.rechecking, 0);
    let r = resumed.report;
    assert_eq!((r.processed, r.new_versions, r.duplicates), (3, 3, 0));
    assert_eq!(
        Store::open(&backup, &root, KEY)
            .unwrap()
            .rows()
            .unwrap()
            .len(),
        4
    );
    let mut again = start(&root, &backup);
    assert_eq!(again.report.processed, 0);
    while again.step().unwrap() {}
    assert_eq!(again.report.duplicates, 3);
}

#[test]
fn owner_and_scope_changes_prevent_stale_commits() {
    let (_dir, root, db) = project();
    let mut first = start(&root, &db);
    while first.report.processed < 1 {
        assert!(first.step().unwrap());
    }
    let mut second = start(&root, &db);
    assert_eq!(first.step(), Err("stale"));
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let updated =
        ImportBatch::open(&root, &db, KEY, &["private-1.docx".into()], &selected).unwrap();
    assert_eq!((updated.report.total, updated.report.processed), (2, 0));
    assert_eq!(second.step(), Err("stale"));
}

#[test]
fn aborted_checkpoint_rolls_back_version_and_retries_the_same_file() {
    let (_dir, root, db) = project();
    let mut batch = start(&root, &db);
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute_batch("CREATE TRIGGER abort_progress BEFORE INSERT ON import_progress BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    while batch.step() == Ok(true) {}
    assert_eq!(batch.report.processed, 0);
    assert!(
        Store::open(&db, &root, KEY)
            .unwrap()
            .rows()
            .unwrap()
            .is_empty()
    );
    connection
        .execute_batch("DROP TRIGGER abort_progress")
        .unwrap();
    while batch.step().unwrap() {}
    assert_eq!(batch.report.new_versions, 3);
}

#[test]
fn restart_without_drop_and_corrupt_cursor_use_verified_rows_only() {
    const CHILD: &str = "HHH_TEST_IMPORT_EXIT";
    if let Some(base) = std::env::var_os(CHILD) {
        let base = PathBuf::from(base);
        let mut batch = start(&base.join("approved"), &base.join("history"));
        while batch.report.processed < 2 {
            assert!(batch.step().unwrap());
        }
        std::process::exit(27);
    }
    let (dir, root, db) = project();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "restart_without_drop_and_corrupt_cursor_use_verified_rows_only",
        ])
        .env(CHILD, dir.path().canonicalize().unwrap())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(27));
    let resumed = start(&root, &db);
    assert_eq!(
        (resumed.report.processed, resumed.report.rechecking),
        (2, 2)
    );
    drop(resumed);
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute_batch("UPDATE import_progress SET payload=(SELECT payload FROM import_progress WHERE ordinal=0) WHERE ordinal=1").unwrap();
    let mut fallback = start(&root, &db);
    assert_eq!(
        (fallback.report.processed, fallback.report.rechecking),
        (0, 0)
    );
    while fallback.step().unwrap() {}
    assert_eq!(
        (fallback.report.new_versions, fallback.report.duplicates),
        (1, 2)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn moved_snapshot_is_a_duplicate_only_at_its_current_location() {
    let (_dir, root, db) = project();
    let mut tracker = hhh_core::watch::Tracker::with_key(&root, &db, &[], KEY).unwrap();
    tracker.reconcile().unwrap();
    let mut original = tracker.rows().unwrap();
    original
        .iter_mut()
        .find(|v| v["relative"] == "private-1.docx")
        .unwrap()["currentRelative"] = serde_json::json!("renamed.docx");
    let old = root.join("private-1.docx");
    let new = root.join("renamed.docx");
    fs::rename(&old, &new).unwrap();
    tracker.reconcile().unwrap();
    drop(tracker);
    fs::copy(&new, &old).unwrap();
    let mut batch = start(&root, &db);
    while batch.step().unwrap() {}
    assert_eq!((batch.report.new_versions, batch.report.duplicates), (1, 3));
    let store = Store::open(&db, &root, KEY).unwrap();
    let rows = store.rows().unwrap();
    assert_eq!(&rows[..3], original.as_slice());
    assert_eq!(rows[3]["relative"], "private-1.docx");
    assert_ne!(store.head("renamed.docx").unwrap().unwrap().id, 4);
}

#[cfg(target_os = "macos")]
#[test]
fn observed_move_of_an_import_preserves_its_historical_evidence() {
    let (_dir, root, db) = project();
    let mut batch = start(&root, &db);
    while batch.step().unwrap() {}
    drop(batch);
    let mut t = hhh_core::watch::Tracker::with_key(&root, &db, &[], KEY).unwrap();
    t.reconcile().unwrap();
    let mut before = t.rows().unwrap();
    assert_eq!(before.len(), 3);
    let index = before
        .iter()
        .position(|v| v["relative"] == "private-1.docx")
        .unwrap();
    assert!(before[index].get("evidence").is_some());
    let new = root.join("moved.docx");
    fs::rename(root.join("private-1.docx"), &new).unwrap();
    t.reconcile().unwrap();
    before[index]["currentRelative"] = serde_json::json!("moved.docx");
    assert_eq!(t.rows().unwrap(), before);
    write_docx(&new, "new version", "4");
    t.reconcile().unwrap();
    assert_eq!(t.rows().unwrap()[3]["previous"], before[index]["id"]);
    drop(t);
    let mut restricted =
        hhh_core::watch::Tracker::with_key(&root, &db, &["private-1.docx".into()], KEY).unwrap();
    restricted.reconcile().unwrap();
    let rows = restricted.rows().unwrap();
    let edited = rows.iter().find(|r| r["relative"] == "moved.docx").unwrap();
    assert!(edited["previous"].is_null());
    let obs = &edited["record"]["observation"];
    assert!(obs["changes"].is_null());
    assert!(
        obs["limits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "missing_basis")
    );
}

#[test]
fn background_import_can_stop_recheck_and_resume_without_a_stale_write() {
    let (_dir, root, db) = project();
    let poll = |batch: &mut ImportBatch, count: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while batch.step_background().unwrap() && batch.report.processed < count {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let mut initial = start(&root, &db);
    poll(&mut initial, 1);
    assert_eq!(initial.report.processed, 1);
    drop(initial);
    let mut check = start(&root, &db);
    assert_eq!(check.report.rechecking, 1);
    assert!(check.step_background().unwrap());
    drop(check);
    let mut resumed = start(&root, &db);
    poll(&mut resumed, 4);
    assert_eq!(
        (
            resumed.report.processed,
            resumed.report.rechecking,
            resumed.report.failed
        ),
        (3, 0, 0)
    );
    assert_eq!(
        Store::open(&db, &root, KEY).unwrap().rows().unwrap().len(),
        3
    );
}

fn through(batch: &mut ImportBatch, count: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while batch.report.processed < count {
        assert!(std::time::Instant::now() < deadline);
        assert!(batch.step().unwrap());
    }
}

#[test]
fn status_is_read_only_and_restores_failures_before_retrying_them() {
    let (_dir, root, db) = project();
    fs::write(root.join("private-1.docx"), b"damaged").unwrap();
    let mut first = start(&root, &db);
    through(&mut first, 2);
    assert_eq!(first.report.failed, 1);
    let reasons = first.report.reasons.clone();
    drop(first);
    let store = Store::open(&db, &root, KEY).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    let version = || {
        conn.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let status = store.import_progress().unwrap().unwrap();
    assert_eq!(version(), before);
    assert_eq!(
        (
            status.total,
            status.processed,
            status.rechecking,
            status.failed
        ),
        (3, 2, 2, 1)
    );
    assert_eq!(status.reasons, reasons);
    write_docx(&root.join("private-1.docx"), "repaired", "new");
    let mut resumed = start(&root, &db);
    // The untouched third file is processed first, retaining its own ordinal.
    through(&mut resumed, 3);
    assert_eq!((resumed.report.failed, resumed.report.rechecking), (1, 2));
    drop(resumed);
    let mut again = start(&root, &db);
    assert_eq!((again.report.processed, again.report.rechecking), (3, 3));
    while again.step().unwrap() {}
    assert_eq!(
        (
            again.report.new_versions,
            again.report.failed,
            again.report.rechecking
        ),
        (3, 0, 0)
    );
    assert!(again.report.reasons.is_empty());
    assert!(store.import_progress().unwrap().is_none());
    assert_eq!(store.rows().unwrap().len(), 3);
}

#[test]
fn watcher_rollover_displaces_the_writer_but_keeps_verified_progress() {
    let (_dir, root, db) = project();
    let mut old = start(&root, &db);
    through(&mut old, 1);
    let tracker = hhh_core::watch::Tracker::with_key(&root, &db, &[], KEY).unwrap();
    assert_eq!(old.step(), Err("stale"));
    drop(tracker);
    let store = Store::open(&db, &root, KEY).unwrap();
    assert_eq!(store.import_progress().unwrap().unwrap().new_versions, 1);
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let mut one = ImportBatch::one(
        &root,
        &db,
        KEY,
        &[],
        &selected,
        &root.join("private-2.docx"),
    )
    .unwrap();
    while one.step().unwrap() {}
    assert_eq!(store.import_progress().unwrap().unwrap().processed, 1);
    let mut resumed = start(&root, &db);
    assert_eq!(
        (resumed.report.processed, resumed.report.rechecking),
        (1, 1)
    );
    while resumed.step().unwrap() {}
    assert_eq!(
        (resumed.report.new_versions, resumed.report.duplicates),
        (2, 1)
    );
    assert_eq!(store.rows().unwrap().len(), 3);
}

#[test]
fn new_grant_and_replaced_root_do_not_expose_the_old_cursor() {
    let (dir, root, db) = project();
    let mut batch = start(&root, &db);
    through(&mut batch, 1);
    let store = Store::open(&db, &root, KEY).unwrap();
    let moved = dir.path().join("displaced");
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(matches!(store.import_progress(), Err("root_changed")));
    fs::remove_dir(&root).unwrap();
    fs::rename(&moved, &root).unwrap();
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    drop(
        ImportBatch::one(
            &root,
            &db,
            KEY,
            &["private-1.docx".into()],
            &selected,
            &root.join("private-2.docx"),
        )
        .unwrap(),
    );
    assert!(store.import_progress().unwrap().is_none());
    assert_eq!(batch.step(), Err("stale"));
    let next = start(&root, &db);
    assert_eq!((next.report.processed, next.report.total), (0, 2));
}

#[test]
fn missing_or_replayed_entries_and_forged_owners_restart_from_verified_versions() {
    for mutation in [
        "DELETE FROM import_progress WHERE ordinal=0",
        "UPDATE import_run SET owner=zeroblob(16)",
        "UPDATE import_progress SET payload=zeroblob(32) WHERE ordinal=9223372036854775807",
        "UPDATE import_progress SET payload=(SELECT payload FROM saved) WHERE ordinal=0",
    ] {
        let (_dir, root, db) = project();
        let mut initial = start(&root, &db);
        through(&mut initial, 1);
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TEMP TABLE saved AS SELECT payload FROM import_progress WHERE ordinal=0",
        )
        .unwrap();
        while initial.step().unwrap() {}
        let mut second = start(&root, &db);
        through(&mut second, 2);
        drop(second);
        conn.execute_batch(mutation).unwrap();
        let store = Store::open(&db, &root, KEY).unwrap();
        assert!(store.import_progress().unwrap().is_none(), "{mutation}");
        let mut fallback = start(&root, &db);
        assert_eq!(fallback.report.processed, 0);
        while fallback.step().unwrap() {}
        assert_eq!(
            (fallback.report.duplicates, fallback.report.new_versions),
            (3, 0)
        );
        assert_eq!(store.rows().unwrap().len(), 3);
    }
}

#[test]
fn changed_saved_item_stays_pending_if_stopped_after_recheck() {
    let (_dir, root, db) = project();
    let mut first = start(&root, &db);
    through(&mut first, 1);
    drop(first);
    write_docx(&root.join("private-1.docx"), "changed", "later");
    let mut second = start(&root, &db);
    through(&mut second, 3);
    assert!(second.step().unwrap());
    assert_eq!(second.report.processed, 2);
    drop(second);
    let store = Store::open(&db, &root, KEY).unwrap();
    assert_eq!(store.import_progress().unwrap().unwrap().processed, 2);
    let mut last = start(&root, &db);
    while last.step().unwrap() {}
    assert_eq!(
        (
            last.report.processed,
            last.report.new_versions,
            last.report.duplicates
        ),
        (3, 3, 0)
    );
    assert_eq!(store.rows().unwrap().len(), 4);
}

#[test]
fn source_timestamp_preserves_available_precision_without_assigning_a_work_day() {
    use std::time::{Duration, UNIX_EPOCH};
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let (_dir, root, db) = project();
    let path = root.join("private-1.docx");
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::new(1_500_000_000, 123_456_700))
        .unwrap();
    let observed = file.metadata().unwrap().modified().unwrap();
    drop(file);
    let expected = OffsetDateTime::from(observed).format(&Rfc3339).unwrap();
    let mut batch = start(&root, &db);
    through(&mut batch, 1);
    let entry = Store::open(&db, &root, KEY)
        .unwrap()
        .rows()
        .unwrap()
        .remove(0);
    assert_eq!(entry["evidence"]["file_stamp"], expected);
    assert_eq!(entry["evidence"]["file_day"], &expected[..10]);
    assert_eq!(entry["evidence"]["file_zone"], "UTC");
    assert!(entry["record"]["observation"]["date"].is_null());
    assert!(entry["record"]["observation"].get("file_stamp").is_none());
}

#[test]
fn same_instant_across_midnight_keeps_both_dates_without_a_false_conflict() {
    use fixture::{RELS, TYPES, WORD, write_parts};
    use std::time::{Duration, UNIX_EPOCH};
    let (_dir, root, db) = project();
    let path = root.join("private-1.docx");
    write_parts(
        &path,
        &[
            ("[Content_Types].xml", TYPES),
            ("_rels/.rels", RELS),
            (
                "word/document.xml",
                &format!(r#"<w:document xmlns:w="{WORD}"><w:body><w:p/></w:body></w:document>"#),
            ),
            (
                "docProps/core.xml",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dcterms="http://purl.org/dc/terms/"><dcterms:modified>2021-01-02T00:30:00+09:00</dcterms:modified></cp:coreProperties>"#,
            ),
        ],
    );
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_609_515_000))
        .unwrap();
    let mut batch = start(&root, &db);
    through(&mut batch, 1);
    assert_eq!(batch.report.conflicts, 0);
    let store = Store::open(&db, &root, KEY).unwrap();
    assert_eq!(store.import_progress().unwrap().unwrap().conflicts, 0);
    let row = store.rows().unwrap().remove(0);
    let evidence = &row["evidence"];
    assert_eq!(evidence["embedded_stamp"], "2021-01-02T00:30:00+09:00");
    assert_eq!(evidence["embedded_day"], "2021-01-02");
    assert_eq!(evidence["file_stamp"], "2021-01-01T15:30:00Z");
    assert_eq!(evidence["file_day"], "2021-01-01");
    assert_eq!(evidence["conflict"], false);
    assert!(row["record"]["observation"]["date"].is_null());
}

#[test]
fn desktop_inventory_yields_and_does_not_replace_a_resumable_run_until_complete() {
    let (_dir, root, db) = project();
    for i in 0..180 {
        fs::write(root.join(format!("ignored{i}")), []).unwrap();
    }
    let mut batch = start(&root, &db);
    through(&mut batch, 1);
    drop(batch);
    let identity = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let open = || ImportBatch::open_paged(&root, &db, KEY, &[], &identity).unwrap();
    let mut paged = open();
    assert!(paged.step_background().unwrap());
    assert!(paged.enumerating());
    drop(paged);
    let store = Store::open(&db, &root, KEY).unwrap();
    assert_eq!(store.import_progress().unwrap().unwrap().processed, 1);
    let mut resumed = open();
    while resumed.enumerating() {
        assert!(resumed.step_background().unwrap());
    }
    assert_eq!((resumed.report.processed, resumed.report.total), (1, 3));
    while resumed.step().unwrap() {}
    assert_eq!(resumed.report.new_versions, 3);
    assert!(store.import_progress().unwrap().is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn inaccessible_subfolder_cannot_erase_import_progress() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, root, db) = project();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    write_docx(&sub.join("draft.docx"), "x", "x");
    let mut batch = start(&root, &db);
    through(&mut batch, 2);
    drop(batch);
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let blocked = ImportBatch::open(&root, &db, KEY, &[], &selected);
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(blocked, Err("incomplete")));
    let restored = start(&root, &db);
    assert_eq!((restored.report.processed, restored.report.total), (2, 4));
}

#[cfg(target_os = "macos")]
#[test]
fn unreadable_document_cannot_erase_import_progress() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, root, db) = project();
    let closed = root.join("private-3.docx");
    let mut batch = start(&root, &db);
    through(&mut batch, 2);
    drop(batch);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&closed).is_ok() {
        // Permission bits do not apply to this user (for example root).
        return;
    }
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let blocked = ImportBatch::open(&root, &db, KEY, &[], &selected);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o600)).unwrap();
    // A shorter manifest would replace the saved progress.
    assert!(matches!(blocked, Err("incomplete")));
    let restored = start(&root, &db);
    assert_eq!((restored.report.processed, restored.report.total), (2, 3));
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn hard_linked_document_cannot_erase_import_progress() {
    let (dir, root, db) = project();
    let mut batch = start(&root, &db);
    through(&mut batch, 2);
    drop(batch);
    let outside = dir.path().join("outside.docx");
    fs::hard_link(root.join("private-3.docx"), &outside).unwrap();
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let blocked = ImportBatch::open(&root, &db, KEY, &[], &selected);
    fs::remove_file(&outside).unwrap();
    assert!(matches!(blocked, Err("incomplete")));
    let restored = start(&root, &db);
    assert_eq!((restored.report.processed, restored.report.total), (2, 3));
}

#[test]
fn completed_empty_folder_has_an_authenticated_result_but_is_not_resumable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.swift"), b"").unwrap();
    let db = dir.path().join("history");
    let mut batch = start(&root, &db);
    assert!(!batch.step().unwrap());
    drop(batch);
    let store = Store::open(&db, &root, KEY).unwrap();
    assert!(store.import_progress().unwrap().is_none());
    let report = store.last_folder_import().unwrap().unwrap();
    assert_eq!(report.total, 0);
    assert_eq!(report.counts.unwrap().unsupported, 1);
    assert!(report.finished_at.is_some());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("UPDATE import_result SET payload=zeroblob(80)", [])
        .unwrap();
    assert!(store.last_folder_import().unwrap().is_none());
}
