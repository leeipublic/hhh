use hhh_core::{
    export::digest,
    scope::Scope,
    store::{Commit, Store, migration, queue::Queue},
    watch::Tracker,
};
use notify::{
    Event, EventKind,
    event::{ModifyKind, RenameMode},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const KEY: [u8; 32] = [58; 32];
pub fn pair(from: &Path, to: &Path) -> Event {
    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
        .add_path(from.to_owned())
        .add_path(to.to_owned())
}

pub fn fixture(count: i64) -> (tempfile::TempDir, Queue, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let source = dir.path().join("source");
    let copy = dir.path().join("copy");
    drop(Tracker::with_key(&root, &source, &["private".into()], KEY).unwrap());
    let mut store = Store::open(&source, &root, KEY).unwrap();
    let epoch = store.begin_epoch().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    for i in 1..=count {
        let path = root.join(format!("{i}.tscn"));
        fs::write(
            &path,
            b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
        )
        .unwrap();
        let opened = scope.open(&path).unwrap();
        let id = store
            .commit(Commit {
                epoch,
                relative: &opened.relative,
                identity: &opened.identity,
                hash: &digest(&opened.file).unwrap(),
                previous: None,
                record: &serde_json::Value::Null,
                tokens: None,
            })
            .unwrap();
        assert_eq!(id, Some(i));
    }
    // The fixture writes every synthetic child under this new owner.
    assert_eq!(scope.files().unwrap().len(), count as usize);
    store.set_scan_dirty(epoch, false).unwrap();
    drop(store);
    migration::prepare_copy(&source, &copy, KEY).unwrap();
    assert_eq!(migration::backfill(&copy, KEY, 1024), Ok(count as usize));
    let queue = Queue::resume(&copy, &root, KEY).unwrap();
    (dir, queue, root)
}
