//! A v2 copy owns the jobs. The live v1 database remains closed and unchanged.
use hhh_core::{
    store::{migration, queue::Queue},
    watch::Tracker,
};
use rusqlite::Connection;
use std::{fs, path::PathBuf};

const KEY: [u8; 32] = [77; 32];

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("root");
    fs::create_dir(&root).unwrap();
    let source = dir.path().join("v1");
    let copy = dir.path().join("v2");
    let file = root.join("private-work.tscn");
    fs::write(
        &file,
        "[gd_scene format=3]\n[node name=\"private-art\" type=\"Node2D\"]\n",
    )
    .unwrap();
    let mut tracker = Tracker::with_key(&root, &source, &[], KEY).unwrap();
    tracker.reconcile().unwrap();
    drop(tracker);
    migration::prepare_copy(&source, &copy, KEY).unwrap();
    assert!(Queue::resume(&copy, file.parent().unwrap(), KEY).is_err());
    assert_eq!(migration::backfill(&copy, KEY, 8), Ok(1));
    (dir, copy, file)
}

#[test]
fn superseded_restart_and_double_finish() {
    let (_dir, copy, file) = fixture();
    let mut queue = Queue::resume(&copy, file.parent().unwrap(), KEY).unwrap();
    assert!(queue.admit(&copy, 0).is_err());
    queue.admit(&file, 10).unwrap();
    assert!(queue.claim(9).unwrap().is_none());
    let old = queue.claim(10).unwrap().unwrap();
    assert_eq!(old.path(), file);
    queue.admit(&file, 11).unwrap();
    assert_eq!(queue.finish(&old), Err("stale"));
    let later = queue.claim(11).unwrap().unwrap();
    assert!(queue.claim(12).unwrap().is_none());
    drop(queue);
    assert!(Queue::resume(&copy, file.parent().unwrap(), [0; 32]).is_err());
    let mut queue = Queue::resume(&copy, file.parent().unwrap(), KEY).unwrap();
    let resumed = queue.claim(12).unwrap().unwrap();
    assert_eq!(queue.finish(&later), Err("stale"));
    queue.finish(&resumed).unwrap();
    assert_eq!(queue.finish(&resumed), Err("stale"));
    drop(queue);
    let db = Connection::open(&copy).unwrap();
    for (query, want) in [
        ("SELECT count(*) FROM analysis_jobs", 0),
        ("SELECT count(*) FROM versions", 1),
        ("SELECT count(*) FROM tracking_events", 2),
    ] {
        assert_eq!(
            db.query_row(query, [], |r| r.get::<_, i64>(0)).unwrap(),
            want
        );
    }
    for secret in ["private-art", "private-work"] {
        assert!(
            !fs::read(&copy)
                .unwrap()
                .windows(secret.len())
                .any(|s| s == secret.as_bytes())
        );
    }
}

#[test]
fn failed_enqueue_never_orphans_an_event() {
    let (_dir, copy, file) = fixture();
    Connection::open(&copy).unwrap().execute_batch("CREATE TRIGGER stop_insert BEFORE INSERT ON analysis_jobs BEGIN SELECT RAISE(ABORT,'fail'); END;").unwrap();
    let mut queue = Queue::resume(&copy, file.parent().unwrap(), KEY).unwrap();
    assert!(queue.admit(&file, 1).is_err());
    drop(queue);
    let db = Connection::open(&copy).unwrap();
    assert_eq!(
        db.query_row("SELECT next_seq FROM tracking_meta", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM tracking_events", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn retries_and_dropped_jobs_are_bounded() {
    let (_dir, copy, file) = fixture();
    let mut queue = Queue::resume(&copy, file.parent().unwrap(), KEY).unwrap();
    queue.admit(&file, 0).unwrap();
    for now in 0..6 {
        let t = queue.claim(now).unwrap().unwrap();
        queue.retry(&t, now + 1).unwrap();
        assert_eq!(queue.finish(&t), Err("stale"));
        assert!(queue.claim(now).unwrap().is_none());
    }
    assert!(queue.claim(6).unwrap().is_none());
    assert!(queue.needs_scan().unwrap());
}

#[test]
fn superseded_head_cannot_acknowledge_or_block_other_work() {
    let (_dir, copy, file) = fixture();
    // Simulate a concurrent writer advancing the expected basis in the small
    // interval between claim and finish, inside the exclusive writer.
    Connection::open(&copy)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER change_basis AFTER UPDATE OF state ON analysis_jobs
         WHEN new.state='checking' BEGIN
             UPDATE analysis_jobs SET expected_head=NULL WHERE seq=new.seq;
         END;",
        )
        .unwrap();
    let root = file.parent().unwrap();
    let mut queue = Queue::resume(&copy, root, KEY).unwrap();
    assert!(Queue::resume(&copy, root, KEY).is_err());
    queue.admit(&file, 0).unwrap();
    let claimed = queue.claim(0).unwrap().unwrap();
    assert_eq!(queue.finish(&claimed), Err("stale"));
    let other = root.join("second.tscn");
    fs::write(&other, b"synthetic").unwrap();
    queue.admit(&other, 0).unwrap();
    let ready = queue.claim(0).unwrap().unwrap();
    assert_eq!(ready.path(), other);
    queue.finish(&ready).unwrap();
}

#[test]
fn a_missing_path_does_not_starve_the_next_ticket() {
    let (_dir, copy, file) = fixture();
    let root = file.parent().unwrap();
    let mut queue = Queue::resume(&copy, root, KEY).unwrap();
    queue.admit(&file, 0).unwrap();
    let other = root.join("second.tscn");
    fs::write(&other, b"synthetic").unwrap();
    queue.admit(&other, 0).unwrap();
    fs::remove_file(&file).unwrap();
    assert_eq!(queue.claim(0).err(), Some("rescan"));
    let next = queue.claim(0).unwrap().unwrap();
    assert_eq!(next.path(), other);
    queue.finish(&next).unwrap();
}

#[test]
fn running_a_copy_does_not_waive_verification_of_its_imported_rows() {
    let (_temp, copy, file) = fixture();
    let root = file.parent().unwrap();
    drop(Queue::resume(&copy, root, KEY).unwrap());
    assert!(migration::read_status(&copy, KEY).unwrap().forward_only);
    let db = Connection::open(&copy).unwrap();
    assert_eq!(
        db.execute("UPDATE versions SET path_key=zeroblob(32)", [])
            .unwrap(),
        1
    );
    drop(db);
    assert!(migration::read_status(&copy, KEY).is_err());
    assert!(migration::read_rows(&copy, KEY).is_err());
    assert!(Queue::resume(&copy, root, KEY).is_err());
}
