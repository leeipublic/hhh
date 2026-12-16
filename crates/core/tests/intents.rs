//! Live recheck tickets use a v1-compatible extension, without rewriting history.
use hhh_core::{
    store::{Commit, Store, queue::finish_intent},
    watch::Tracker,
};
use rusqlite::{Connection, params};
use std::{fs, path::PathBuf};

const KEY: [u8; 32] = [92; 32];
fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, Store, u64) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let path = temp.path().join("project");
    drop(Tracker::with_key(&root, &path, &["excluded".into()], KEY).unwrap());
    let mut store = Store::open(&path, &root, KEY).unwrap();
    let epoch = store.begin_epoch().unwrap();
    assert_eq!(store.recover_intents(epoch), Ok(vec![]));
    (temp, root, path, store, epoch)
}

#[test]
fn fresh_epoch_reissues_only_the_newest_in_scope_intents() {
    let (temp, root, path, mut store, epoch) = fixture();
    for relative in [
        "private-plan.tmp",
        "../escape.tscn",
        "excluded/a.tscn",
        "/outside.tscn",
        "ignored.xyz",
    ] {
        assert!(store.admit_intent(epoch, relative).is_err());
    }
    let one = store.admit_intent(epoch, "private-plan.tscn").unwrap();
    let two = store.admit_intent(epoch, "private-plan.tscn").unwrap();
    let other = store.admit_intent(epoch, "other.tscn").unwrap();
    assert!(one < two && two < other);
    store.abandon_intent(epoch, one).unwrap();
    for file in fs::read_dir(temp.path()).unwrap() {
        let p = file.unwrap().path();
        if p.is_file() {
            assert!(
                !fs::read(p)
                    .unwrap()
                    .windows(12)
                    .any(|s| s == b"private-plan")
            );
        }
    }
    let mut reopened = Store::open(&path, &root, KEY).unwrap();
    let fresh = reopened.begin_epoch().unwrap();
    let jobs = reopened.recover_intents(fresh).unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].0, PathBuf::from("private-plan.tscn"));
    assert_eq!(jobs[1].0, PathBuf::from("other.tscn"));
    assert!(jobs[0].1 > other);
    assert_eq!(store.admit_intent(epoch, "other.tscn"), Err("stale"));
    assert_eq!(store.recover_intents(epoch), Err("stale"));
    assert_eq!(reopened.recover_intents(fresh).unwrap(), jobs);
    reopened.abandon_intent(fresh, jobs[1].1).unwrap();
    assert_eq!(reopened.recover_intents(fresh).unwrap(), jobs[..1]);
}

#[test]
fn ticket_and_version_share_a_transaction_and_a_basis() {
    let (_temp, _root, path, mut store, epoch) = fixture();
    let name = "story.tscn";
    let first = store.admit_intent(epoch, name).unwrap();
    let second = store.admit_intent(epoch, name).unwrap();
    let mut db = Connection::open(&path).unwrap();
    let tag: [u8; 32] = db
        .query_row("SELECT path_key FROM live_intents", [], |r| r.get(0))
        .unwrap();
    {
        let tx = db.transaction().unwrap();
        assert_eq!(finish_intent(&tx, epoch, first, &tag, None), Err("stale"));
        assert_eq!(
            finish_intent(&tx, epoch, second, &[1; 32], None),
            Err("stale")
        );
        assert_eq!(
            finish_intent(&tx, epoch, second, &tag, Some(1)),
            Err("stale")
        );
        finish_intent(&tx, epoch, second, &tag, None).unwrap();
        assert_eq!(finish_intent(&tx, epoch, second, &tag, None), Err("stale"));
        tx.rollback().unwrap();
    }
    assert_eq!(store.recover_intents(epoch).unwrap().len(), 1);
    let id = store
        .commit(Commit {
            epoch,
            relative: name,
            identity: "a",
            hash: "a",
            previous: None,
            record: &serde_json::Value::Null,
            tokens: None,
        })
        .unwrap()
        .unwrap();
    {
        let tx = db.transaction().unwrap();
        assert_eq!(
            finish_intent(&tx, epoch, second, &tag, Some(id)),
            Err("stale")
        );
    }
    let latest = store.admit_intent(epoch, name).unwrap();
    let tx = db.transaction().unwrap();
    finish_intent(&tx, epoch, latest, &tag, Some(id)).unwrap();
    tx.commit().unwrap();
    assert!(store.recover_intents(epoch).unwrap().is_empty());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(store.rows().unwrap().len(), 1);
}

#[test]
fn rollback_preserves_prior_job_and_a_new_exclusion_suppresses_recovery() {
    let (_temp, root, path, mut store, epoch) = fixture();
    let first = store
        .admit_intent(
            epoch,
            &"draft/a.tscn".replace('/', std::path::MAIN_SEPARATOR_STR),
        )
        .unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER ticket_fail BEFORE UPDATE OF payload ON live_intents BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(
        store
            .admit_intent(
                epoch,
                &"draft/a.tscn".replace('/', std::path::MAIN_SEPARATOR_STR)
            )
            .is_err()
    );
    assert_eq!(
        db.query_row("SELECT seq FROM live_intents", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        first
    );
    db.execute_batch("DROP TRIGGER ticket_fail").unwrap();
    drop(store);
    drop(Tracker::with_key(&root, &path, &["draft".into()], KEY).unwrap());
    let mut reopened = Store::open(&path, &root, KEY).unwrap();
    let fresh = reopened.begin_epoch().unwrap();
    assert!(reopened.recover_intents(fresh).unwrap().is_empty());
    assert_eq!(
        db.query_row("SELECT count(*) FROM live_intents", params![], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn claims_are_single_use_and_retries_are_bounded() {
    let (_temp, _root, path, mut store, epoch) = fixture();
    assert!(store.owns_epoch(epoch).unwrap());
    store.set_scan_dirty(epoch, false).unwrap();
    assert!(!store.queue_status().unwrap().dirty);
    let name = "absent.tscn";
    let seq = store.admit_intent(epoch, name).unwrap();
    assert_eq!(store.set_scan_dirty(epoch, false), Err("pending"));
    assert_eq!(store.claim_intent(epoch, seq, "other.tscn"), Err("stale"));
    for attempts in 0..=5 {
        assert_eq!(store.retry_intent(epoch, seq), Err("stale"));
        assert_eq!(store.claim_intent(epoch, seq, name), Ok(attempts));
        assert_eq!(store.claim_intent(epoch, seq, name), Err("stale"));
        if attempts < 5 {
            store.retry_intent(epoch, seq).unwrap();
        }
    }
    assert_eq!(store.retry_intent(epoch, seq), Err("rescan"));
    assert_eq!(store.queue_status().unwrap().pending, 0);
    assert!(store.queue_status().unwrap().dirty);
    store.set_scan_dirty(epoch, false).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch("UPDATE live_scan_state SET payload=zeroblob(29)")
        .unwrap();
    assert!(store.queue_status().unwrap().dirty);
    db.execute_batch("DELETE FROM live_scan_state").unwrap();
    assert!(store.queue_status().unwrap().dirty);
    let fresh = store.begin_epoch().unwrap();
    assert!(!store.owns_epoch(epoch).unwrap());
    assert_eq!(store.renew_epoch(epoch), Err("stale"));
    assert!(store.owns_epoch(fresh).unwrap());
    assert_eq!(store.renew_epoch(fresh), Ok(fresh + 1));
    assert!(!store.owns_epoch(fresh).unwrap());
    assert_eq!(store.set_scan_dirty(epoch, false), Err("stale"));
}

#[test]
fn same_epoch_abandoned_claim_head_change_and_legacy_state_reissue() {
    let (_temp, _root, path, mut store, epoch) = fixture();
    let name = "draft.tscn";
    let first = store.admit_intent(epoch, name).unwrap();
    store.claim_intent(epoch, first, name).unwrap();
    let next = store.recover_intents(epoch).unwrap()[0].1;
    assert!(next > first);
    store
        .commit(Commit {
            epoch,
            relative: name,
            identity: "file",
            hash: "digest",
            previous: None,
            record: &serde_json::Value::Null,
            tokens: None,
        })
        .unwrap();
    assert_eq!(store.claim_intent(epoch, next, name), Err("stale"));
    let updated = store.recover_intents(epoch).unwrap()[0].1;
    assert!(updated > next);
    let db = Connection::open(path).unwrap();
    db.execute_batch("DELETE FROM live_job_state").unwrap();
    assert_eq!(store.claim_intent(epoch, updated, name), Err("stale"));
    let legacy = store.recover_intents(epoch).unwrap()[0].1;
    assert!(legacy > updated);
    db.execute_batch("UPDATE live_intents SET payload=zeroblob(length(payload))")
        .unwrap();
    assert_eq!(store.claim_intent(epoch, legacy, name), Err("decrypt"));
    assert_eq!(store.recover_intents(epoch), Err("decrypt"));
}

#[test]
fn killed_worker_recovers_only_the_newest_generation() {
    const CHILD: &str = "HHH_INTENT_KILL_FIXTURE";
    let name = "draft.tscn";
    if let Ok(value) = std::env::var(CHILD) {
        let epoch = value.parse().unwrap();
        let dir = std::env::current_dir().unwrap().canonicalize().unwrap();
        let mut store = Store::open(&dir.join("project"), &dir.join("input"), KEY).unwrap();
        let seq = store.admit_intent(epoch, name).unwrap();
        store.claim_intent(epoch, seq, name).unwrap();
        store.retry_intent(epoch, seq).unwrap();
        assert_eq!(store.claim_intent(epoch, seq, name), Ok(1));
        fs::write("preparing", seq.to_string()).unwrap();
        fs::rename("preparing", "ready").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(30));
        panic!("parent failed to terminate worker");
    }
    let (temp, root, path, mut store, epoch) = fixture();
    store.set_scan_dirty(epoch, false).unwrap();
    let first = store.admit_intent(epoch, name).unwrap();
    drop(store);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "killed_worker_recovers_only_the_newest_generation",
        ])
        .current_dir(temp.path())
        .env(CHILD, epoch.to_string())
        .spawn()
        .unwrap();
    let ready = temp.path().join("ready");
    for _ in 0..1000 {
        if ready.exists() || child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let last: i64 = fs::read_to_string(ready).unwrap().parse().unwrap();
    assert!(last > first);
    let mut store = Store::open(&path, &root, KEY).unwrap();
    let fresh = store.begin_epoch().unwrap();
    assert!(store.queue_status().unwrap().dirty);
    let jobs = store.recover_intents(fresh).unwrap();
    assert_eq!(jobs.len(), 1);
    assert!(jobs[0].1 > last);
    assert_eq!(store.claim_intent(fresh, jobs[0].1, name), Ok(1));
    assert_eq!(store.retry_intent(epoch, last), Err("stale"));
    assert!(store.rows().unwrap().is_empty());
}

fn checkpoint(db: &Connection) -> [i64; 5] {
    assert_eq!(
        db.query_row("SELECT count(*) FROM live_scan_checkpoint", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    db.query_row(
        "SELECT generation,epoch,intent_seq,version_id,location_seq FROM live_scan_checkpoint WHERE root=1",
        [],|r|Ok([r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?])
    ).unwrap()
}

#[test]
fn completed_scan_is_bound_to_the_actual_inventory_and_survives_backup() {
    let (temp, root, path, mut store, epoch) = fixture();
    let db = Connection::open(&path).unwrap();
    let name = "private-draft.tscn";
    let seq = store.admit_intent(epoch, name).unwrap();
    store.abandon_intent(epoch, seq).unwrap();
    let version = store
        .commit(Commit {
            epoch,
            relative: name,
            identity: "object",
            hash: "initial",
            previous: None,
            record: &serde_json::Value::Null,
            tokens: None,
        })
        .unwrap()
        .unwrap();
    store.set_scan_dirty(epoch, false).unwrap();
    let first = checkpoint(&db);
    assert_eq!(first, [first[0], epoch as i64, seq, version, 0]);
    assert!(!store.queue_status().unwrap().dirty);
    // Even deleted tickets contribute to the authenticated high-water mark.
    db.execute(
        "UPDATE sqlite_sequence SET seq=0 WHERE name='live_intents'",
        [],
    )
    .unwrap();
    assert!(store.queue_status().unwrap().dirty);
    db.execute(
        "UPDATE sqlite_sequence SET seq=? WHERE name='live_intents'",
        [seq],
    )
    .unwrap();
    let later = store.admit_intent(epoch, name).unwrap();
    store.abandon_intent(epoch, later).unwrap();
    assert_eq!(checkpoint(&db), first);
    assert!(!store.queue_status().unwrap().dirty);
    store.set_scan_dirty(epoch, true).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_proof BEFORE UPDATE OF proof ON live_scan_checkpoint
        BEGIN SELECT RAISE(ABORT,'injected'); END;",
    )
    .unwrap();
    assert_eq!(store.set_scan_dirty(epoch, false), Err("storage"));
    assert!(store.queue_status().unwrap().dirty);
    assert_eq!(checkpoint(&db), first);
    db.execute_batch("DROP TRIGGER fail_proof").unwrap();
    store.set_scan_dirty(epoch, false).unwrap();
    let last = checkpoint(&db);
    assert_eq!(last, [first[0] + 1, epoch as i64, later, version, 0]);
    drop(store);
    drop(db);
    let copy = temp.path().join("copy");
    hhh_core::store::migration::backup_v1(&path, &copy, KEY).unwrap();
    let restored = Store::open(&copy, &root, KEY).unwrap();
    assert!(!restored.queue_status().unwrap().dirty);
    assert_eq!(checkpoint(&Connection::open(copy).unwrap()), last);
}

#[test]
fn stale_replayed_missing_or_modified_completion_requires_rescan() {
    let (_temp, _root, path, mut store, epoch) = fixture();
    let db = Connection::open(&path).unwrap();
    store.set_scan_dirty(epoch, false).unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE prior AS SELECT * FROM live_scan_checkpoint;
        CREATE TEMP TABLE prior_flag AS SELECT * FROM live_scan_state;",
    )
    .unwrap();
    store.set_scan_dirty(epoch, false).unwrap();
    let generation = checkpoint(&db)[0];
    // Even two internally consistent rows cannot replay a prior completion.
    db.execute_batch(
        "INSERT OR REPLACE INTO live_scan_state SELECT * FROM prior_flag;
        INSERT OR REPLACE INTO live_scan_checkpoint SELECT * FROM prior;",
    )
    .unwrap();
    assert!(store.queue_status().unwrap().dirty);
    store.set_scan_dirty(epoch, false).unwrap();
    assert!(checkpoint(&db)[0] > generation);
    for mutate in [
        "UPDATE live_scan_checkpoint SET epoch=epoch+1",
        "UPDATE live_scan_checkpoint SET intent_seq=intent_seq+1",
        "UPDATE live_scan_checkpoint SET version_id=version_id+1",
        "UPDATE live_scan_checkpoint SET location_seq=location_seq+1",
        "UPDATE live_scan_checkpoint SET proof=zeroblob(28)",
        "UPDATE live_scan_state SET payload=(SELECT payload FROM prior_flag)",
        "DELETE FROM live_scan_checkpoint",
        "DROP TABLE live_scan_checkpoint",
    ] {
        db.execute_batch(mutate).unwrap();
        assert!(store.queue_status().unwrap().dirty, "{mutate}");
        store.set_scan_dirty(epoch, false).unwrap();
        assert!(!store.queue_status().unwrap().dirty);
    }
    let before = checkpoint(&db)[0];
    let fresh = store.begin_epoch().unwrap();
    assert!(store.queue_status().unwrap().dirty);
    store.set_scan_dirty(fresh, false).unwrap();
    let now = checkpoint(&db);
    assert_eq!(now[1], fresh as i64);
    assert!(now[0] > before);
}
