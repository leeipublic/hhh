//! The notices are written by the tests, with the instants they need. A stall
//! of the observer is a call that is not made, so no sleep decides a result.
use super::*;
use crate::store::Head;
use notify::event::{CreateKind, RemoveKind};
use std::fs;

const MS: Duration = Duration::from_millis(1);
const MODIFY: EventKind = EventKind::Modify(ModifyKind::Any);
const REMOVE: EventKind = EventKind::Remove(RemoveKind::Any);
const CREATE: EventKind = EventKind::Create(CreateKind::Any);
const FROM: EventKind = EventKind::Modify(ModifyKind::Name(RenameMode::From));
const TO: EventKind = EventKind::Modify(ModifyKind::Name(RenameMode::To));

struct Desk {
    t: Tracker,
    tx: mpsc::SyncSender<(Instant, Event)>,
    root: PathBuf,
    base: PathBuf,
    _tmp: tempfile::TempDir,
}
fn desk() -> Desk {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let mut t = Tracker::with_key(&root, &base.join("db"), &[], [83; 32]).unwrap();
    t.reconcile().unwrap();
    let (tx, rx) = mpsc::sync_channel(256);
    // What Windows itself reports goes to an inbox that nobody reads.
    std::mem::forget(std::mem::replace(&mut t.rx, rx));
    Desk {
        t,
        tx,
        root,
        base,
        _tmp: tmp,
    }
}
fn text(body: &str) -> String {
    format!("[gd_scene format=3]\n[node name=\"{body}\" type=\"Node\"]\n")
}
impl Desk {
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn write(&self, name: &str, body: &str) {
        fs::write(self.path(name), text(body)).unwrap();
    }
    fn tell(&self, at: Instant, kind: EventKind, name: &str) {
        let event = Event::new(kind).add_path(self.path(name));
        self.tx.send((at, event)).unwrap();
    }
    fn step_until(&mut self, done: impl Fn(&Tracker) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        self.t.grouping = true;
        while !done(&self.t) {
            assert!(Instant::now() < end, "issues={:?}", self.t.issues());
            self.t.step(2 * MS).unwrap();
        }
        self.t.grouping = false;
    }
    /// A result that is verified and sealed but not committed yet.
    fn hold(&mut self, names: &[&str]) {
        let end = Instant::now() + Duration::from_secs(20);
        self.t.grouping = true;
        loop {
            // Another test can hold the reader slots for longer than a burst
            // waits, so none of these files may become due on its own.
            let mut ready = 0;
            for name in names {
                let path = self.path(name);
                if self.is_held(name) {
                    let mut job = self.t.pending.remove(&path).unwrap();
                    job.due = Instant::now() + Duration::from_secs(60);
                    self.t.pending.insert_if_absent(path, job);
                    ready += 1;
                }
            }
            if ready == names.len() {
                break;
            }
            assert!(Instant::now() < end, "issues={:?}", self.t.issues());
            if !self.t.pending.commit_due(Instant::now(), true) {
                self.t.step(2 * MS).unwrap();
            }
        }
        self.t.grouping = false;
    }
    fn save_and_hold(&mut self, names: &[&str], body: &str) {
        for name in names {
            self.write(name, body);
            self.tell(Instant::now(), MODIFY, name);
        }
        self.hold(names);
    }
    fn sealed_at(&self, name: &str) -> Instant {
        self.t.pending.sealed(&self.path(name)).unwrap().at
    }
    fn is_held(&self, name: &str) -> bool {
        self.t.pending.sealed(&self.path(name)).is_some()
    }
    /// Only read the waiting notices. Whatever this commits, it commits
    /// because of them.
    fn read(&mut self) -> Result<Vec<Saved>> {
        self.t.grouping = true;
        self.t.saved.clear();
        let mut result = self.t.drain(None);
        while result.is_ok() && self.t.backlog {
            result = self.t.drain(None);
        }
        self.t.grouping = false;
        result.map(|()| std::mem::take(&mut self.t.saved))
    }
    fn finish(&mut self) -> Vec<Saved> {
        let end = Instant::now() + Duration::from_secs(20);
        let mut saves = self.read().unwrap();
        while self.t.pending() > 0 {
            assert!(Instant::now() < end, "issues={:?}", self.t.issues());
            saves.extend(self.t.tick_batch(5 * MS).unwrap());
        }
        saves
    }
    fn head(&self, name: &str) -> Option<Head> {
        self.t.store.head(name).unwrap()
    }
    fn hash(&self, name: &str) -> String {
        crate::export::digest(&fs::File::open(self.path(name)).unwrap()).unwrap()
    }
    /// The recorded versions of one file: row and predecessor.
    fn rows(&self, name: &str) -> Vec<(i64, Option<i64>)> {
        let rows = self.t.rows().unwrap();
        rows.iter()
            .filter(|r| r["relative"] == name)
            .map(|r| (r["id"].as_i64().unwrap(), r["previous"].as_i64()))
            .collect()
    }
    fn chain(&self, name: &str, length: usize) {
        let rows = self.rows(name);
        assert_eq!(rows.len(), length, "{rows:?}");
        for (n, row) in rows.iter().enumerate() {
            assert_eq!(row.1, n.checked_sub(1).map(|p| rows[p].0), "{rows:?}");
        }
    }
}

#[test]
fn a_verified_version_is_committed_before_the_notice_of_the_next_save() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    let (first, noticed) = (
        d.hash("a.tscn"),
        d.t.pending.jobs[&d.path("a.tscn")].received,
    );
    d.write("a.tscn", "second and longer");
    d.tell(d.sealed_at("a.tscn") + MS, MODIFY, "a.tscn");
    let saves = d.read().unwrap();
    assert_eq!(saves.len(), 1);
    assert_eq!(saves[0].received, noticed);
    assert_eq!(d.head("a.tscn").unwrap().hash, first);
    // Its ticket is gone and the next save has its own, in the same call.
    assert!(d.t.pending.jobs[&d.path("a.tscn")].intent.is_some());
    assert_eq!(d.finish().len(), 1);
    assert_eq!(d.head("a.tscn").unwrap().hash, d.hash("a.tscn"));
    d.chain("a.tscn", 2);
}

#[test]
fn a_notice_from_before_the_last_look_still_replaces_the_result() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    d.write("a.tscn", "second and longer");
    d.tell(d.sealed_at("a.tscn") - MS, MODIFY, "a.tscn");
    d.tell(d.sealed_at("a.tscn") + MS, MODIFY, "a.tscn");
    assert!(d.read().unwrap().is_empty());
    assert!(!d.is_held("a.tscn"));
    assert_eq!(d.finish().len(), 1);
    d.chain("a.tscn", 1);
}

/// The observer sleeps until another file of the burst is due. The notice that
/// wakes it is not read like the others.
#[test]
fn the_notice_that_wakes_the_observer_does_not_cost_the_version() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    d.write("late.tscn", "late");
    d.tell(Instant::now(), MODIFY, "late.tscn");
    d.read().unwrap();
    let late = d.path("late.tscn");
    let mut job = d.t.pending.remove(&late).unwrap();
    job.first = Some((d.t.scope.open(&late).unwrap().stamp(), false));
    job.due = Instant::now() + Duration::from_secs(20);
    d.t.pending.insert_if_absent(late.clone(), job);
    d.write("a.tscn", "second and longer");
    let (tx, path) = (d.tx.clone(), d.path("a.tscn"));
    let sender = std::thread::spawn(move || {
        std::thread::sleep(20 * MS);
        tx.send((Instant::now(), Event::new(MODIFY).add_path(path)))
            .unwrap();
    });
    d.t.grouping = true;
    d.t.step(Duration::from_secs(20)).unwrap();
    d.t.grouping = false;
    sender.join().unwrap();
    assert_eq!(d.rows("a.tscn").len(), 1);
    let mut job = d.t.pending.remove(&late).unwrap();
    job.due = Instant::now();
    d.t.pending.insert_if_absent(late, job);
    d.finish();
    d.chain("a.tscn", 2);
    d.chain("late.tscn", 1);
}

#[test]
fn a_notice_that_cannot_share_a_transaction_is_no_exception() {
    for before in [0, 2] {
        let mut d = desk();
        d.save_and_hold(&["a.tscn"], "first");
        d.write("a.tscn", "second and longer");
        let at = d.sealed_at("a.tscn") + MS;
        for n in 0..before {
            d.write(&format!("other{n}.tscn"), "other");
            d.tell(at, MODIFY, &format!("other{n}.tscn"));
        }
        let both = Event::new(MODIFY)
            .add_path(d.path("a.tscn"))
            .add_path(d.path("notes.data"));
        assert!(!d.t.shares_admission(&(at, both.clone())));
        d.tx.send((at, both)).unwrap();
        assert_eq!(d.read().unwrap().len(), 1, "before={before}");
        assert_eq!(d.finish().len(), 1 + before);
        d.chain("a.tscn", 2);
    }
}

/// Through a temporary file, and by moving the document aside first.
#[test]
fn a_replacing_save_links_to_the_version_committed_for_it() {
    for aside in [false, true] {
        let mut d = desk();
        d.save_and_hold(&["a.tscn"], "first");
        for round in 0..2 {
            let at = Instant::now();
            assert!(d.sealed_at("a.tscn") < at);
            let (temp, old) = (["save.tmp", "new.data"][usize::from(aside)], "a.old");
            d.write(temp, &format!("save {round} of a longer text"));
            d.tell(at, CREATE, temp);
            d.tell(at, MODIFY, temp);
            if aside {
                fs::rename(d.path("a.tscn"), d.path(old)).unwrap();
                d.tell(at, FROM, "a.tscn");
                d.tell(at, TO, old);
            } else {
                d.tell(at, REMOVE, "a.tscn");
            }
            fs::rename(d.path(temp), d.path("a.tscn")).unwrap();
            d.tell(at, FROM, temp);
            d.tell(at, TO, "a.tscn");
            assert_eq!(d.read().unwrap().len(), 1, "aside={aside} round={round}");
            d.hold(&["a.tscn"]);
            let _ = fs::remove_file(d.path(old));
        }
        assert_eq!(d.finish().len(), 1);
        d.chain("a.tscn", 3);
    }
}

#[test]
fn only_what_was_sealed_before_the_notice_is_committed_for_it() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn", "b.tscn"], "first");
    let between = d.sealed_at("a.tscn").max(d.sealed_at("b.tscn"));
    let (early, late) = if d.sealed_at("a.tscn") < between {
        ("a.tscn", "b.tscn")
    } else {
        ("b.tscn", "a.tscn")
    };
    d.write(early, "second and longer");
    d.tell(between, MODIFY, early);
    assert_eq!(d.read().unwrap().len(), 1);
    assert_eq!(d.rows(early).len(), 1);
    assert!(d.is_held(late), "an unread notice might be about it");
    assert_eq!(d.finish().len(), 2);
    d.chain(late, 1);
    d.chain(early, 2);
}

#[test]
fn a_version_removed_right_after_it_was_verified_is_kept() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    d.write("other.tscn", "other");
    fs::remove_file(d.path("a.tscn")).unwrap();
    let at = d.sealed_at("a.tscn") + MS;
    d.tell(at, MODIFY, "other.tscn");
    d.tell(at, REMOVE, "a.tscn");
    assert_eq!(d.read().unwrap().len(), 1);
    assert!(d.t.present[&d.path("a.tscn")].is_none());
    assert!(d.t.pending.jobs.contains_key(&d.path("other.tscn")));
    d.finish();
    d.chain("a.tscn", 1);
    // The name starts anew, as after any other removal.
    d.write("a.tscn", "another work");
    d.tell(Instant::now(), CREATE, "a.tscn");
    d.finish();
    assert_eq!(d.rows("a.tscn").len(), 2);
    assert_eq!(d.rows("a.tscn")[1].1, None);
}

/// The commit runs after the folder was deleted and built again. The version
/// belongs to the old folder. A copy in the new one is another file, even with
/// the same bytes.
#[test]
fn a_rebuilt_folder_does_not_inherit_the_history_of_the_old_one() {
    for noticed in [true, false] {
        let mut d = desk();
        fs::create_dir(d.path("out")).unwrap();
        d.save_and_hold(&["out/a.tscn"], "first");
        let old = d.t.scope.folder_id(&d.path("out")).unwrap();
        let at = d.sealed_at("out/a.tscn") + MS;
        // Keep both folders, so that the file system cannot use an ID again.
        fs::rename(d.path("out/a.tscn"), d.base.join("a.kept")).unwrap();
        fs::rename(d.path("out"), d.base.join("kept")).unwrap();
        fs::create_dir(d.path("out")).unwrap();
        d.write("out/a.tscn", "first");
        assert_ne!(d.t.scope.folder_id(&d.path("out")).unwrap(), old);
        if noticed {
            d.tell(at, REMOVE, "out/a.tscn");
            d.tell(at, REMOVE, "out");
            d.tell(at, CREATE, "out");
            d.tell(at, CREATE, "out/a.tscn");
            assert_eq!(d.read().unwrap().len(), 1);
        } else {
            assert_eq!(d.t.tick_batch(Duration::ZERO).unwrap().len(), 1);
        }
        assert_eq!(d.rows("out\\a.tscn").len(), 1);
        assert_eq!(d.t.parents[&d.path("out/a.tscn")], old);
        d.finish();
        d.write("out/a.tscn", "an edit of the copy");
        d.tell(Instant::now(), MODIFY, "out/a.tscn");
        d.finish();
        let rows = d.rows("out\\a.tscn");
        let first = rows[0].0;
        assert!(
            rows[1..].iter().all(|row| row.1 != Some(first)),
            "noticed={noticed} {rows:?}"
        );
    }
}

/// Windows can report the end of a save after the file was already read.
#[test]
fn late_notices_of_the_same_save_do_not_record_it_twice() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    let at = d.sealed_at("a.tscn") + MS;
    d.tell(at, REMOVE, "a.tscn");
    d.tell(at, TO, "a.tscn");
    assert!(d.read().unwrap().is_empty());
    d.finish();
    d.chain("a.tscn", 1);
}

#[test]
fn a_time_that_may_belong_to_another_write_is_not_given_to_the_version() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    let path = d.path("a.tscn");
    d.write("b.tscn", "another file");
    let other = d.t.scope.stamp(&d.path("b.tscn")).unwrap();
    d.t.pending.jobs.get_mut(&path).unwrap().admission = Some(other);
    d.write("a.tscn", "second and longer");
    d.tell(d.sealed_at("a.tscn") + MS, MODIFY, "a.tscn");
    let saves = d.read().unwrap();
    assert_eq!(saves.len(), 1);
    assert_eq!(saves[0].received, None);
}

/// A save through a temporary file is held. Then a file is renamed to that
/// temporary name, before or after the last look at the document.
#[test]
fn a_withdrawn_proof_costs_the_link_in_an_early_commit_too() {
    for (refilled, expected) in [(false, 2), (true, 0)] {
        let mut d = desk();
        d.save_and_hold(&["a.tscn"], "first");
        d.t.tick_batch(Duration::ZERO).unwrap();
        let at = Instant::now();
        d.write("save.tmp", "second and longer");
        d.tell(at, CREATE, "save.tmp");
        d.tell(at, MODIFY, "save.tmp");
        d.tell(at, REMOVE, "a.tscn");
        fs::rename(d.path("save.tmp"), d.path("a.tscn")).unwrap();
        d.tell(at, FROM, "save.tmp");
        d.tell(at, TO, "a.tscn");
        d.read().unwrap();
        d.hold(&["a.tscn"]);
        let sealed = d.sealed_at("a.tscn");
        if refilled {
            d.tell(sealed - MS, TO, "save.tmp");
        }
        // The next save is under way: its temporary file is already there,
        // and the held file has lost its name, which changes it as well.
        d.write("save.tmp", "third, which is longer still");
        fs::rename(d.path("a.tscn"), d.path("a.old")).unwrap();
        d.tell(sealed + MS, FROM, "a.tscn");
        d.read().unwrap();
        let rows = d.rows("a.tscn");
        if expected == 2 {
            d.chain("a.tscn", 2);
        } else {
            assert_eq!(rows.len(), 1, "a refused proof never makes a link");
        }
    }
}

#[test]
fn a_result_that_was_finished_but_not_collected_counts() {
    let mut d = desk();
    d.write("a.tscn", "first");
    d.tell(Instant::now(), MODIFY, "a.tscn");
    let path = d.path("a.tscn");
    // Stop after the first pass was handed back for the second one.
    d.step_until(|t| {
        t.pending
            .jobs
            .get(&path)
            .is_some_and(|j| j.worker.is_some())
    });
    let wait = |t: &Tracker| {
        let end = Instant::now() + Duration::from_secs(20);
        while !t.pending.jobs[&path].worker.as_ref().unwrap().ready() {
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
    };
    wait(&d.t);
    let mut job = d.t.pending.remove(&path).unwrap();
    let taken = job.worker.as_ref().unwrap().take_if(|_, _| true);
    assert!(taken.is_none(), "the first pass is no version");
    d.t.grouping = true;
    assert_eq!(d.t.observe(&path, &mut job), Err("reader_busy"));
    d.t.pending.insert_if_absent(path.clone(), job);
    wait(&d.t);
    d.write("a.tscn", "second and longer");
    d.tell(Instant::now(), MODIFY, "a.tscn");
    assert_eq!(d.read().unwrap().len(), 1);
    d.finish();
    d.chain("a.tscn", 2);
}

#[test]
fn a_file_that_changed_during_the_second_pass_is_not_sealed() {
    let mut d = desk();
    let path = d.path("a.tscn");
    let sealed = |d: &Desk, change: &dyn Fn()| {
        d.write("a.tscn", "first");
        let opened = d.t.scope.open(&path).unwrap();
        let mut seal =
            d.t.prepare_seal(&path, Source::Live, &opened)
                .expect("a small live file");
        change();
        let result = seal.confirm(&opened);
        assert!(seal.at <= Instant::now());
        result
    };
    assert_eq!(sealed(&d, &|| ()), Ok(()));
    let other = d.path("other.data");
    for (n, change) in [
        &(|| d.write("a.tscn", "second and longer")) as &dyn Fn(),
        &|| {
            d.write("other.data", "first");
            fs::rename(&other, &path).unwrap()
        },
        &|| fs::rename(&path, &other).unwrap(),
        &|| fs::remove_file(&path).unwrap(),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(sealed(&d, change), Err("unstable"), "case {n}");
    }
    d.write("a.tscn", "first");
    let opened = d.t.scope.open(&path).unwrap();
    assert!(d.t.prepare_seal(&path, Source::Periodic, &opened).is_none());
    d.t.staged = Some(BTreeMap::new());
    assert!(d.t.prepare_seal(&path, Source::Live, &opened).is_none());
}

#[test]
fn one_refused_ticket_costs_no_other_version_in_an_early_commit() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn", "b.tscn", "c.tscn"], "first");
    let seq = d.t.pending.jobs[&d.path("a.tscn")].intent.unwrap();
    d.t.store.abandon_intent(d.t.epoch, seq).unwrap();
    d.write("b.tscn", "second and longer");
    d.tell(Instant::now(), MODIFY, "b.tscn");
    let saves = d.read().unwrap();
    assert_eq!(saves.len(), 2);
    assert!(!d.t.lost.load(Ordering::Acquire));
    assert!(d.is_held("a.tscn"), "the next ordinary commit decides");
    assert!(d.t.pending.jobs[&d.path("b.tscn")].intent.is_some());
    d.finish();
    d.chain("a.tscn", 1);
    d.chain("b.tscn", 2);
    d.chain("c.tscn", 1);
}

#[test]
fn a_gap_still_discards_every_held_result() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    d.t.lost.store(true, Ordering::Release);
    d.tell(d.sealed_at("a.tscn") + MS, MODIFY, "a.tscn");
    assert!(d.read().unwrap().is_empty());
    d.finish();
    d.chain("a.tscn", 1);
    let rows = d.t.rows().unwrap();
    assert_eq!(rows[0]["record"]["observation"]["source"], "rescan");
}

#[test]
fn a_locked_database_is_waited_for_once_by_an_early_commit() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn", "b.tscn", "c.tscn"], "first");
    d.write("a.tscn", "second and longer");
    d.tell(Instant::now(), MODIFY, "a.tscn");
    d.t.store.wait_for_locks(Duration::from_secs(2));
    let other = rusqlite::Connection::open(d.base.join("db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    assert_eq!(d.read().unwrap_err(), "storage");
    assert!(started.elapsed() < Duration::from_secs(4));
    other.execute_batch("ROLLBACK").unwrap();
    assert!(d.t.rows().unwrap().is_empty());
}

/// A pause keeps new versions out of the history, and a plain tick reports
/// only its own commit. Neither commits for a notice.
#[test]
fn nothing_is_committed_for_a_notice_while_paused_or_in_a_plain_tick() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    d.write("a.tscn", "second and longer");
    d.tell(Instant::now(), MODIFY, "a.tscn");
    d.t.drain(None).unwrap();
    assert!(d.t.rows().unwrap().is_empty());
    d.finish();
    d.chain("a.tscn", 1);
    d.save_and_hold(&["b.tscn"], "first");
    d.t.staged = Some(BTreeMap::new());
    d.write("b.tscn", "second and longer");
    d.tell(Instant::now(), MODIFY, "b.tscn");
    assert!(d.read().unwrap().is_empty());
    assert!(d.rows("b.tscn").is_empty());
}

/// No notice ever comes for the change. The version is kept, and the file is
/// looked at again without a time for the save.
#[test]
fn an_unreported_change_is_found_soon_after_the_commit() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    d.write("a.tscn", "changed behind the watcher");
    assert_eq!(d.t.tick_batch(Duration::ZERO).unwrap().len(), 1);
    assert_eq!(d.t.looks.len(), 1);
    // A host that is about to stop waits for it like for any other file.
    assert_eq!(d.t.pending(), 1);
    assert!(d.t.next_wake() <= QUIET);
    let later = d.finish();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].received, None);
    d.chain("a.tscn", 2);
    assert_eq!(d.head("a.tscn").unwrap().hash, d.hash("a.tscn"));
}

#[test]
fn a_shared_commit_waits_for_every_file_that_had_its_first_look() {
    let mut d = desk();
    d.save_and_hold(&["a.tscn"], "first");
    let now = Instant::now();
    assert!(d.t.pending.commit_due(now, true), "alone it never waits");
    d.write("late.tscn", "late");
    d.tell(now, MODIFY, "late.tscn");
    d.read().unwrap();
    let late = d.path("late.tscn");
    let mut due = |at: Instant| {
        let mut job = d.t.pending.remove(&late).unwrap();
        job.first = Some((d.t.scope.open(&late).unwrap().stamp(), false));
        job.due = at;
        d.t.pending.insert_if_absent(late.clone(), job);
        d.t.pending.commit_due(now, true)
    };
    assert!(!due(now + VERIFY));
    assert!(due(now + VERIFY + 10 * MS));
}

/// Windows refuses to rename a folder while a file below it is open. A result
/// that waits for its commit must not get in the way of other programs, and
/// the version is still recorded where the file is now.
#[test]
fn a_held_result_does_not_keep_the_folder_from_being_renamed() {
    let mut d = desk();
    fs::create_dir(d.path("old")).unwrap();
    d.save_and_hold(&["old/a.tscn"], "first");
    assert_eq!(d.t.tick_batch(Duration::ZERO).unwrap().len(), 1);
    d.save_and_hold(&["old/a.tscn", "old/b.tscn"], "second and longer");
    fs::rename(d.path("old"), d.path("new")).unwrap();
    let at = Instant::now();
    d.tell(at, FROM, "old");
    d.tell(at, TO, "new");
    d.finish();
    d.finish();
    for name in ["a", "b"] {
        let head = d.head(&format!("new\\{name}.tscn")).unwrap();
        assert_eq!(head.hash, d.hash(&format!("new/{name}.tscn")));
    }
    let rows = d.t.rows().unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    let first = rows[0]["id"].as_i64();
    let linked = rows[1..].iter().filter(|r| r["previous"].as_i64() == first);
    assert_eq!(linked.count(), 1, "{rows:?}");
}

/// Windows names only the folder when it leaves the project. Nothing below it
/// was recorded yet, and the files cannot be read again.
#[test]
fn versions_in_a_folder_that_leaves_are_committed_first() {
    let mut d = desk();
    fs::create_dir(d.path("out")).unwrap();
    d.save_and_hold(&["out/a.tscn", "out/b.tscn"], "first");
    let at = Instant::now();
    fs::rename(d.path("out"), d.base.join("elsewhere")).unwrap();
    d.tell(at, REMOVE, "out");
    assert_eq!(d.read().unwrap().len(), 2);
    d.finish();
    d.chain("out\\a.tscn", 1);
    d.chain("out\\b.tscn", 1);
}

#[test]
fn a_save_right_before_and_one_right_after_a_folder_move_are_both_kept() {
    let mut d = desk();
    fs::create_dir(d.path("old")).unwrap();
    d.save_and_hold(&["old/a.tscn"], "first");
    assert_eq!(d.t.tick_batch(Duration::ZERO).unwrap().len(), 1);
    d.save_and_hold(&["old/a.tscn"], "second and longer");
    let at = Instant::now();
    fs::rename(d.path("old"), d.path("new")).unwrap();
    d.write("new/a.tscn", "third, which is longer still");
    d.tell(at, FROM, "old");
    d.tell(at, TO, "new");
    d.tell(at, MODIFY, "new/a.tscn");
    d.finish();
    assert_eq!(d.head("new\\a.tscn").unwrap().hash, d.hash("new/a.tscn"));
    let rows = d.t.rows().unwrap();
    let ids: Vec<_> = rows.iter().map(|r| r["id"].as_i64()).collect();
    let links: Vec<_> = rows.iter().map(|r| r["previous"].as_i64()).collect();
    assert_eq!(ids.len(), 3, "{rows:?}");
    assert_eq!(links, [None, ids[0], ids[1]], "{rows:?}");
}

/// Every sync the disk is slow for delays the first look at a whole burst.
#[test]
fn a_burst_after_a_quiet_time_shares_one_transaction_with_an_index_too() {
    let mut d = desk();
    let names: Vec<_> = (0..8).map(|n| format!("{n}.tscn")).collect();
    for name in &names {
        d.write(name, "first");
        d.tell(Instant::now(), CREATE, name);
    }
    d.finish();
    let db = d.base.join("db");
    let since = std::time::SystemTime::now();
    d.t.index = Some(index::Worker::start(&d.t.scope, &db, [83; 32], None, since).unwrap());
    d.t.checkpoint_open = true;
    d.step_until(|t| t.index.as_ref().is_some_and(|w| !w.busy()) && !t.checkpoint_open);
    let at = Instant::now();
    for name in &names {
        d.write(name, "second and longer");
        d.tell(at, MODIFY, name);
        d.tell(at, MODIFY, name);
    }
    let first = d.t.rx.try_recv().unwrap();
    assert_eq!(d.t.notice_group(first, 64).unwrap(), 16);
    assert!(!d.t.checkpoint_open);
    // One that the index needs is still handled alone, checkpoint first.
    d.write("new.tscn", "first");
    d.tell(at, CREATE, "new.tscn");
    d.tell(at, MODIFY, "new.tscn");
    d.write("notes.txt", "other");
    d.tell(at, MODIFY, "notes.txt");
    let first = d.t.rx.try_recv().unwrap();
    assert!(!d.t.shares_admission(&first));
    assert_eq!(d.t.notice_group(first, 64).unwrap(), 1);
    d.finish();
    for name in &names {
        d.chain(name, 2);
    }
    d.chain("new.tscn", 1);
}

/// The last file is due between checking and writing an earlier group.
/// Its next save can arrive before control returns from that transaction.
// These tests deliberately stop the observer after a single turn. As
// in reader_jobs, keep other unit tests from taking both process-wide
// permits in between checking availability and starting that turn.
fn isolated_readers() -> bool {
    const KEY: &str = "HHH_WATCH_READER_TEST";
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    if std::env::var(KEY).as_deref() == Ok(test) {
        return false;
    }
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(KEY, test)
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && report.contains("1 passed"),
        "{report} {}",
        String::from_utf8_lossy(&result.stderr)
    );
    true
}

#[test]
fn a_due_replacement_can_finish_while_another_group_is_written() {
    if isolated_readers() {
        return;
    }
    let mut d = desk();
    let file = "song.rpp";
    let path = d.path(file);
    let song = |n| format!("<REAPER_PROJECT 0.1 \"7.0\"\n  TEMPO {n} 4 4\n>\n");
    fs::write(&path, song(1)).unwrap();
    d.tell(Instant::now(), CREATE, file);
    assert_eq!(d.finish().len(), 1);

    let replace = |d: &Desk, at, n| {
        let tmp = "song.rpp.tmp";
        fs::write(d.path(tmp), song(n)).unwrap();
        d.tell(at, CREATE, tmp);
        d.tell(at, MODIFY, tmp);
        d.tell(at, REMOVE, file);
        fs::rename(d.path(tmp), &path).unwrap();
        d.tell(at, FROM, tmp);
        d.tell(at, TO, file);
    };
    d.save_and_hold(&["a.tscn"], "first");
    let at = Instant::now() - QUIET;
    replace(&d, at, 2);
    assert!(d.read().unwrap().is_empty());
    let mut job = d.t.pending.remove(&path).unwrap();
    assert!(job.replace.is_some());
    d.t.claim(&path, &mut job).unwrap();
    assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
    job.queued = at;
    job.due = job.verification_due(Instant::now());
    assert!(job.due <= Instant::now());
    d.t.pending.insert_if_absent(path.clone(), job);

    // An unread notice for this path must still supersede it. A different
    // path cannot move the stability deadline forward either.
    let own = Event::new(MODIFY).add_path(path.clone());
    assert!(
        d.t.start_due_replacement(&[(Instant::now(), own)])
            .is_none()
    );
    let mut waiting = d.t.pending.remove(&path).unwrap();
    let due = waiting.due;
    waiting.due = Instant::now() + Duration::from_secs(20);
    d.t.pending.insert_if_absent(path.clone(), waiting);
    assert!(d.t.start_due_replacement(&[]).is_none());
    let mut waiting = d.t.pending.remove(&path).unwrap();
    waiting.due = due;
    d.t.pending.insert_if_absent(path.clone(), waiting);

    // Other tests may own both process-wide permits.
    let end = Instant::now() + Duration::from_secs(20);
    while !hashing::Permit::available(false) {
        assert!(Instant::now() < end);
        std::thread::sleep(MS);
    }
    d.write("a.tscn", "second");
    d.tell(Instant::now(), MODIFY, "a.tscn");
    assert_eq!(d.read().unwrap().len(), 1);
    // Let the reader finish, but do not give the observer another tick.
    let pending = &d.t.pending.jobs[&path];
    if let Some(worker) = pending.worker.as_ref() {
        while !worker.ready() {
            assert!(Instant::now() < end);
            std::thread::sleep(MS);
        }
    }
    let second = d.hash(file);
    replace(&d, Instant::now(), 3);
    assert_eq!(d.read().unwrap().len(), 1);
    assert_eq!(d.head(file).unwrap().hash, second);
    d.finish();
    d.chain(file, 3);
    d.chain("a.tscn", 2);
}

#[test]
fn three_due_replacements_can_use_two_readers_during_a_group_commit() {
    if isolated_readers() {
        return;
    }
    let mut d = desk();
    let files = ["a.rpp", "b.rpp", "c.rpp"];
    let song = |n| format!("<REAPER_PROJECT 0.1 \"7.0\"\n  TEMPO {n} 4 4\n>\n");
    for file in files {
        fs::write(d.path(file), song(1)).unwrap();
        d.tell(Instant::now(), CREATE, file);
    }
    assert_eq!(d.finish().len(), files.len());
    let replace = |d: &Desk, at, n| {
        for file in files {
            let tmp = format!("{file}.tmp");
            fs::write(d.path(&tmp), song(n)).unwrap();
            d.tell(at, CREATE, &tmp);
            d.tell(at, MODIFY, &tmp);
            d.tell(at, REMOVE, file);
            fs::rename(d.path(&tmp), d.path(file)).unwrap();
            d.tell(at, FROM, &tmp);
            d.tell(at, TO, file);
        }
    };
    d.save_and_hold(&["a.tscn"], "first");
    let at = Instant::now() - QUIET;
    replace(&d, at, 2);
    assert!(d.read().unwrap().is_empty());
    for file in files {
        let path = d.path(file);
        let mut job = d.t.pending.remove(&path).unwrap();
        d.t.claim(&path, &mut job).unwrap();
        assert!(job.replace.is_some());
        assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
        job.queued = at;
        job.due = job.verification_due(Instant::now());
        d.t.pending.insert_if_absent(path, job);
    }
    let second = d.hash(files[0]);
    let end = Instant::now() + Duration::from_secs(20);
    while !hashing::Permit::available(false) {
        assert!(Instant::now() < end);
        std::thread::sleep(MS);
    }
    d.write("a.tscn", "second");
    d.tell(Instant::now(), MODIFY, "a.tscn");
    assert_eq!(d.read().unwrap().len(), 1);
    // Neither the third path nor the second can rely on another tick
    // between the forced commit and the following overwrite.
    for file in files {
        let job = &d.t.pending.jobs[&d.path(file)];
        if let Some(worker) = &job.worker {
            while !worker.ready() {
                assert!(Instant::now() < end);
                std::thread::sleep(MS);
            }
        }
    }
    replace(&d, Instant::now(), 3);
    assert_eq!(d.read().unwrap().len(), files.len());
    for file in files {
        assert_eq!(d.head(file).unwrap().hash, second);
    }
    d.finish();
    for file in files {
        d.chain(file, 3);
    }
    d.chain("a.tscn", 2);
}

const SONG: &str = "waiting.rpp";
const SCENE: &str = "waiting.tscn";

fn generation(file: &str, n: u8) -> String {
    match file {
        SONG => format!("<REAPER_PROJECT 0.1 \"7.0\"\n  TEMPO {n} 4 4\n>\n"),
        SCENE => text(&format!("scene {n}")),
        _ => unreachable!(),
    }
}

fn first_generation(file: &str) -> Desk {
    let mut d = desk();
    fs::write(d.path(file), generation(file, 1)).unwrap();
    d.tell(Instant::now(), CREATE, file);
    assert_eq!(d.finish().len(), 1);
    d
}

fn replace_generation(d: &Desk, file: &str, at: Instant, n: u8) {
    let tmp = format!("{file}.tmp");
    fs::write(d.path(&tmp), generation(file, n)).unwrap();
    d.tell(at, CREATE, &tmp);
    d.tell(at, MODIFY, &tmp);
    d.tell(at, REMOVE, file);
    fs::rename(d.path(&tmp), d.path(file)).unwrap();
    d.tell(at, FROM, &tmp);
    d.tell(at, TO, file);
}

#[test]
fn a_queue_of_uncontended_admissions_does_not_cost_a_due_replacement() {
    admissions(SONG, false);
}

#[test]
fn a_reader_started_just_before_a_notice_burst_can_finish_both_passes() {
    admissions(SONG, true);
}

fn admissions(file: &str, started: bool) {
    let mut d = first_generation(file);
    let path = d.path(file);
    let at = Instant::now() - QUIET;
    replace_generation(&d, file, at, 2);
    assert!(d.read().unwrap().is_empty());
    let mut job = d.t.pending.remove(&path).unwrap();
    d.t.claim(&path, &mut job).unwrap();
    assert!(job.claimed && job.replace.is_some());
    assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
    job.queued = at;
    job.due = job.verification_due(Instant::now());
    assert!(job.due <= Instant::now());
    d.t.pending.insert_if_absent(path.clone(), job);

    // The observer can spend the rest of the interval draining unrelated
    // groups even when every BEGIN succeeds immediately. It gets no step
    // to poll the pending job before the next replacement.
    let end = Instant::now() + Duration::from_secs(20);
    while !hashing::Permit::available(false) {
        assert!(Instant::now() < end);
        std::thread::sleep(MS);
    }
    if started {
        assert!(d.t.tick_batch(Duration::ZERO).unwrap().is_empty());
        assert!(d.t.pending.jobs[&path].worker.is_some());
    }
    for i in 0..3 {
        d.write("other.tscn", &i.to_string());
        d.tell(Instant::now(), MODIFY, "other.tscn");
        assert!(d.read().unwrap().is_empty());
    }
    #[cfg(debug_assertions)]
    assert!(d.t.pending.jobs[&path].progress.stable.is_some());
    if let Some(worker) = &d.t.pending.jobs[&path].worker {
        while !worker.ready() {
            assert!(Instant::now() < end);
            std::thread::sleep(MS);
        }
    }
    let second = d.hash(file);
    assert_eq!(d.rows(file).len(), 1);
    replace_generation(&d, file, Instant::now(), 3);
    assert_eq!(d.read().unwrap().len(), 1);
    assert_eq!(d.head(file).unwrap().hash, second);
    d.finish();
    d.chain(file, 3);
    d.chain("other.tscn", 1);
}

#[test]
fn admission_lock_does_not_cost_a_claimed_sibling() {
    if isolated_readers() {
        return;
    }
    blocked_writer(SONG, false, true);
}

#[test]
fn commit_lock_does_not_cost_a_claimed_sibling() {
    if isolated_readers() {
        return;
    }
    blocked_writer(SONG, true, true);
}

#[test]
fn writer_timeout_is_still_a_gap_before_or_after_admission() {
    for commit in [false, true] {
        blocked_writer(SONG, commit, false);
    }
}

fn blocked_writer(file: &str, commit: bool, release: bool) {
    writer_during_save(file, commit, release, true);
}

#[test]
fn a_direct_scene_survives_a_busy_writer() {
    if isolated_readers() {
        return;
    }
    writer_during_save(SCENE, true, true, false);
}

#[test]
fn a_claimed_replacement_can_take_its_first_look_during_a_busy_begin() {
    let mut d = first_generation(SCENE);
    let path = d.path(SCENE);
    let at = Instant::now() - QUIET;
    replace_generation(&d, SCENE, at, 2);
    d.read().unwrap();
    let mut job = d.t.pending.remove(&path).unwrap();
    d.t.claim(&path, &mut job).unwrap();
    assert!(job.first.is_none());
    job.due = Instant::now();
    d.t.pending.insert_if_absent(path.clone(), job);
    d.t.grouping = true;
    let due = d.t.writer_deadline().unwrap();
    let other = rusqlite::Connection::open(d.base.join("db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let unlock = std::thread::spawn(move || {
        std::thread::sleep(160 * MS);
        other.execute_batch("ROLLBACK").unwrap();
    });
    d.t.with_writer(due, &[], &[], |_| ()).unwrap();
    unlock.join().unwrap();
    let job = &d.t.pending.jobs[&path];
    assert!(job.first.is_some() || job.worker.is_some() || job.ready.is_some());
    assert_eq!(d.rows(SCENE).len(), 1);
    d.finish();
    d.chain(SCENE, 2);
}

#[test]
fn a_bounded_replacement_is_sampled_before_a_writer_can_block_it() {
    let mut d = first_generation(SCENE);
    let path = d.path(SCENE);
    let at = Instant::now();
    replace_generation(&d, SCENE, at, 2);
    d.read().unwrap();
    let job = &d.t.pending.jobs[&path];
    assert!(job.replace.is_some());
    assert!(job.due <= at + QUIET - VERIFY - VERIFY);
}

fn writer_during_save(file: &str, commit: bool, release: bool, replace: bool) {
    let mut d = first_generation(file);
    let write = |d: &Desk, at: Instant, n| {
        if replace {
            replace_generation(d, file, at, n);
        } else {
            fs::write(d.path(file), generation(file, n)).unwrap();
            d.tell(at, MODIFY, file);
        }
    };
    let path = d.path(file);
    if commit {
        d.save_and_hold(&["first.tscn"], "old");
    }
    let at = Instant::now() - QUIET;
    write(&d, at, 2);
    assert!(d.read().unwrap().is_empty());
    let mut job = d.t.pending.remove(&path).unwrap();
    d.t.claim(&path, &mut job).unwrap();
    assert!(job.claimed && job.replace.is_some() == replace);
    assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
    job.queued = at;
    let second = d.hash(file);
    d.write("first.tscn", "new");
    let other = rusqlite::Connection::open(d.base.join("db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let limit = if release {
        Duration::from_secs(2)
    } else {
        200 * MS
    };
    d.t.store.wait_for_locks(limit);
    job.due = Instant::now() + 30 * MS;
    d.t.pending.insert_if_absent(path.clone(), job);
    d.tell(Instant::now(), MODIFY, "first.tscn");
    if !release {
        // A real lock timeout must still report failure. Never publish the
        // pending result after a gap, even if the reader has finished.
        assert_eq!(d.read().unwrap_err(), "storage");
        assert!(d.t.lost.load(Ordering::Acquire));
        assert_eq!(d.rows(file).len(), 1);
        assert!(d.rows("first.tscn").is_empty());
        assert_eq!(commit, d.is_held("first.tscn"));
        assert_eq!(d.t.store.writer_timeout().unwrap(), limit);
        other.execute_batch("ROLLBACK").unwrap();
        return;
    }
    let unblock = std::thread::spawn(move || {
        std::thread::sleep(200 * MS);
        other.execute_batch("ROLLBACK").unwrap();
    });
    let saved = d.read().unwrap();
    unblock.join().unwrap();
    assert_eq!(saved.len(), usize::from(commit));
    assert_eq!(d.rows(file).len(), 1);
    assert_eq!(d.t.store.writer_timeout().unwrap(), limit);
    assert!(!d.t.lost.load(Ordering::Acquire));
    let pending = &d.t.pending.jobs[&path];
    if let Some(worker) = &pending.worker {
        let end = Instant::now() + Duration::from_secs(20);
        while !worker.ready() {
            assert!(Instant::now() < end);
            std::thread::sleep(MS);
        }
    }
    write(&d, Instant::now(), 3);
    d.read().unwrap();
    assert_eq!(d.head(file).unwrap().hash, second);
    d.finish();
    d.chain(file, 3);
}

/// A bounded reader can be due first when a sibling has to commit, or
/// already running when unrelated notices occupy the next observer turn.
#[test]
fn a_scene_replacement_survives_a_busy_writer_and_unrelated_notices() {
    // The assertions depend on a free recording lane. Run in a fresh
    // process so unrelated tests cannot take it after the availability check.
    const MARK: &str = "HHH_TEST_SCENE_REPLACEMENT";
    if std::env::var_os(MARK).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "watch::seal::tests::a_scene_replacement_survives_a_busy_writer_and_unrelated_notices",
                "--nocapture",
            ])
            .env(MARK, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    blocked_writer(SCENE, true, true);
    blocked_writer(SCENE, false, true);
    blocked_writer(SCENE, true, false);
    admissions(SCENE, true);
}

// The next burst can acquire SQLite's writer before the usual metadata
// sample at 500ms. An admitted, proven replacement must be ready to use a
// reader then. The data and both checks still wait for the full quiet time.
#[test]
fn a_late_writer_can_cover_a_small_replacements_first_check() {
    let mut d = desk();
    let file = "late.rpp";
    let path = d.path(file);
    let song = |n| format!("<REAPER_PROJECT 0.1 \"7.0\"\n  TEMPO {n} 4 4\n>\n");
    fs::write(&path, song(1)).unwrap();
    d.tell(Instant::now(), CREATE, file);
    assert_eq!(d.finish().len(), 1);
    let temp = "late.rpp.tmp";
    fs::write(d.path(temp), song(2)).unwrap();
    fs::rename(d.path(temp), &path).unwrap();
    let at = Instant::now();
    for (kind, name) in [
        (CREATE, temp),
        (MODIFY, temp),
        (REMOVE, file),
        (FROM, temp),
        (TO, file),
        (MODIFY, file),
    ] {
        d.tell(at, kind, name);
    }
    assert!(d.read().unwrap().is_empty());
    let mut job = d.t.pending.remove(&path).unwrap();
    assert!(job.replace.is_some());
    let blocked = at + 460 * MS;
    assert!(job.due < blocked);
    d.t.claim(&path, &mut job).unwrap();
    assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
    assert!(job.worker.is_none());
    let due = job.verification_due(job.due);
    assert!(due >= at + QUIET && due >= job.queued + VERIFY);
    assert_eq!(d.rows(file).len(), 1);

    // A different stamp at the first look restarts verification there.
    let observed = at + QUIET;
    let prior = job.admission.take();
    assert_eq!(job.verification_due(observed), observed + VERIFY);
    job.admission = prior;
    // At the boundary the owner has not waited for the reader yet.
    job.due = Instant::now() + (due - blocked).min(350 * MS);
    let next = job.due;
    d.t.pending.insert_if_absent(path.clone(), job);
    d.t.grouping = true;
    assert_eq!(d.t.writer_deadline(), Some(next));
    d.t.start_due_replacements(&[], &[]);
    let mut job = d.t.pending.remove(&path).unwrap();
    assert!(job.worker.is_none());
    // Real edits between the samples invalidate both paths.
    fs::write(&path, song(300)).unwrap();
    job.due = Instant::now();
    d.t.pending.insert_if_absent(path.clone(), job);
    d.t.start_due_replacements(&[], &[]);
    let mut job = d.t.pending.remove(&path).unwrap();
    assert!(job.worker.is_none());
    assert_eq!(d.t.prepare(&path, &mut job), Err("unstable"));
    assert_eq!(d.rows(file).len(), 1);
}

fn project(tempo: u16) -> String {
    format!("<REAPER_PROJECT 0.1 \"7.0\"\n  TEMPO {tempo} 4 4\n>\n")
}

fn direct_project(file: &str) -> Desk {
    let mut d = desk();
    fs::write(d.path(file), project(1)).unwrap();
    d.tell(Instant::now(), CREATE, file);
    assert_eq!(d.finish().len(), 1);
    d
}

#[test]
fn a_direct_version_does_not_wait_for_the_owner_between_the_digests() {
    if isolated_readers() {
        return;
    }
    let file = "live.rpp";
    let mut d = direct_project(file);
    let path = d.path(file);
    fs::write(&path, project(2)).unwrap();
    let second = d.hash(file);
    let at = Instant::now();
    d.tell(at, MODIFY, file);
    d.step_until(|t| {
        t.pending
            .jobs
            .get(&path)
            .is_some_and(|job| job.worker.is_some())
    });
    assert!(Instant::now() >= at + QUIET);
    let job = &d.t.pending.jobs[&path];
    assert!(job.claimed && job.replace.is_none());
    assert!(job.early == Some(Early::Version));
    // Omit every subsequent step until the next save. The owner has no
    // opportunity to start a separate verification pass.
    let end = Instant::now() + Duration::from_secs(20);
    while !job.worker.as_ref().unwrap().ready() {
        assert!(Instant::now() < end);
        std::thread::sleep(MS);
    }
    assert_eq!(d.rows(file).len(), 1);
    fs::write(&path, project(3)).unwrap();
    d.tell(Instant::now(), MODIFY, file);
    assert_eq!(d.read().unwrap().len(), 1);
    assert_eq!(d.head(file).unwrap().hash, second);
    d.finish();
    d.chain(file, 3);
    // The same bytes in the same file still follow the ordinary no-op
    // path. Only a proven replacement may rebind an identical revision.
    fs::write(&path, project(3)).unwrap();
    d.tell(Instant::now(), MODIFY, file);
    assert!(d.finish().is_empty());
    d.chain(file, 3);
}

#[test]
fn a_busy_linked_reader_retries_without_switching_to_a_split_read() {
    if isolated_readers() {
        return;
    }
    let file = "busy.rpp";
    let mut d = direct_project(file);
    let path = d.path(file);
    fs::write(&path, project(2)).unwrap();
    d.tell(Instant::now() - QUIET, MODIFY, file);
    d.read().unwrap();
    let mut job = d.t.pending.remove(&path).unwrap();
    d.t.claim(&path, &mut job).unwrap();
    assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
    d.t.grouping = true;
    job.due = Instant::now();
    let occupied = [
        crate::reader::Slot::recording().unwrap(),
        crate::reader::Slot::recording().unwrap(),
    ];
    assert_eq!(
        d.t.read_claimed_version(&path, &mut job),
        Some(Err("reader_busy"))
    );
    assert!(job.first.is_some() && job.worker.is_none());
    drop(occupied);
    assert_eq!(d.t.read_claimed_version(&path, &mut job), Some(Ok(())));
    assert!(job.worker.is_some());
    d.t.pending.insert_if_absent(path, job);
    d.finish();
    d.chain(file, 2);
}

#[test]
fn a_direct_reader_cannot_use_an_early_or_superseded_sample() {
    let file = "changed.rpp";
    let mut d = direct_project(file);
    let path = d.path(file);
    fs::write(&path, project(2)).unwrap();
    d.tell(Instant::now(), MODIFY, file);
    assert!(d.read().unwrap().is_empty());
    let mut job = d.t.pending.remove(&path).unwrap();
    d.t.claim(&path, &mut job).unwrap();
    assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
    d.t.grouping = true;
    job.due = Instant::now() + Duration::from_secs(60);
    assert!(d.t.read_claimed_version(&path, &mut job).is_none());
    job.due = Instant::now();
    let prior = d.t.present.remove(&path).unwrap();
    assert!(d.t.read_claimed_version(&path, &mut job).is_none());
    d.t.present.insert(path.clone(), prior);
    fs::write(&path, project(300)).unwrap();
    assert!(d.t.read_claimed_version(&path, &mut job).is_none());
    assert!(job.worker.is_none());
    assert_eq!(d.t.prepare(&path, &mut job), Err("unstable"));
    assert_eq!(d.rows(file).len(), 1);
}

#[test]
fn a_direct_sibling_needs_its_own_claim_and_deadline() {
    let file = "sibling.rpp";
    let mut d = direct_project(file);
    let path = d.path(file);
    fs::write(&path, project(2)).unwrap();
    let second = d.hash(file);
    let at = Instant::now() - QUIET;
    d.tell(at, MODIFY, file);
    assert!(d.read().unwrap().is_empty());
    let mut job = d.t.pending.remove(&path).unwrap();
    d.t.claim(&path, &mut job).unwrap();
    assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
    job.queued = at;
    let due = job.verification_due(Instant::now());
    assert!(due <= Instant::now());
    job.due = Instant::now() + Duration::from_secs(60);
    d.t.pending.insert_if_absent(path.clone(), job);
    d.t.grouping = true;
    d.t.start_due_directs();
    let mut job = d.t.pending.remove(&path).unwrap();
    assert!(job.worker.is_none());
    job.due = due;
    job.claimed = false;
    d.t.pending.insert_if_absent(path.clone(), job);
    d.t.start_due_directs();
    let mut job = d.t.pending.remove(&path).unwrap();
    assert!(job.worker.is_none());
    job.claimed = true;
    d.t.pending.insert_if_absent(path.clone(), job);
    let until = Instant::now() + Duration::from_secs(20);
    while d.t.pending.jobs[&path].worker.is_none() {
        assert!(Instant::now() < until);
        d.t.start_due_directs();
        std::thread::sleep(MS);
    }
    while !d.t.pending.jobs[&path].worker.as_ref().unwrap().ready() {
        assert!(Instant::now() < until);
        std::thread::sleep(MS);
    }
    fs::write(&path, project(3)).unwrap();
    d.tell(Instant::now(), MODIFY, file);
    assert_eq!(d.read().unwrap().len(), 1);
    assert_eq!(d.head(file).unwrap().hash, second);
    d.finish();
    d.chain(file, 3);
}

#[test]
fn forced_sync_checks_three_due_direct_writes_without_another_tick() {
    if isolated_readers() {
        return;
    }
    let mut d = desk();
    let files = ["a.rpp", "b.rpp", "c.rpp"];
    let write = |d: &Desk, kind, at, n| {
        for file in files {
            fs::write(d.path(file), project(n)).unwrap();
            d.tell(at, kind, file);
        }
    };
    write(&d, CREATE, Instant::now(), 1);
    assert_eq!(d.finish().len(), files.len());
    d.save_and_hold(&["a.tscn"], "first");
    let at = Instant::now() - QUIET;
    write(&d, MODIFY, at, 2);
    assert!(d.read().unwrap().is_empty());
    for file in files {
        let path = d.path(file);
        let mut job = d.t.pending.remove(&path).unwrap();
        d.t.claim(&path, &mut job).unwrap();
        assert!(job.replace.is_none());
        assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
        job.queued = at;
        job.due = job.verification_due(Instant::now());
        assert!(job.due <= Instant::now());
        d.t.pending.insert_if_absent(path, job);
    }
    let second = d.hash(files[0]);
    let end = Instant::now() + Duration::from_secs(20);
    while !hashing::Permit::available(false) {
        assert!(Instant::now() < end);
        std::thread::sleep(MS);
    }
    d.write("a.tscn", "second");
    d.tell(Instant::now(), MODIFY, "a.tscn");
    assert_eq!(d.read().unwrap().len(), 1);
    // Do not give the observer another turn before the next overwrite.
    for file in files {
        let job = &d.t.pending.jobs[&d.path(file)];
        if let Some(worker) = &job.worker {
            while !worker.ready() {
                assert!(Instant::now() < end);
                std::thread::sleep(MS);
            }
        }
    }
    write(&d, MODIFY, Instant::now(), 3);
    assert_eq!(d.read().unwrap().len(), files.len());
    for file in files {
        assert_eq!(d.head(file).unwrap().hash, second);
    }
    d.finish();
    for file in files {
        d.chain(file, 3);
    }
    d.chain("a.tscn", 2);
}

#[test]
fn forced_sync_refuses_unready_superseded_or_uncertain_direct_writes() {
    use notify::event::Flag;
    for mode in [
        "own",
        "parent",
        "rescan",
        "early",
        "unclaimed",
        "backlog",
        "changed",
        "admission",
    ] {
        let file = "unready.rpp";
        let mut d = direct_project(file);
        let path = d.path(file);
        d.save_and_hold(&["sibling.tscn"], "first");
        fs::write(&path, project(2)).unwrap();
        let at = Instant::now() - QUIET;
        d.tell(at, MODIFY, file);
        assert!(d.read().unwrap().is_empty());
        let mut job = d.t.pending.remove(&path).unwrap();
        d.t.claim(&path, &mut job).unwrap();
        assert_eq!(d.t.prepare(&path, &mut job), Err("checking"));
        job.queued = at;
        job.due = job.verification_due(Instant::now());
        assert!(job.due <= Instant::now());
        let mut note = Event::new(MODIFY).add_path(d.path("sibling.tscn"));
        match mode {
            "own" => note = note.add_path(path.clone()),
            "parent" => note = note.add_path(d.root.clone()),
            "rescan" => note = note.set_flag(Flag::Rescan),
            "early" => job.due = Instant::now() + Duration::from_secs(60),
            "unclaimed" => job.claimed = false,
            "backlog" => d.t.backlog = true,
            "changed" => fs::write(&path, project(300)).unwrap(),
            "admission" => job.admission = None,
            _ => unreachable!(),
        }
        d.t.pending.insert_if_absent(path.clone(), job);
        d.t.grouping = true;
        d.t.saved.clear();
        d.t.commit_before(&[(Instant::now(), note)]).unwrap();
        assert_eq!(d.t.saved.len(), 1, "{mode}");
        let pending = &d.t.pending.jobs[&path];
        assert!(
            pending.worker.is_none() && pending.ready.is_none(),
            "{mode}"
        );
        assert_eq!(d.rows(file).len(), 1, "{mode}");
    }
}
