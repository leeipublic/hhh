use hhh_core::{
    activity::{AppId, Execution, Sample, Session},
    store::activity_store::Ledger,
};
use rusqlite::Connection;
use std::path::Path;

const FIRST: Execution = Execution {
    app: AppId([7; 32]),
    launch: 7,
};
const SECOND: Execution = Execution {
    app: AppId([8; 32]),
    launch: 8,
};
const BOTH: [Execution; 2] = [FIRST, SECOND];
fn open(path: &Path) -> Ledger {
    let mut ledger = Ledger::open(path, [1; 32], [2; 16]).unwrap();
    ledger.running(BOTH);
    ledger
}
fn endpoint(exec: Execution, time: u64) -> Sample {
    Sample {
        frontmost: Some(exec),
        session: Session::Active(1),
        monotonic_ms: time,
        local_ms: time as i64,
        idle_ms: Some(0),
    }
}
fn seed(path: &Path) -> Ledger {
    let mut ledger = open(path);
    for (idx, exec) in BOTH.into_iter().enumerate() {
        let start = idx as u64 * 10000;
        ledger.grant(exec, idx == 0).unwrap();
        assert!(!ledger.sample(endpoint(exec, start)).unwrap());
        assert!(ledger.sample(endpoint(exec, start + 5000)).unwrap());
    }
    ledger
}
fn count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM intervals", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn reset_drops_temporary_and_absent_remembered_grants_but_deletes_only_on_request() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("clock");
    let mut ledger = seed(&path);
    ledger.running([SECOND]);
    assert!(ledger.remembered(FIRST.app) && ledger.enabled(SECOND));
    ledger.reset(false).unwrap();
    assert!(!ledger.enabled(SECOND));
    assert!(!ledger.remembered(FIRST.app));
    drop(ledger);
    let mut restored = open(&path);
    for exec in BOTH {
        assert!(!restored.enabled(exec));
        assert_eq!(restored.totals(exec.app).unwrap()[&0], 5);
    }
    restored.grant(FIRST, true).unwrap();
    restored.grant(SECOND, false).unwrap();
    restored.reset(true).unwrap();
    assert!(!restored.sample(endpoint(SECOND, 20000)).unwrap());
    drop(restored);
    let fresh = open(&path);
    for exec in BOTH {
        assert!(!fresh.enabled(exec));
        assert!(fresh.totals(exec.app).unwrap().is_empty());
    }
}

#[test]
fn an_interrupted_erase_does_not_commit_the_permission_change_or_a_partial_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("clock");
    let mut ledger = seed(&path);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER fail BEFORE DELETE ON intervals WHEN (SELECT count(*) FROM intervals)=1 BEGIN SELECT RAISE(ABORT, 'test'); END").unwrap();
    assert_eq!(ledger.reset(true), Err("storage"));
    assert_eq!(count(&db), 2);
    assert!(!ledger.enabled(FIRST));
    assert!(!ledger.enabled(SECOND));
    assert_eq!(ledger.sample(endpoint(SECOND, 20000)), Err("suspended"));
    drop(ledger);
    db.execute_batch("DROP TRIGGER fail").unwrap();
    let mut fresh = open(&path);
    assert!(fresh.enabled(FIRST));
    assert!(!fresh.enabled(SECOND));
    fresh.reset(true).unwrap();
    assert_eq!(count(&db), 0);
}

#[test]
fn a_damaged_grant_is_never_used_for_reads_writes_or_overwritten_by_reset() {
    for op in 0..5 {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("clock");
        let mut ledger = seed(&path);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("UPDATE consent_grants SET payload=zeroblob(40)")
            .unwrap();
        let result = match op {
            0 => ledger.sample(endpoint(SECOND, 20000)).map(|_| ()),
            1 => ledger.reset(true),
            2 => ledger.grant(SECOND, true),
            3 => ledger.revoke(FIRST.app, true),
            _ => ledger.totals(FIRST.app).map(|_| ()),
        };
        assert_eq!(result, Err("decrypt"));
        assert!(!ledger.enabled(FIRST));
        assert_eq!(count(&db), 2);
        assert_eq!(ledger.sample(endpoint(SECOND, 25000)), Err("suspended"));
        assert!(Ledger::open(&path, [1; 32], [2; 16]).is_err());
    }
}

#[test]
fn same_revision_replacement_even_with_an_authenticated_payload_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("clock");
    let alternate = tmp.path().join("other");
    let mut ledger = seed(&path);
    drop(seed(&alternate));
    let other = Connection::open(alternate).unwrap();
    let replacement: Vec<u8> = other
        .query_row(
            "SELECT payload FROM consent_grants WHERE revision=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let db = Connection::open(path).unwrap();
    db.execute("UPDATE consent_grants SET payload=?", [replacement])
        .unwrap();
    assert_eq!(ledger.sample(endpoint(SECOND, 20000)), Err("stale"));
    assert_eq!(count(&db), 2);
    assert!(!ledger.enabled(SECOND));
}

#[cfg(unix)]
#[test]
fn the_ledger_does_not_follow_a_database_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("clock");
    let alias = tmp.path().join("linked");
    drop(seed(&path));
    let prior = std::fs::read(&path).unwrap();
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    assert!(Ledger::open(&alias, [1; 32], [2; 16]).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), prior);
}
