use super::*;
use crate::scope::Scope;
use crate::watch::Tracker;

const KEY: [u8; 32] = [0x5d; 32];
const DRAFT: &str = "trial.tscn";
const PRIOR: &str = "prior.tscn";
const OTHER: &str = "other.tscn";

struct Fixture {
    store: Store,
    root: std::path::PathBuf,
    path: std::path::PathBuf,
    epoch: u64,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("input");
        std::fs::create_dir(&root).unwrap();
        let path = base.join("example.sqlite");
        drop(Tracker::with_key(&root, &path, &[], KEY).unwrap());
        let mut store = Store::open(&path, &root, KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        assert!(store.recover_intents(epoch).unwrap().is_empty());
        Self {
            store,
            root,
            path,
            epoch,
            _temp: temp,
        }
    }

    fn reopen(&self) -> Store {
        Store::open(&self.path, &self.root, KEY).unwrap()
    }

    fn fork(&self) -> Wait {
        Wait::start(&self.store, &self.path, self.epoch).unwrap()
    }
}

fn claim(s: &mut Store, epoch: u64, name: &str) -> i64 {
    let seq = s.admit_intent(epoch, name).unwrap();
    assert_eq!(s.claim_intent(epoch, seq, name), Ok(0));
    seq
}

fn save(s: &mut Store, epoch: u64, name: &str, digest: &str) -> (i64, i64) {
    let prior = s.head(name).unwrap();
    let seq = claim(s, epoch, name);
    let id = s
        .commit_observed(
            Commit {
                epoch,
                relative: name,
                identity: "synthetic-object",
                hash: digest,
                previous: prior.as_ref().map(|h| h.id),
                record: &serde_json::Value::Null,
                tokens: Some(&[[0x29; 32]]),
            },
            None,
            Some(seq),
            prior.and_then(|h| h.revision),
            None,
        )
        .unwrap()
        .unwrap();
    (seq, id)
}

fn head(s: &Store, name: &str, id: i64, digest: &str) {
    let h = s.head(name).unwrap().unwrap();
    assert_eq!(h.id, id);
    assert_eq!(h.hash, digest);
    assert_eq!(h.tokens, Some(vec![[0x29; 32]]));
    let invalid: i64 =
        s.db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(invalid, 0);
}

fn job(s: &Store, seq: i64) -> Vec<u8> {
    s.db.query_row(
        "SELECT payload FROM live_job_state WHERE seq=?",
        [seq],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn an_existing_tickets_table_cannot_intercept_claim_receipts() {
    let f = Fixture::new();
    drop(f.fork());
    f.store
        .db
        .execute_batch(
            "CREATE TABLE tickets(seq INTEGER,proof BLOB NOT NULL) STRICT;
             INSERT INTO tickets VALUES(19,x'0102');",
        )
        .unwrap();
    // Reject a colliding schema or explicitly isolate the receipt sink.
    if let Ok(mut w) = Wait::start(&f.store, &f.path, f.epoch) {
        let _ticket = claim(&mut w.work, f.epoch, DRAFT);
        let rows: i64 = w
            .work
            .db
            .query_row("SELECT count(*) FROM main.tickets", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "a receipt was written to the copied ledger");
    }
    let rows: i64 = f
        .store
        .db
        .query_row("SELECT count(*) FROM main.tickets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(f.store.queue_status().unwrap().pending, 0);
}

#[test]
fn an_update_to_an_existing_ticket_must_preserve_its_claim() {
    let mut f = Fixture::new();
    let seq = claim(&mut f.store, f.epoch, DRAFT);
    let proof = job(&f.store, seq);
    let mut w = f.fork();
    // A harmless UPDATE fires the journal trigger without changing the proof.
    // Replaying as DELETE + INSERT would fire clean_live_job on the original.
    let n = w
        .work
        .db
        .execute("UPDATE live_intents SET payload=payload WHERE seq=?", [seq])
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(job(&w.work, seq), proof);
    let changes = w.capture(&f.store).unwrap();
    w.apply(&f.store, vec![changes]).unwrap();
    assert_eq!(job(&f.store, seq), proof);
    assert_eq!(f.store.queue_status().unwrap().pending, 1);
    assert_eq!(job(&f.reopen(), seq), proof);
}

#[test]
fn issued_and_consumed_within_a_tick_still_advances_the_sequence() {
    let mut f = Fixture::new();
    let mut w = f.fork();
    let (seq, id) = save(&mut w.work, f.epoch, DRAFT, "one");
    assert_eq!(w.work.queue_status().unwrap().pending, 0);
    let changes = w.capture(&f.store).unwrap();
    w.apply(&f.store, vec![changes]).unwrap();
    drop(w);
    head(&f.store, DRAFT, id, "one");
    let later = f.store.admit_intent(f.epoch, OTHER).unwrap();
    assert!(later > seq, "reused a consumed generation after a handoff");
    assert_eq!(f.store.claim_intent(f.epoch, seq, DRAFT), Err("stale"));
    assert_eq!(f.store.queue_status().unwrap().pending, 1);
}

#[test]
fn an_intervening_commit_cannot_be_replaced_by_the_fork() {
    let f = Fixture::new();
    let mut other = f.reopen();
    let mut w = f.fork();
    save(&mut w.work, f.epoch, DRAFT, "pending");
    let changes = w.capture(&f.store).unwrap();
    w.check(&f.store).unwrap();
    // Same epoch, valid grant, different path, colliding next version id.
    let (_, external) = save(&mut other, f.epoch, OTHER, "external");
    assert!(w.apply(&f.store, vec![changes]).is_err());
    assert!(w.check(&f.store).is_err());
    assert!(f.store.head(DRAFT).unwrap().is_none());
    head(&f.store, OTHER, external, "external");
    head(&f.reopen(), OTHER, external, "external");
    assert_eq!(f.store.rows().unwrap().len(), 1);
}

#[test]
fn revocation_in_the_same_epoch_prevents_capture_and_handoff() {
    let mut f = Fixture::new();
    let mut other = f.reopen();
    let identity = Scope::new(&f.root, &[]).unwrap().root_identity().unwrap();
    let mut w = f.fork();
    save(&mut w.work, f.epoch, DRAFT, "not-approved-anymore");
    let changes = w.capture(&f.store).unwrap();
    other.bind_scope(identity, &[DRAFT.into()]).unwrap();
    assert!(f.store.owns_epoch(f.epoch).unwrap());
    assert!(w.check(&f.store).is_err());
    assert!(w.capture(&f.store).is_err());
    assert!(w.apply(&f.store, vec![changes]).is_err());
    assert_eq!(f.store.admit_intent(f.epoch, DRAFT), Err("outside_scope"));
    let opened = f.reopen();
    assert!(
        opened
            .exclusions()
            .unwrap()
            .iter()
            .any(|p| p == Path::new(DRAFT))
    );
    assert!(opened.head(DRAFT).unwrap().is_none());
    assert_eq!(opened.queue_status().unwrap().pending, 0);
}

#[test]
fn a_new_owner_invalidates_a_pending_result() {
    let f = Fixture::new();
    let mut other = f.reopen();
    let mut w = f.fork();
    save(&mut w.work, f.epoch, DRAFT, "stale");
    let changes = w.capture(&f.store).unwrap();
    let next = other.begin_epoch().unwrap();
    assert!(next > f.epoch);
    assert!(w.check(&f.store).is_err());
    assert!(w.apply(&f.store, vec![changes]).is_err());
    assert!(f.store.owns_epoch(next).unwrap());
    assert!(f.store.rows().unwrap().is_empty());
}

#[test]
fn an_unrelated_same_connection_write_invalidates_the_snapshot() {
    let mut f = Fixture::new();
    let mut w = f.fork();
    save(&mut w.work, f.epoch, DRAFT, "ignored");
    let changes = w.capture(&f.store).unwrap();
    let seq = claim(&mut f.store, f.epoch, OTHER);
    let proof = job(&f.store, seq);
    // This connection's PRAGMA data_version alone cannot detect this write.
    assert!(w.check(&f.store).is_err());
    assert!(w.apply(&f.store, vec![changes]).is_err());
    assert_eq!(job(&f.store, seq), proof);
    assert!(f.store.rows().unwrap().is_empty());
}

#[test]
fn dropping_unmerged_work_preserves_baseline_and_recoverable_ticket() {
    let mut f = Fixture::new();
    let (_, base) = save(&mut f.store, f.epoch, PRIOR, "baseline");
    let ticket = claim(&mut f.store, f.epoch, OTHER);
    let proof = job(&f.store, ticket);
    let mut w = f.fork();
    save(&mut w.work, f.epoch, DRAFT, "unpublished");
    let changes = w.capture(&f.store).unwrap();
    assert!(!changes.empty());
    drop(changes);
    drop(w);
    head(&f.store, PRIOR, base, "baseline");
    assert_eq!(job(&f.store, ticket), proof);
    assert!(f.store.head(DRAFT).unwrap().is_none());
    let mut next = f.reopen();
    let epoch = next.begin_epoch().unwrap();
    let work = next.recover_intents(epoch).unwrap();
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].0, Path::new(OTHER));
    assert!(work[0].1 > ticket);
    assert_eq!(next.claim_intent(epoch, ticket, OTHER), Err("stale"));
    head(&next, PRIOR, base, "baseline");
    assert_eq!(next.rows().unwrap().len(), 1);
}

#[test]
fn three_generations_remain_ordered_after_a_rollback_and_restart() {
    let mut f = Fixture::new();
    let (_, base) = save(&mut f.store, f.epoch, PRIOR, "baseline");
    let blocker = f.reopen();
    blocker.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut w = f.fork();
    let mut batches = Vec::new();
    for digest in ["one", "two", "three"] {
        let (seq, id) = save(&mut w.work, f.epoch, DRAFT, digest);
        let changes = w.capture(&f.store).unwrap();
        batches.push((changes, seq, id, digest));
        assert!(f.store.head(DRAFT).unwrap().is_none());
        head(&f.store, PRIOR, base, "baseline");
    }
    blocker.db.execute_batch("ROLLBACK").unwrap();
    let mut previous = None;
    let mut last_seq = 0;
    for (changes, seq, id, digest) in batches {
        assert!(seq > last_seq);
        w.apply(&f.store, vec![changes]).unwrap();
        head(&f.store, DRAFT, id, digest);
        head(&blocker, DRAFT, id, digest);
        let parent: Option<i64> = f
            .store
            .db
            .query_row("SELECT previous FROM versions WHERE id=?", [id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(parent, previous);
        previous = Some(id);
        last_seq = seq;
    }
    drop(w);
    let mut next = f.reopen();
    head(&next, PRIOR, base, "baseline");
    head(&next, DRAFT, previous.unwrap(), "three");
    assert_eq!(next.rows().unwrap().len(), 4);
    assert_eq!(next.queue_status().unwrap().pending, 0);
    assert!(next.admit_intent(f.epoch, OTHER).unwrap() > last_seq);
}

#[test]
fn a_commit_between_batches_preserves_the_published_prefix_only() {
    let f = Fixture::new();
    let mut other = f.reopen();
    let mut w = f.fork();
    let (_, first) = save(&mut w.work, f.epoch, DRAFT, "one");
    let a = w.capture(&f.store).unwrap();
    save(&mut w.work, f.epoch, DRAFT, "two");
    let b = w.capture(&f.store).unwrap();
    w.apply(&f.store, vec![a]).unwrap();
    head(&other, DRAFT, first, "one");
    let (_, actual) = save(&mut other, f.epoch, OTHER, "external");
    assert!(w.apply(&f.store, vec![b]).is_err());
    let reopened = f.reopen();
    head(&reopened, DRAFT, first, "one");
    head(&reopened, OTHER, actual, "external");
    assert_eq!(reopened.rows().unwrap().len(), 2);
    assert_eq!(reopened.queue_status().unwrap().pending, 0);
}
#[test]
fn a_receipt_name_collision_or_unknown_trigger_never_takes_a_snapshot() {
    let f = Fixture::new();
    f.store
        .db
        .execute_batch("CREATE TABLE hhh_wait_tickets (p BLOB)")
        .unwrap();
    assert!(Wait::start(&f.store, &f.path, f.epoch).is_err());
    let f = Fixture::new();
    f.store
        .db
        .execute_batch("CREATE TRIGGER surprise AFTER INSERT ON versions BEGIN SELECT 1; END")
        .unwrap();
    assert!(Wait::start(&f.store, &f.path, f.epoch).is_err());
}
#[test]
fn unrecognized_side_effects_and_expired_snapshots_fail_closed() {
    let f = Fixture::new();
    let mut w = f.fork();
    assert!(
        w.work
            .db
            .execute("UPDATE roots SET epoch=epoch+1", [])
            .is_err()
    );
    assert!(
        w.work
            .db
            .execute_batch("CREATE TABLE unchecked_table(id INTEGER)")
            .is_err()
    );
    save(&mut w.work, f.epoch, DRAFT, "first");
    let delta = w.capture(&f.store).unwrap();
    w.deadline = Instant::now();
    assert!(w.apply(&f.store, vec![delta]).is_err());
    assert!(f.store.head(DRAFT).unwrap().is_none());
    assert!(f.store.owns_epoch(f.epoch).unwrap());
}
#[test]
fn partial_batch_cannot_advance_a_head_or_consume_a_ticket() {
    let f = Fixture::new();
    let before = sequences(&f.store.db).unwrap();
    let mut w = f.fork();
    save(&mut w.work, f.epoch, DRAFT, "first");
    let mut delta = w.capture(&f.store).unwrap();
    delta.after[0] = -1;
    assert!(w.apply(&f.store, vec![delta]).is_err());
    assert!(f.store.head(DRAFT).unwrap().is_none());
    assert_eq!(sequences(&f.store.db).unwrap(), before);
}

#[test]
fn scene_permission_cannot_be_changed_by_a_waiting_batch() {
    let mut f = Fixture::new();
    f.store.set_capture(true).unwrap();
    let token = f.store.capture().unwrap().unwrap();
    let mut w = f.fork();
    w.work.set_capture(false).unwrap();
    assert!(w.capture(&f.store).is_err());
    assert_eq!(f.store.capture().unwrap().unwrap(), token);
    let mut w = f.fork();
    w.work.captured(0, "unused", &token, None, false).unwrap();
    let changes = w.capture(&f.store).unwrap();
    w.apply(&f.store, vec![changes]).unwrap();
    assert_eq!(f.store.capture().unwrap().unwrap(), token);
    let mut w = f.fork();
    w.work.captured(0, "unused", &token, None, false).unwrap();
    let batch = w.capture(&f.store).unwrap();
    f.reopen().set_capture(false).unwrap();
    assert!(w.apply(&f.store, vec![batch]).is_err());
    assert!(f.store.capture().unwrap().is_none());
}

#[test]
fn a_finished_scan_can_wait_without_recreating_the_schema() {
    let f = Fixture::new();
    let mut w = f.fork();
    let peer = f.reopen();
    peer.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    w.work.set_scan_dirty(f.epoch, true).unwrap();
    let open = w.capture(&f.store).unwrap();
    w.work.set_scan_dirty(f.epoch, false).unwrap();
    let done = w.capture(&f.store).unwrap();
    assert!(
        w.work
            .db
            .execute_batch("CREATE TABLE unrelated(x)")
            .is_err()
    );
    peer.db.execute_batch("ROLLBACK").unwrap();
    w.apply(&f.store, vec![open, done]).unwrap();
    let s = f.reopen();
    assert!(crate::store::queue::clean_scan(&s.db, &s.cipher, f.epoch as i64).unwrap());
}
