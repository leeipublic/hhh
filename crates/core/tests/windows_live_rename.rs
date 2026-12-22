#![cfg(windows)]
use hhh_core::watch::Tracker;
use std::{
    fs,
    time::{Duration, Instant},
};

fn settle(t: &mut Tracker) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1600) || t.pending() > 0 {
        assert!(start.elapsed() < Duration::from_secs(20));
        t.tick(Duration::from_millis(30)).unwrap();
    }
}
#[test]
fn proven_live_moves_keep_a_single_history_and_copies_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("draft");
    fs::create_dir_all(root.join("inner")).unwrap();
    let mut t = Tracker::with_key(&root, &base.join("db"), &[], [36; 32]).unwrap();
    t.reconcile().unwrap();
    let a = root.join("a.tscn");
    let b = root.join("b.tscn");
    let c = root.join("inner/c.tscn");
    fs::write(
        &a,
        b"[gd_scene format=3]\n[node name=\"a\" type=\"Node\"]\n",
    )
    .unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1);
    fs::rename(&a, &b).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1, "rename added a second baseline");
    assert!(t.location_changed());
    fs::rename(&b, &c).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1);
    assert!(t.location_changed());
    fs::copy(&c, &a).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 2);
    assert!(!t.location_changed());
    // Unrelated replacement with the same bytes and a different file ID.
    fs::remove_file(&a).unwrap();
    fs::copy(&c, root.join("other.tscn")).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 3);
    assert!(!t.location_changed());
}

#[test]
fn a_live_temp_save_needs_a_complete_chain_and_an_existing_head() {
    use hhh_core::store::Store;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("draft");
    fs::create_dir_all(root.join("inner")).unwrap();
    let db = base.join("db");
    let mut t = Tracker::with_key(&root, &db, &[], [37; 32]).unwrap();
    let store = Store::open(&db, &root, [37; 32]).unwrap();
    let conn =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let old = b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n";
    let new = b"[gd_scene format=3]\n[node name=\"B\" type=\"Node\"]\n";
    let names = [
        "live.tscn",
        "direct.tscn",
        "stale.tscn",
        "other.tscn",
        "copy.tscn",
        "disabled.tscn",
    ];
    for name in names {
        fs::write(root.join(name), old).unwrap();
    }
    fs::write(root.join("stale.tmp"), new).unwrap();
    settle(&mut t);
    let id = |name| store.head(name).unwrap().unwrap().id;
    let before = names.map(id);
    let swap = |from: &str, dest: &str| {
        fs::write(root.join(from), new).unwrap();
        fs::rename(root.join(from), root.join(dest)).unwrap();
    };
    swap("new.tmp", names[0]);
    fs::remove_file(root.join(names[1])).unwrap();
    fs::write(root.join(names[1]), new).unwrap();
    fs::rename(root.join("stale.tmp"), root.join(names[2])).unwrap();
    swap("inner/cross.tmp", names[3]);
    swap("copy.bak", names[4]);
    settle(&mut t);
    t.disable_replacement_links();
    swap("disabled.tmp", names[5]);
    settle(&mut t);
    for (index, name) in names.iter().enumerate() {
        let now = id(name);
        assert_ne!(now, before[index], "{name}");
        let previous: Option<i64> = conn
            .query_row("SELECT previous FROM versions WHERE id=?", [now], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(previous, (index == 0).then_some(before[index]), "{name}");
    }
}

#[test]
fn changed_bytes_before_the_quiet_period_do_not_inherit_a_save_time() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("draft");
    fs::create_dir(&root).unwrap();
    let mut t = Tracker::with_key(&root, &base.join("db"), &[], [38; 32]).unwrap();
    let path = root.join("fast.tscn");
    fs::write(
        &path,
        b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while t.pending() == 0 {
        assert!(Instant::now() < deadline);
        t.tick(Duration::from_millis(10)).unwrap();
    }
    let rewrite = Instant::now();
    fs::write(
        &path,
        b"[gd_scene format=3]\n[node name=\"second\" type=\"Node\"]\n",
    )
    .unwrap();
    let mut saves = Vec::new();
    while t.pending() > 0 || rewrite.elapsed() < Duration::from_millis(1600) {
        assert!(Instant::now() < deadline);
        t.tick(Duration::from_millis(30)).unwrap();
        if let Some(saved) = t.take_saved() {
            saves.push(saved);
        }
    }
    assert_eq!(saves.len(), 1);
    assert!(saves[0].received.is_some_and(|at| at >= rewrite));
}
