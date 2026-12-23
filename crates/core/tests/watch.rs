#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
use fixture::write_docx;
use hhh_core::watch::Tracker;
use std::{
    path::Path,
    time::{Duration, Instant},
};

fn drain(t: &mut Tracker, expected: usize) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        t.tick(Duration::from_millis(50)).unwrap();
        if t.rows().unwrap().len() >= expected {
            break;
        }
        assert!(Instant::now() < end, "did not observe {expected} rows");
    }
}
fn observed_versions(states: &[&str]) -> usize {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir(&root).unwrap();
    let p = root.join("file.docx");
    let db = temp.path().join("log.sqlite");
    let mut t = Tracker::with_key(&root, &db, &[], [8; 32]).unwrap();
    for body in states {
        write_docx(&p, body, "synthetic");
        t.reconcile().unwrap();
    }
    t.rows().unwrap().len()
}
#[test]
fn watch_02() {
    assert_eq!(observed_versions(&["A", "A", "B", "A"]), 3);
}

#[test]
fn real_notifications_restart_and_privacy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("manuscripts");
    std::fs::create_dir(&root).unwrap();
    let p = root.join("private-name.docx");
    let db = temp.path().join("log.sqlite");
    let begin = || Tracker::with_key(&root, &db, &[], [9; 32]).unwrap();
    let initial = "CONFIDENTIAL_SENTINEL";
    write_docx(&p, initial, "one");
    write_docx(&root.join("~$lock.docx"), "skip", "skip");
    std::fs::write(root.join("broken.docx"), "not zip").unwrap();
    {
        let mut t = begin();
        drain(&mut t, 1);
        write_docx(&p, initial, "two");
        drain(&mut t, 2);
        let updated = format!("{initial}빛");
        write_docx(&p, &updated, "two");
        drain(&mut t, 3);
        let rows = t.rows().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["record"]["observation"]["state"], "baseline");
        for (i, n) in [(1, 0), (2, 1)] {
            let o = &rows[i]["record"]["observation"];
            assert_eq!(o["changes"]["characters_added"], n);
            assert_eq!(o["source"], "local_snapshot");
            assert!(o["metrics"].is_null());
        }
        assert!(!rows[2]["record"].to_string().contains("private-name"));
        assert!(!serde_json::to_string(&rows).unwrap().contains(initial));
    }
    write_docx(&p, "restart", "three");
    let mut t = begin();
    drain(&mut t, 4);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 4);
    let r = &rows[3]["record"];
    assert_eq!(r["observation"]["source"], "rescan");
    assert!(r.get("observed_at").is_none());
    for entry in std::fs::read_dir(temp.path()).unwrap().flatten() {
        if !entry.path().is_file() {
            continue;
        }
        let data = std::fs::read(entry.path()).unwrap();
        for secret in ["private-name", initial] {
            assert!(!data.windows(secret.len()).any(|w| w == secret.as_bytes()))
        }
    }
}
#[test]
fn independent_files_and_exclusions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir(&root).unwrap();
    let a = root.join("a.docx");
    let b = root.join("b.docx");
    let x = root.join("excluded.docx");
    write_docx(&a, "one", "1");
    write_docx(&x, "skip", "2");
    let mut t = Tracker::with_key(
        &root,
        &temp.path().join("db"),
        &[Path::new("excluded.docx").into()],
        [3; 32],
    )
    .unwrap();
    t.reconcile().unwrap();
    write_docx(&b, "estimate", "3");
    t.reconcile().unwrap();
    write_docx(&a, "one!", "4");
    t.reconcile().unwrap();
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[2]["record"]["observation"]["changes"]["characters_added"],
        1
    );
}

#[test]
fn atomic_replacement_then_restart_preserves_one_head() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir(&root).unwrap();
    let p = root.join("draft.docx");
    let db = temp.path().join("log.sqlite");
    let begin = || Tracker::with_key(&root, &db, &[], [2; 32]).unwrap();
    let tmp = root.join("swap.tmp");
    write_docx(&p, "A", "1");
    let mut t = begin();
    drain(&mut t, 1);
    std::fs::copy(&p, &tmp).unwrap();
    std::fs::rename(&tmp, &p).unwrap();
    let stop = Instant::now() + Duration::from_millis(1600);
    while Instant::now() < stop {
        t.tick(Duration::from_millis(50)).unwrap();
    }
    drop(t);
    let mut t = begin();
    t.reconcile().unwrap();
    assert_eq!(t.rows().unwrap().len(), 1);
    write_docx(&p, "AB", "2");
    drain(&mut t, 2);
    assert_eq!(
        t.rows().unwrap()[1]["record"]["observation"]["changes"]["characters_added"],
        1
    );
}
#[test]
fn removed_target_does_not_authorize_later_tmp_rename() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir(&root).unwrap();
    let p = root.join("draft.docx");
    write_docx(&p, "A", "1");
    let mut t = Tracker::with_key(&root, &temp.path().join("log"), &[], [2; 32]).unwrap();
    drain(&mut t, 1);
    std::fs::remove_file(&p).unwrap();
    let stop = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < stop {
        t.tick(Duration::from_millis(50)).unwrap();
    }
    let tmp = root.join("other.tmp");
    write_docx(&tmp, "unrelated", "2");
    std::fs::rename(&tmp, &p).unwrap();
    drain(&mut t, 2);
    assert_eq!(
        t.rows().unwrap()[1]["record"]["observation"]["state"],
        "baseline"
    );
}

#[test]
fn restart_grant_preserves_exclusions_and_rejects_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir_all(root.join("hidden_unique")).unwrap();
    let db = temp.path().join("log.sqlite");
    let start = |excluded: &[std::path::PathBuf]| Tracker::with_key(&root, &db, excluded, [5; 32]);
    drop(start(&["hidden_unique".into()]).unwrap());
    write_docx(&root.join("hidden_unique/secret.docx"), "private", "1");
    write_docx(&root.join("ok.docx"), "public", "1");
    let mut t = start(&[]).unwrap();
    t.reconcile().unwrap();
    assert_eq!(t.rows().unwrap().len(), 1);
    drop(t);
    let bytes = std::fs::read(&db).unwrap();
    assert!(!bytes.windows(13).any(|w| w == b"hidden_unique"));
    std::fs::rename(&root, root.with_file_name("old")).unwrap();
    std::fs::create_dir(&root).unwrap();
    assert!(matches!(start(&[]), Err("root_changed")));
}

#[cfg(target_os = "macos")]
#[test]
fn moved_head_survives_restart_without_rewriting_approved_snapshots() {
    use hhh_core::store::Store;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let db = temp.path().join("db");
    let begin = || Tracker::with_key(&root, &db, &[], [7; 32]).unwrap();
    let original = root.join("a.docx");
    let moved = root.join("sub/b.docx");
    write_docx(&original, "A", "1");
    let mut t = begin();
    t.reconcile().unwrap();
    let mut initial = t.rows().unwrap();
    initial[0]["currentRelative"] = serde_json::json!("sub/b.docx");
    std::fs::rename(&original, &moved).unwrap();
    t.reconcile().unwrap();
    drop(t);
    let store = Store::open(&db, &root, [7; 32]).unwrap();
    assert!(store.head("a.docx").unwrap().is_none());
    assert_eq!(store.head("sub/b.docx").unwrap().unwrap().id, 1);
    let mut t = begin();
    t.reconcile().unwrap();
    assert_eq!(t.rows().unwrap(), initial);
    std::fs::copy(&moved, &original).unwrap();
    t.reconcile().unwrap();
    assert!(t.rows().unwrap()[1]["previous"].is_null());
    write_docx(&moved, "AB", "2");
    t.reconcile().unwrap();
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2]["previous"], 1);
    assert_eq!(rows[0], initial[0]);
    assert_eq!(
        rows[2]["record"]["observation"]["changes"]["characters_added"],
        1
    );
}

#[test]
fn admitted_save_survives_owner_shutdown_and_finishes_with_version() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("project");
    std::fs::create_dir(&root).unwrap();
    let db = temp.path().join("history.sqlite");
    let begin = || Tracker::with_key(&root, &db, &[], [89; 32]).unwrap();
    let mut tracker = begin();
    let read =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let counts = || {
        read.query_row(
            "SELECT (SELECT count(*) FROM live_intents),(SELECT count(*) FROM versions)",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap()
    };
    write_docx(&root.join("private.docx"), "new", "1");
    let deadline = Instant::now() + Duration::from_secs(6);
    while tracker.pending() == 0 {
        assert!(Instant::now() < deadline);
        tracker.tick(Duration::from_millis(25)).unwrap();
    }
    assert_eq!(counts(), (1, 0));
    drop(tracker);
    let mut tracker = begin();
    assert_eq!(counts(), (1, 0));
    tracker.reconcile().unwrap();
    assert_eq!(counts(), (0, 1));
    assert_eq!(
        tracker.rows().unwrap()[0]["record"]["observation"]["source"],
        "rescan"
    );
    drop(tracker);
    let mut tracker = begin();
    tracker.reconcile().unwrap();
    assert_eq!(counts(), (0, 1));
}

#[test]
fn correcting_live_history_masks_unrelated_deltas_and_restores_the_snapshot() {
    use hhh_core::store::{Correction, Store};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("root");
    std::fs::create_dir(&root).unwrap();
    let db = dir.path().join("log.sqlite");
    let mut tracker = Tracker::with_key(&root, &db, &[], [6; 32]).unwrap();
    for (name, text) in [("a", "one"), ("b", "two"), ("b", "third")] {
        write_docx(&root.join(format!("{name}.docx")), text, "1");
        tracker.reconcile().unwrap();
    }
    let original = tracker.rows().unwrap();
    assert_eq!(original[2]["previous"], 2);
    let mut store = Store::open(&db, &root, [6; 32]).unwrap();
    assert_eq!(store.correct(1, Correction::Link(3)), Err("invalid_link"));
    store.correct(3, Correction::Separate).unwrap();
    let row = &tracker.rows().unwrap()[2];
    assert!(row["previous"].is_null());
    assert_eq!(row["record"]["observation"]["state"], "baseline");
    store.correct(3, Correction::Link(1)).unwrap();
    let row = &tracker.rows().unwrap()[2];
    assert_eq!(row["previous"], 1);
    assert!(row["record"]["observation"].get("changes").is_none());
    assert_eq!(row["correction"], "linked");
    assert_eq!(store.head("b.docx").unwrap().unwrap().id, 3);
    let backup = dir.path().join("corrections.recovery");
    drop(tracker);
    drop(store);
    hhh_core::store::migration::backup_v1(&db, &backup, [6; 32]).unwrap();
    let recovered = Store::open(&backup, &root, [6; 32]).unwrap();
    assert_eq!(recovered.rows().unwrap()[2]["correction"], "linked");
    let mut store = Store::open(&db, &root, [6; 32]).unwrap();
    store.correct(3, Correction::Restore).unwrap();
    assert_eq!(store.rows().unwrap(), original);
}

#[test]
fn report_withholds_correction_even_when_its_parent_is_excluded() {
    use hhh_core::{
        scope::Scope,
        store::{Correction, Store},
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("project");
    std::fs::create_dir_all(root.join("private")).unwrap();
    let db = tmp.path().join("history.sqlite");
    let mut tracker = Tracker::with_key(&root, &db, &[], [6; 32]).unwrap();
    for (name, text) in [("private/a", "before"), ("b", "after")] {
        write_docx(&root.join(format!("{name}.docx")), text, "1");
        tracker.reconcile().unwrap();
    }
    drop(tracker);
    let mut s = Store::open(&db, &root, [6; 32]).unwrap();
    s.correct(2, Correction::Link(1)).unwrap();
    s.bind_scope(
        Scope::new(&root, &[]).unwrap().root_identity().unwrap(),
        &["private".into()],
    )
    .unwrap();
    assert_eq!(s.rows().unwrap().len(), 1);
    let h = s.report_history(true).unwrap();
    let (_, events, _, corrected) =
        hhh_core::report::project_rows(&h.rows, &Default::default()).unwrap();
    assert_eq!(corrected, 1);
    assert!(events.is_empty() && h.scenes.is_empty());
}
