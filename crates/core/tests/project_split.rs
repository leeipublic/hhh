use hhh_core::{
    scope::Scope,
    store::{Store, delegation::Delegation},
};
use std::{fs, path::PathBuf};
#[test]
fn split_keeps_manual_exclusions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("parent");
    let child = root.join("book");
    fs::create_dir_all(&child).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [45; 32];
    let db = tmp.path().join("parent.sqlite");
    let mut s = Store::open(&db, &root, key).unwrap();
    let id = scope.root_identity().unwrap();
    s.bind_scope(id.clone(), &["private".into()]).unwrap();
    let d = Delegation {
        child_id: "b".repeat(64),
        identity: Scope::new(&child, &[]).unwrap().root_identity().unwrap(),
        revision: 9,
        relative: "book".into(),
    };
    s.prepare_split(&d).unwrap();
    assert_eq!(s.exclusions().unwrap(), [PathBuf::from("private")]);
    s.confirm_split(&d).unwrap();
    assert_eq!(s.exclusions().unwrap().len(), 2);
    drop(s);
    let mut s = Store::open(&db, &root, key).unwrap();
    assert_eq!(s.delegations().unwrap(), std::slice::from_ref(&d));
    s.bind_scope(id, &["extra".into()]).unwrap();
    s.retire_split(&d, true).unwrap();
    assert_eq!(
        s.exclusions().unwrap(),
        [PathBuf::from("private"), PathBuf::from("extra")]
    );
    assert!(
        s.prepare_split(&Delegation {
            relative: "private".into(),
            ..d
        })
        .is_err()
    );
}
#[test]
fn split_preserves_history() {
    use hhh_core::watch::Tracker;
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("parent");
    let child = root.join("book");
    fs::create_dir_all(&child).unwrap();
    fs::write(
        child.join("scene.tscn"),
        b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
    )
    .unwrap();
    let db = tmp.path().join("test.sqlite");
    let key = [93; 32];
    let identity = |p: &std::path::Path| Scope::new(p, &[]).unwrap().root_identity().unwrap();
    let ready = |p: &std::path::Path, db: &std::path::Path| {
        let mut t = Tracker::start_selected_using(p, db, &[], &identity(p), |_| Ok(key)).unwrap();
        t.prepare_recording().unwrap();
        let at = Instant::now();
        while !t.prepared() {
            t.tick(Duration::from_millis(10)).unwrap();
            assert!(at.elapsed() < Duration::from_secs(12));
        }
        t.activate_recording().unwrap();
        t.bind_session("one").unwrap();
        t
    };
    let mut t = ready(&root, &db);
    assert_eq!(t.rows().unwrap().len(), 1);
    t.release_inventory();
    drop(t);
    let mut store = Store::open(&db, &root, key).unwrap();
    let d = Delegation {
        child_id: "b".repeat(64),
        identity: identity(&child),
        revision: 1,
        relative: "book".into(),
    };
    store.prepare_split(&d).unwrap();
    store.confirm_split(&d).unwrap();
    assert_eq!(store.rows().unwrap().len(), 1);
    let mut a = ready(&root, &db);
    let mut b = ready(&child, &tmp.path().join("child.sqlite"));
    fs::write(
        child.join("scene.tscn"),
        b"[gd_scene format=3]\n[node name=\"B\" type=\"Node\"]\n",
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        for t in [&mut a, &mut b] {
            t.tick(Duration::from_millis(4)).unwrap();
        }
    }
    assert_eq!(a.rows().unwrap().len(), 1);
    assert_eq!(b.rows().unwrap().len(), 2);
}
