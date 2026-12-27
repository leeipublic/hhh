#![cfg(target_os = "macos")]
use hhh_core::{store::Store, watch::Tracker};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [71; 32];
fn scene(path: &Path, name: &str) {
    fs::write(
        path,
        format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
    )
    .unwrap();
}
fn settle(t: &mut Tracker) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) || t.pending() != 0 {
        assert!(start.elapsed() < Duration::from_secs(12));
        t.tick(Duration::from_millis(25)).unwrap();
    }
}
#[test]
fn directory_pair_updates_children_without_inventing_an_edit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    let db = tmp.path().join("db");
    let old = root.join("one");
    let new = root.join("sub/two");
    fs::create_dir_all(old.join("nested")).unwrap();
    fs::create_dir_all(new.parent().unwrap()).unwrap();
    scene(&old.join("a.tscn"), "first");
    scene(&old.join("nested/b.tscn"), "second");
    scene(&old.join("private.tscn"), "excluded");
    let excluded = ["one/private.tscn".into(), "sub/two/private.tscn".into()];
    let mut t = Tracker::with_key(&root, &db, &excluded, KEY).unwrap();
    t.reconcile().unwrap();
    let store = Store::open(&db, &root, KEY).unwrap();
    let ids = |name: &str| store.head(name).unwrap().map(|h| h.id);
    let a = ids("one/a.tscn").unwrap();
    let b = ids("one/nested/b.tscn").unwrap();
    assert!(!t.location_changed());
    fs::rename(&old, &new).unwrap();
    settle(&mut t);
    assert_eq!(ids("sub/two/a.tscn"), Some(a));
    assert_eq!(ids("sub/two/nested/b.tscn"), Some(b));
    assert_eq!(ids("one/a.tscn"), None);
    assert_eq!(ids("one/nested/b.tscn"), None);
    assert_eq!(ids("sub/two/private.tscn"), None);
    assert!(t.location_changed());
    assert!(!t.location_changed());
    assert_eq!(t.rows().unwrap().len(), 2);
    scene(&new.join("nested/b.tscn"), "updated");
    settle(&mut t);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2]["previous"], b);
    assert_eq!(rows[2]["relative"], "sub/two/nested/b.tscn");
    assert!(!t.location_changed());
    drop(t);
    let mut t = Tracker::with_key(&root, &db, &excluded, KEY).unwrap();
    t.reconcile().unwrap();
    assert_eq!(t.rows().unwrap().len(), 3);
}

#[test]
fn immediate_edit_follows_the_same_child_but_copy_and_recreated_parent_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    let old = root.join("before");
    let moved = root.join("after");
    let db = tmp.path().join("db");
    fs::create_dir_all(&old).unwrap();
    scene(&old.join("file.tscn"), "first");
    let mut t = Tracker::with_key(&root, &db, &[], KEY).unwrap();
    t.reconcile().unwrap();
    fs::rename(&old, &moved).unwrap();
    scene(&moved.join("file.tscn"), "edited");
    settle(&mut t);
    assert_eq!(t.rows().unwrap()[1]["previous"], 1);
    assert!(t.location_changed());
    fs::create_dir(&old).unwrap();
    fs::copy(moved.join("file.tscn"), old.join("file.tscn")).unwrap();
    settle(&mut t);
    assert!(t.rows().unwrap()[2]["previous"].is_null());
    assert!(!t.location_changed());
    let other = root.join("other");
    fs::rename(&moved, &other).unwrap();
    fs::create_dir(&moved).unwrap();
    settle(&mut t);
    assert!(!t.location_changed());
    t.reconcile().unwrap();
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(rows[3]["previous"].is_null());
}

#[test]
fn replacement_of_the_nested_parent_disqualifies_the_folder_hint() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    let old = root.join("before");
    let moved = root.join("after");
    fs::create_dir_all(old.join("nested")).unwrap();
    scene(&old.join("nested/example.tscn"), "original");
    let mut t = Tracker::with_key(&root, &tmp.path().join("db"), &[], KEY).unwrap();
    t.reconcile().unwrap();
    fs::rename(&old, &moved).unwrap();
    let original_parent = tmp.path().join("detached");
    fs::rename(moved.join("nested"), &original_parent).unwrap();
    fs::create_dir(moved.join("nested")).unwrap();
    fs::rename(
        original_parent.join("example.tscn"),
        moved.join("nested/example.tscn"),
    )
    .unwrap();
    settle(&mut t);
    t.reconcile().unwrap();
    assert!(!t.location_changed());
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[1]["previous"].is_null());
}

#[test]
fn intermediate_locations_survive_round_trip_and_do_not_follow_a_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("project");
    for name in ["one", "two", "three"] {
        fs::create_dir_all(root.join(name)).unwrap();
    }
    let a = root.join("one/shared.tscn");
    let b = root.join("two/shared.tscn");
    let c = root.join("three/shared.tscn");
    scene(&a, "start");
    let start = || Tracker::with_key(&root, &base.join("db"), &[], KEY).unwrap();
    let mut t = start();
    t.reconcile().unwrap();
    let original = t.rows().unwrap()[0]["record"].clone();
    for (from, to) in [(&a, &b), (&b, &c), (&c, &a)] {
        fs::rename(from, to).unwrap();
        settle(&mut t);
        assert!(t.location_changed());
        assert_eq!(t.rows().unwrap().len(), 1);
    }
    fs::copy(&a, &b).unwrap();
    settle(&mut t);
    drop(t);
    let mut t = start();
    t.reconcile().unwrap();
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["record"], original);
    assert_eq!(rows[0]["relative"], "one/shared.tscn");
    assert!(rows[0].get("currentRelative").is_none());
    assert_eq!(
        rows[0]["priorRelatives"],
        serde_json::json!(["two/shared.tscn", "three/shared.tscn"])
    );
    assert!(rows[1]["previous"].is_null());
    assert!(rows[1].get("priorRelatives").is_none());
    drop(t);
    let reopened = Tracker::with_key(&root, &base.join("db"), &["TWO".into()], KEY).unwrap();
    let filtered = reopened.rows().unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(
        filtered[0]["priorRelatives"],
        serde_json::json!(["three/shared.tscn"])
    );
}

#[test]
#[ignore = "macOS native event and encrypted inventory across the old 256-file limit"]
fn large_folder_commits_once_and_keeps_every_head_across_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    let src = root.join("books");
    let dst = root.join("archive/books");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    let db = base.join("db");
    for i in 0..320 {
        scene(&src.join(format!("{i}.tscn")), "a");
    }
    let start = || Tracker::with_key(&root, &db, &[], KEY).unwrap();
    let mut t = start();
    t.reconcile().unwrap();
    let first = t.rows().unwrap();
    assert_eq!(first.len(), 320);
    let now = Instant::now();
    fs::rename(&src, &dst).unwrap();
    while !t.location_changed() {
        assert!(now.elapsed() < Duration::from_secs(15));
        t.tick(Duration::from_millis(20)).unwrap();
    }
    eprintln!(
        "folder_commit_320_ms={} pending={}",
        now.elapsed().as_millis(),
        t.pending()
    );
    // Drop before per-file rechecks. The new location must be all or none.
    drop(t);
    let db_read =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let n: i64 = db_read
        .query_row("SELECT count(*) FROM live_folder_moves", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1);
    let mut t = start();
    t.reconcile().unwrap();
    let after = t.rows().unwrap();
    assert_eq!(after.len(), 320);
    for (a, b) in first.iter().zip(&after) {
        assert_eq!(a["id"], b["id"]);
        assert_eq!(a["record"], b["record"]);
        assert_eq!(
            b["currentRelative"],
            format!("archive/{}", a["relative"].as_str().unwrap())
        );
    }
    scene(&dst.join("10.tscn"), "edited");
    t.reconcile().unwrap();
    let before = first
        .iter()
        .find(|r| r["relative"] == "books/10.tscn")
        .unwrap();
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 321);
    assert_eq!(rows[320]["previous"], before["id"]);
}

#[test]
fn decomposed_event_names_preserve_the_spelling_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    let db = tmp.path().join("db");
    let old = root.join("한글");
    let new = root.join("café");
    fs::create_dir_all(&old).unwrap();
    scene(&old.join("장면.tscn"), "first");
    let mut t = Tracker::with_key(&root, &db, &[], KEY).unwrap();
    t.reconcile().unwrap();
    let id = t.rows().unwrap()[0]["id"].clone();
    fs::rename(&old, &new).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1);
    let path = new.join("다음.tscn");
    fs::rename(new.join("장면.tscn"), &path).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1);
    scene(&path, "edit");
    settle(&mut t);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["previous"], id);
    assert_eq!(rows[1]["relative"], "café/다음.tscn");
}
