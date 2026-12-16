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
