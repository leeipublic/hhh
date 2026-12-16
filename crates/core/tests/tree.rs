//! Recovery rehearsals keep the encrypted database at its original path.
use hhh_core::{
    scope::Scope,
    store::{
        Store, database_root,
        migration::{self, rebind_root},
        queue::Queue,
    },
    watch::Tracker,
};
use std::{fs, path::PathBuf};
const KEY: [u8; 32] = [63; 32];

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, u64) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let source = dir.path().join("source");
    let copy = dir.path().join("copy");
    drop(Tracker::with_key(&root, &source, &["private".into()], KEY).unwrap());
    // Observe the completed scan without creating an unscanned owner.
    let epoch = rusqlite::Connection::open(&source)
        .unwrap()
        .query_row("SELECT epoch FROM roots WHERE id=1", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
        .try_into()
        .unwrap();
    migration::prepare_copy(&source, &copy, KEY).unwrap();
    (dir, root, copy, epoch)
}

#[test]
fn renamed_root_requires_explicit_selection_and_keeps_old_exclusions() {
    let (_dir, root, copy, epoch) = setup();
    let moved = root.with_file_name("Néw-Root");
    let old = root.join("first.tscn");
    fs::write(&old, b"fixture").unwrap();
    let mut queue = Queue::resume(&copy, &root, KEY).unwrap();
    queue.admit(&old, 1).unwrap();
    let ticket = queue.claim(1).unwrap().unwrap();
    drop(queue);
    fs::rename(&root, &moved).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(Queue::resume(&copy, &root, KEY).is_err());
    let wrong = Scope::new(&root, &[]).unwrap();
    assert_eq!(
        rebind_root(&copy, KEY, epoch, &wrong, &[]),
        Err("root_changed")
    );
    let selected = Scope::new(&moved, &["more".into()]).unwrap();
    for conflict in [
        moved.join("sub"),
        moved.parent().unwrap().to_owned(),
        moved.with_file_name("ne\u{301}w-root"),
    ] {
        assert_eq!(
            rebind_root(&copy, KEY, epoch, &selected, &[conflict]),
            Err("overlap")
        );
    }
    assert_eq!(database_root(&copy, KEY).unwrap(), root);
    assert_eq!(
        rebind_root(&copy, KEY, epoch, &selected, &[]),
        Ok(epoch + 1)
    );
    assert_eq!(database_root(&copy, KEY).unwrap(), moved);
    assert_eq!(rebind_root(&copy, KEY, epoch, &selected, &[]), Err("stale"));
    let mut resumed = Queue::resume(&copy, &moved, KEY).unwrap();
    assert_eq!(resumed.finish(&ticket), Err("stale"));
    assert!(resumed.claim(2).unwrap().is_none());
    assert!(resumed.needs_scan().unwrap());
    for name in ["private", "more"] {
        let path = moved.join(name);
        fs::create_dir(&path).unwrap();
        let file = path.join("secret.tscn");
        fs::write(&file, b"hidden").unwrap();
        assert_eq!(resumed.admit(&file, 1), Err("outside_scope"));
    }
    resumed.admit(&moved.join("first.tscn"), 1).unwrap();
}

#[test]
fn failed_rebind_rolls_back_path_epoch_and_pending_work() {
    let (_dir, root, copy, epoch) = setup();
    let file = root.join("note.tscn");
    fs::write(&file, b"test").unwrap();
    Queue::resume(&copy, &root, KEY)
        .unwrap()
        .admit(&file, 0)
        .unwrap();
    let moved = root.with_file_name("moved");
    fs::rename(&root, &moved).unwrap();
    let selected = Scope::new(&moved, &[]).unwrap();
    rusqlite::Connection::open(&copy).unwrap().execute_batch(
        "CREATE TRIGGER fail_rebind BEFORE UPDATE ON tracking_meta BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
    assert!(rebind_root(&copy, KEY, epoch, &selected, &[]).is_err());
    assert_eq!(database_root(&copy, KEY).unwrap(), root);
    let db = rusqlite::Connection::open(&copy).unwrap();
    assert_eq!(
        db.query_row("SELECT epoch FROM roots", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        epoch as i64
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM analysis_jobs", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn offline_v1_rebind_keeps_db_path_and_verified_recovery_copy() {
    use hhh_core::store::migration::rebind_v1;
    let (dir, root, _, epoch) = setup();
    let db = dir.path().join("source");
    let backup = dir.path().join("restore");
    let moved = root.with_file_name("moved");
    fs::rename(&root, &moved).unwrap();
    let selected = Scope::new(&moved, &["new".into()]).unwrap();
    let busy = Store::open(&db, &root, KEY).unwrap();
    assert!(rebind_v1(&db, &backup, KEY, epoch, &selected, &[]).is_err());
    assert!(!backup.exists());
    drop(busy);
    assert!(
        rebind_v1(
            &db,
            &moved.join("private.sqlite"),
            KEY,
            epoch,
            &selected,
            &[]
        )
        .is_err()
    );
    assert_eq!(
        rebind_v1(&db, &backup, KEY, epoch, &selected, &[]),
        Ok(epoch + 1)
    );
    assert_eq!(database_root(&backup, KEY).unwrap(), root);
    assert_eq!(database_root(&db, KEY).unwrap(), moved);
    assert!(Store::open(&db, &root, KEY).is_err());
    let mut store = Store::open(&db, &moved, KEY).unwrap();
    assert!(store.recover_intents(epoch + 1).unwrap().is_empty());
    for name in ["new/c.tscn", "private/c.tscn"] {
        assert_eq!(store.admit_intent(epoch + 1, name), Err("outside_scope"));
    }
    assert!(store.admit_intent(epoch + 1, "allowed.tscn").is_ok());
}

#[test]
fn v1_failed_grant_write_remains_recoverable() {
    use hhh_core::store::migration::rebind_v1;
    let (dir, root, _, epoch) = setup();
    let db = dir.path().join("source");
    let backup = dir.path().join("restore");
    let moved = root.with_file_name("moved");
    fs::rename(&root, &moved).unwrap();
    let selected = Scope::new(&moved, &[]).unwrap();
    rusqlite::Connection::open(&db).unwrap().execute_batch(
        "CREATE TRIGGER fail_grant AFTER UPDATE ON roots BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(rebind_v1(&db, &backup, KEY, epoch, &selected, &[]).is_err());
    assert_eq!(database_root(&backup, KEY).unwrap(), root);
    assert_eq!(database_root(&db, KEY).unwrap(), root);
}
