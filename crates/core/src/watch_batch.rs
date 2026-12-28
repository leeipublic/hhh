//! One durable commit for live files that settle together. Saving many files
//! at once used to cost one disk sync, and one pass of the host's own work,
//! per file. The last files of a burst could be overwritten before their turn.
//! For the same reason their first looks are claimed in one transaction.
//!
//! Nothing here shortens a check. A result joins only after both digests
//! agreed, stays in the ordinary queue where a newer notice replaces it, and
//! is reopened and compared again right before the commit. If the shared
//! transaction is refused, every file is judged on its own. On Windows the
//! reader does that last comparison itself, and its result is committed before
//! a newer notice is handled (see `watch_seal`).
use super::*;

/// The longest a verified result waits for the rest of its burst. Whatever
/// misses the commit waits for its whole disk sync before the next look, and
/// that can take longer than the file keeps its contents. On Windows a held
/// result is sealed (see `watch_seal`), so waiting for the second look at every
/// file of the burst and for its readers cannot cost it its place.
pub(super) const HOLD: Duration = Duration::from_millis(if cfg!(windows) { 600 } else { 50 });
/// After a stall of at least this long past the deadline, half of it is added
/// once for the files that the stall kept from joining (see
/// `let_late_files_join`).
pub(super) const STALL: Duration = Duration::from_millis(50);
/// A live file due this soon belongs to the burst in progress. On Windows that
/// is every file that had its first look.
pub(super) const JOIN: Duration = if cfg!(windows) {
    VERIFY
} else {
    Duration::from_millis(10)
};
/// First looks due this soon are claimed with the one that is due now. On
/// Windows one sync serves a whole burst: the first look at a package comes
/// right after its notice, at any other file this much later.
const CLAIM_AHEAD: Duration = Duration::from_millis(if cfg!(windows) { 525 } else { 25 });
/// The longest a final commit works through notices that arrived before it.
/// Eighty new files took 0.4 s on the reference PC, one disk sync per four.
const LAST_NOTICES: Duration = Duration::from_secs(1);
const FILES: usize = if cfg!(windows) { 64 } else { 16 };
/// Files of this size or larger are always committed on their own.
const BYTES: u64 = hashing::THRESHOLD;
/// Bound on the inputs and comparison data held outside the reader slots.
const HELD_BYTES: u64 = if cfg!(windows) { 4 * BYTES } else { BYTES };

pub(super) struct Ready {
    pub(super) opened: crate::scope::Kept,
    pub(super) write: Write,
}
impl Ready {
    fn bytes(&self) -> u64 {
        weight(&self.opened, &self.write)
    }
}
fn weight(opened: &crate::scope::Kept, write: &Write) -> u64 {
    opened.size + write.tokens.as_ref().map_or(0, |t| t.len() as u64 * 32)
}
pub(super) fn full(held: &[&Ready]) -> bool {
    full_with_group(held, &[])
}
pub(super) fn full_with_group(held: &[&Ready], group: &[Held]) -> bool {
    held.len() + group.len() >= FILES
        || held
            .iter()
            .map(|r| r.bytes())
            .chain(group.iter().map(|h| weight(&h.opened, &h.write)))
            .sum::<u64>()
            >= HELD_BYTES
}

/// A verified result on its way into a shared transaction.
pub(super) struct Held {
    pub(super) path: PathBuf,
    pub(super) job: Job,
    pub(super) opened: crate::scope::Kept,
    pub(super) write: Write,
    pub(super) repair: Option<crate::store::catalog::Repair>,
    // The name holds something else by now, so it needs another look.
    pub(super) moved: bool,
}
impl Held {
    fn entry(&self) -> Verified<'_> {
        self.write
            .entry(&self.opened, self.job.intent, self.repair.as_ref())
    }
}
/// What a shared commit left to its caller.
pub(super) struct Outcome {
    // Not written, with the reason if it was tried or is hopeless.
    pub(super) refused: Vec<(Held, Option<&'static str>)>,
    // Durable, but the follow-up failed.
    pub(super) broken: Vec<(PathBuf, Job, &'static str)>,
    pub(super) fatal: Result<()>,
}

impl Write {
    pub(super) fn entry<'a>(
        &'a self,
        opened: &'a crate::scope::Kept,
        intent: Option<i64>,
        repair: Option<&'a crate::store::catalog::Repair>,
    ) -> Verified<'a> {
        Verified {
            input: Commit {
                epoch: self.epoch,
                relative: &opened.relative,
                identity: &opened.identity,
                hash: &self.hash,
                previous: self.previous,
                record: &self.record,
                tokens: self.tokens.as_deref(),
            },
            moved_from: self.moved.as_ref().map(|(from, _)| from.as_str()),
            intent,
            expected: self.expected,
            local_changes: self.local_changes.as_ref(),
            repair,
        }
    }
}

impl Tracker {
    /// Like [`Self::tick`], but live files that settle together are committed
    /// in one transaction. Returns every version this call committed, in
    /// commit order, and never leaves one for a later call. If an error stops
    /// the call after a commit, the versions are returned first and the next
    /// call reports the error without doing any work.
    pub fn tick_batch(&mut self, wait: Duration) -> Result<Vec<Saved>> {
        self.deliver(false, |t| t.step(wait))
    }
    /// Commit what is already verified without waiting for the rest of its
    /// burst. For a host whose time is up before it stops or pauses: nothing
    /// comes after this call, so it works through the waiting notices itself.
    /// Without a verified result there is nothing to do, and no wait.
    pub fn commit_held(&mut self) -> Result<Vec<Saved>> {
        self.deliver(true, |t| {
            if t.pending.jobs.values().all(|job| job.ready.is_none()) {
                return Ok(());
            }
            let until = Instant::now() + LAST_NOTICES;
            t.drain(None)?;
            while t.backlog {
                if Instant::now() >= until {
                    return Ok(());
                }
                t.drain(None)?;
            }
            t.commit_ready()?;
            t.close_checkpoint()
        })
    }
    /// The error a call kept back because it still had versions to report.
    /// For a host that makes no further call.
    pub fn take_failure(&mut self) -> Option<&'static str> {
        self.failure.take()
    }
    fn deliver(
        &mut self,
        _flush: bool,
        work: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Vec<Saved>> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        self.saved.clear();
        #[cfg(debug_assertions)]
        self.last_timing.clear();
        self.grouping = true;
        #[cfg(windows)]
        let result = self.buffered(work, _flush);
        #[cfg(not(windows))]
        let result = work(self);
        self.grouping = false;
        let saved = std::mem::take(&mut self.saved);
        match result {
            Err(error) if saved.is_empty() => Err(error),
            Err(error) => {
                self.failure = Some(error);
                Ok(saved)
            }
            Ok(()) => Ok(saved),
        }
    }

    /// Moves, recovery, rechecks and large files keep their own transaction.
    pub(super) fn shares_commit(
        &self,
        job: &Job,
        opened: &crate::scope::Kept,
        write: &Write,
    ) -> bool {
        #[cfg(target_os = "macos")]
        if write.displaced.is_some() {
            return false;
        }
        // finish() turns away a package whose body could not be read.
        #[cfg(any(windows, target_os = "macos"))]
        if job.early == Some(Early::Package) && write.tokens.is_none() {
            return false;
        }
        self.grouping
            && self.staged.is_none()
            && job.source == Source::Live
            && write.moved.is_none()
            && weight(opened, write) < BYTES
    }

    /// Commit the verified results. The caller has just drained the inbox
    /// while they were still queued, so a newer save has replaced its older
    /// result and a gap has discarded them all.
    pub(super) fn commit_ready(&mut self) -> Result<()> {
        let epoch = self.epoch;
        // A pause can arrive while results are held. finish() then keeps them
        // out of the history, like any other result verified while paused.
        let shared = self.grouping && self.staged.is_none();
        let mut group = Vec::new();
        let mut done = Vec::new();
        for (path, mut job) in self.pending.take_ready(shared) {
            let Some(ready) = job.ready.take() else {
                continue;
            };
            let Ready { opened, write } = *ready;
            if !shared {
                let outcome = self.finish(&path, &mut job, opened, write);
                return self.conclude(path, job, epoch, outcome);
            }
            #[cfg(windows)]
            let checked = match &write.seal {
                Some(seal) => self.recheck_sealed(&path, &mut job, &opened, &write, seal),
                None => self
                    .recheck(&path, &mut job, &opened, &write)
                    .map(|()| false),
            };
            #[cfg(not(windows))]
            let checked = self
                .recheck(&path, &mut job, &opened, &write)
                .map(|()| false);
            match checked {
                Ok(moved) => {
                    let repair = self.repair(&path, &job, (&opened.relative, opened.size));
                    group.push(Held {
                        path,
                        job,
                        opened,
                        write,
                        repair,
                        moved,
                    });
                }
                Err(error) => done.push((path, job, error)),
            }
        }
        // Finish what is already durable before a failed file can start a
        // recovery that replaces the queue.
        let Outcome {
            refused,
            broken,
            mut fatal,
        } = self.store_group(group, &[]);
        done.extend(broken);
        let mut unusable = None;
        for (held, error) in refused {
            let Held {
                path,
                mut job,
                opened,
                write,
                ..
            } = held;
            let result = match error.or(unusable) {
                Some(error) => Err(error),
                // Time has passed since the first look, so finish() drains
                // the inbox and compares the file again.
                None => self.finish(&path, &mut job, opened, write),
            };
            match result {
                Ok(()) => fatal = fatal.and(self.conclude(path, job, epoch, result)),
                Err(error) => {
                    if matches!(error, "storage" | "full") {
                        unusable = Some(error);
                    }
                    done.push((path, job, error));
                }
            }
        }
        for (path, job, error) in done {
            // This error ends the observer. The remaining tickets stay in the
            // queue for the next start, without one more wait for each file.
            fatal?;
            fatal = self.conclude(path, job, epoch, Err(error));
        }
        fatal
    }

    /// The error is empty if nothing was tried.
    fn store_alone(
        &self,
        held: &Held,
        unusable: Option<&'static str>,
    ) -> std::result::Result<Option<i64>, Option<&'static str>> {
        #[cfg(windows)]
        if unusable.is_none() && held.write.seal.is_some() {
            return self.store.commit_verified(&held.entry()).map_err(Some);
        }
        #[cfg(not(windows))]
        let _ = held;
        Err(unusable)
    }
    /// One transaction for the whole group. If it is refused, nothing was
    /// written, and one stale or refused file must not cost the others their
    /// save: a sealed version is tried alone right here, any other is left to
    /// the caller. Only what is durable is concluded, which never drains.
    pub(super) fn store_group(
        &mut self,
        group: Vec<Held>,
        _notices: &[(Instant, Event)],
    ) -> Outcome {
        let epoch = self.epoch;
        let entries: Vec<_> = group.iter().map(Held::entry).collect();
        #[cfg(windows)]
        let result = if !entries.is_empty()
            && let Some(due) = self.writer_deadline()
        {
            self.with_writer(due, _notices, &group, |writer| writer.commit(&entries))
                .map_err(|error| (error, true))
                .and_then(|result| result.map_err(|error| (error, false)))
        } else {
            self.store.commit_together(&entries)
        };
        #[cfg(not(windows))]
        let result = self.store.commit_together(&entries);
        let (mut ids, mut unusable) = match result {
            Ok(ids) => (ids.into_iter().map(Some).collect(), None),
            // Elsewhere finish() waits for the lock a second time.
            Err((error, true)) if cfg!(windows) => (vec![None; entries.len()], Some(error)),
            Err(_) => (vec![None; entries.len()], None),
        };
        drop(entries);
        let mut outcome = Outcome {
            refused: vec![],
            broken: vec![],
            fatal: Ok(()),
        };
        for mut held in group {
            let stored = match ids.remove(0) {
                Some(inserted) => Ok(inserted),
                None => self.store_alone(&held, unusable),
            };
            let inserted = match stored {
                Ok(inserted) => inserted,
                Err(error) => {
                    // A disk that is full or locked refuses the rest as well.
                    unusable = error.filter(|e| matches!(*e, "storage" | "full"));
                    outcome.refused.push((held, error));
                    continue;
                }
            };
            if unusable.is_some() {
                // The version is durable. Its picture is one more write.
                held.write.scene = None;
            }
            let Held {
                path,
                mut job,
                opened,
                write,
                moved,
                ..
            } = held;
            match self.committed(&path, &mut job, opened, write, inserted) {
                Ok(()) => {
                    #[cfg(windows)]
                    if moved {
                        self.look_again(path.clone());
                    }
                    #[cfg(not(windows))]
                    let _ = moved;
                    let result = self.conclude(path, job, epoch, Ok(()));
                    outcome.fatal = outcome.fatal.and(result);
                }
                Err(error) => {
                    if matches!(error, "storage" | "full") {
                        unusable = Some(error);
                    }
                    outcome.broken.push((path, job, error));
                }
            }
        }
        outcome
    }

    /// A single tick reports only its own commit, a batch all of them.
    pub(super) fn start_delivery(&mut self) {
        if self.grouping {
            return;
        }
        self.saved.clear();
        #[cfg(debug_assertions)]
        self.last_timing.clear();
    }

    /// Claim the ticket together with the other first looks of its burst.
    /// `None` leaves every ticket as it was, for a claim of its own.
    pub(super) fn claim_neighbours(&mut self, seq: i64, name: &str) -> Option<u8> {
        let until = Instant::now() + CLAIM_AHEAD;
        let paths: Vec<_> = self
            .pending
            .unclaimed(until)
            .take(FILES - 1)
            .map(|(path, seq)| (path.to_owned(), seq))
            .collect();
        if paths.is_empty() {
            return None;
        }
        let mut claims = vec![(seq, name.to_owned())];
        for (path, seq) in &paths {
            claims.push((*seq, self.scope.approved(path).ok()?.to_str()?.to_owned()));
        }
        let attempts = self.store.claim_intents(self.epoch, &claims).ok()?;
        for ((path, _), retry) in paths.iter().zip(&attempts[1..]) {
            if let Some(job) = self.pending.jobs.get_mut(path) {
                job.claimed = true;
                job.claimed_ahead = true;
                job.retry = *retry;
            }
        }
        Some(attempts[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NAMES: [&str; 3] = ["a.tscn", "b.tscn", "c.tscn"];
    fn write(root: &Path, name: &str, text: &str) {
        fs::write(
            root.join(name),
            format!("[gd_scene format=3]\n[node name=\"{text}\" type=\"Node\"]\n"),
        )
        .unwrap();
    }
    /// A burst whose files are all verified and wait for their commit.
    fn held(tmp: &tempfile::TempDir) -> (Tracker, PathBuf) {
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir(&root).unwrap();
        let t = Tracker::with_key(&root, &base.join("db"), &[], [91; 32]).unwrap();
        (hold(t, &root), root)
    }
    /// The same burst in an observer the desktop can pause and resume.
    fn held_by_desktop(tmp: &tempfile::TempDir) -> Tracker {
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir(&root).unwrap();
        let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
        let mut t =
            Tracker::start_selected_using(&root, &base.join("db"), &[], &id, |_| Ok([91; 32]))
                .unwrap();
        t.prepare_recording().unwrap();
        resume(&mut t);
        hold(t, &root)
    }
    /// Nothing may reach the history before recording is active again.
    fn resume(t: &mut Tracker) {
        let before = t.rows().unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while !t.prepared() {
            assert!(Instant::now() < end, "issues={:?}", t.issues());
            t.tick(Duration::from_millis(5)).unwrap();
            assert_eq!(t.rows().unwrap(), before, "written while paused");
        }
        t.activate_recording().unwrap();
    }
    fn hold(mut t: Tracker, root: &Path) -> Tracker {
        for name in NAMES {
            write(root, name, "first");
        }
        let end = Instant::now() + Duration::from_secs(20);
        t.grouping = true;
        while t
            .pending
            .jobs
            .values()
            .filter(|j| j.ready.is_some())
            .count()
            < NAMES.len()
        {
            assert!(Instant::now() < end);
            // Another test can hold the reader slots for longer than a burst
            // waits. This one needs the whole burst in hand.
            let far = Instant::now() + Duration::from_secs(60);
            for path in NAMES.map(|name| root.join(name)) {
                if t.pending.jobs.get(&path).is_some_and(|j| j.ready.is_some()) {
                    let mut job = t.pending.remove(&path).unwrap();
                    job.due = far;
                    t.pending.insert_if_absent(path, job);
                }
            }
            if !t.pending.commit_due(Instant::now(), true) {
                t.step(Duration::from_millis(2)).unwrap();
            }
        }
        t.grouping = false;
        assert!(t.rows().unwrap().is_empty());
        t
    }
    /// The next shared commit. A call that spent its time on notices commits
    /// nothing yet, and says so with `backlog`.
    fn commit(t: &mut Tracker) -> Vec<Saved> {
        loop {
            let saves = t.tick_batch(Duration::ZERO).unwrap();
            if !saves.is_empty() || !t.backlog {
                return saves;
            }
        }
    }
    fn finish(t: &mut Tracker) -> Vec<Saved> {
        let end = Instant::now() + Duration::from_secs(20);
        let mut saves = Vec::new();
        while t.pending() > 0 {
            assert!(Instant::now() < end, "issues={:?}", t.issues());
            saves.extend(t.tick_batch(Duration::from_millis(10)).unwrap());
        }
        saves
    }
    /// One more live file after its first look, to be verified at `due`.
    fn sampled(t: &mut Tracker, root: &Path, due: Instant) -> PathBuf {
        write(root, "late.tscn", "late");
        let late = root.join("late.tscn");
        let event = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(late.clone());
        t.event((Instant::now(), event)).unwrap();
        let mut job = t.pending.remove(&late).unwrap();
        job.first = Some((t.scope.open(&late).unwrap().stamp(), false));
        job.due = due;
        t.pending.insert_if_absent(late.clone(), job);
        late
    }
    fn count(t: &Tracker, name: &str) -> usize {
        let rows = t.rows().unwrap();
        rows.iter().filter(|r| r["relative"] == name).count()
    }

    #[test]
    fn held_results_release_their_readers_and_commit_in_one_call() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, _) = held(&tmp);
        assert!(t.pending.jobs.values().all(|j| j.worker.is_none()));
        assert_eq!(t.next_wake(), Duration::ZERO);
        let saves = commit(&mut t);
        assert_eq!(saves.len(), NAMES.len());
        assert!(saves.is_sorted_by(|a, b| a.row < b.row));
        assert!(saves.iter().all(|s| s.received.is_some()));
        assert!(t.tick_batch(Duration::ZERO).unwrap().is_empty());
        assert_eq!(t.store.queue_status().unwrap().pending, 0);
    }

    /// A large file commits on its own, so small files that are verified do
    /// not wait for its reader.
    #[cfg(windows)]
    #[test]
    fn a_large_reader_does_not_hold_back_a_shared_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        let far = Instant::now() + Duration::from_secs(60);
        t.ignore_before = Some(far);
        // Preparing the files below can take longer than a burst waits. Only
        // the readers may decide here, not that deadline.
        for path in NAMES.map(|name| root.join(name)) {
            let mut job = t.pending.remove(&path).unwrap();
            job.due = far;
            t.pending.insert_if_absent(path, job);
        }
        for (name, size, waits) in [("big.blend", BYTES, false), ("small.blend", 4096, true)] {
            let path = root.join(name);
            let file = fs::File::create(&path).unwrap();
            std::io::Write::write_all(&mut &file, b"BLENDER-v300 synthetic").unwrap();
            file.set_len(size).unwrap();
            drop(file);
            let kind = EventKind::Modify(ModifyKind::Any);
            t.schedule(
                path.clone(),
                Source::Live,
                None,
                Some((Instant::now(), kind)),
            );
            let mut job = t.pending.remove(&path).unwrap();
            assert_eq!(t.prepare(&path, &mut job), Err("checking"));
            let end = Instant::now() + Duration::from_secs(20);
            while job.worker.is_none() {
                assert!(Instant::now() < end);
                assert_eq!(t.prepare(&path, &mut job), Err("reader_busy"));
            }
            t.pending.insert_if_absent(path.clone(), job);
            assert_eq!(t.pending.commit_due(Instant::now(), true), !waits, "{name}");
            t.pending.remove(&path).unwrap();
        }
    }

    #[test]
    fn a_newer_save_replaces_only_its_own_held_result() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        write(&root, NAMES[1], "second and longer");
        let event = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join(NAMES[1]));
        t.event((Instant::now(), event)).unwrap();
        assert!(t.pending.jobs[&root.join(NAMES[1])].ready.is_none());
        let first = commit(&mut t);
        assert_eq!(first.len(), 2, "the untouched files are not held back");
        assert_eq!(count(&t, NAMES[1]), 0, "stale bytes are never committed");
        let later = finish(&mut t);
        assert_eq!(later.len(), 1);
        let file = fs::File::open(root.join(NAMES[1])).unwrap();
        let head = t.store.head(NAMES[1]).unwrap().unwrap();
        assert_eq!(head.id, later[0].row);
        assert_eq!(head.hash, crate::export::digest(&file).unwrap());
    }

    /// Elsewhere the version is sealed and kept, see `watch_seal`.
    #[cfg(not(windows))]
    #[test]
    fn a_change_without_a_notice_is_caught_right_before_the_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        // Hide every notice of this write from the watcher.
        t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
        write(&root, NAMES[2], "changed behind the watcher");
        assert_eq!(commit(&mut t).len(), 2);
        assert_eq!(count(&t, NAMES[2]), 0);
        finish(&mut t);
        let file = fs::File::open(root.join(NAMES[2])).unwrap();
        assert_eq!(count(&t, NAMES[2]), 1);
        assert_eq!(
            t.store.head(NAMES[2]).unwrap().unwrap().hash,
            crate::export::digest(&file).unwrap()
        );
    }

    /// Another save can use the same temporary name again before the commit,
    /// which says nothing about this one. A proof that is withdrawn costs the
    /// link, but the document did not change, so its version keeps its time.
    #[cfg(windows)]
    #[test]
    fn a_withdrawn_replacement_proof_costs_the_link_but_not_the_time() {
        replaced_then(true);
    }

    #[cfg(windows)]
    #[test]
    fn the_next_use_of_a_temporary_name_costs_nothing() {
        replaced_then(false);
    }

    #[cfg(windows)]
    fn replaced_then(withdrawn: bool) {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        commit(&mut t);
        let first = t.store.head(NAMES[0]).unwrap().unwrap().id;
        let (temp, doc) = (root.join("save.tmp"), root.join(NAMES[0]));
        write(&root, "save.tmp", "replaced");
        fs::rename(&temp, &doc).unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        t.grouping = true;
        while !t.pending.jobs.get(&doc).is_some_and(|j| j.ready.is_some()) {
            assert!(Instant::now() < end, "issues={:?}", t.issues());
            t.step(Duration::from_millis(2)).unwrap();
        }
        t.grouping = false;
        let job = &t.pending.jobs[&doc];
        assert!(job.replace.is_some() && job.ready.as_ref().unwrap().write.previous.is_some());
        write(&root, "save.tmp", "the next save of another file");
        if withdrawn {
            t.disable_replacement_links();
        }
        let saves = finish(&mut t);
        assert_eq!(saves.len(), 1);
        assert!(saves[0].received.is_some());
        let rows = t.rows().unwrap();
        let row = rows.iter().find(|r| r["id"] == saves[0].row).unwrap();
        let expected = (!withdrawn).then_some(first);
        assert_eq!(row["previous"].as_i64(), expected);
    }

    #[test]
    fn a_gap_discards_every_held_result_and_recovery_finds_each_file_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, _) = held(&tmp);
        t.lost.store(true, Ordering::Release);
        assert!(t.tick_batch(Duration::ZERO).unwrap().is_empty());
        assert!(t.pending.jobs.values().all(|j| j.ready.is_none()));
        assert!(finish(&mut t).iter().all(|s| s.source == "rescan"));
        for name in NAMES {
            assert_eq!(count(&t, name), 1);
        }
    }

    #[test]
    fn one_refused_ticket_costs_no_other_file_its_save() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        let seq = t.pending.jobs[&root.join(NAMES[0])].intent.unwrap();
        t.store.abandon_intent(t.epoch, seq).unwrap();
        let saves = commit(&mut t);
        assert_eq!(saves.len(), 2);
        assert_eq!(count(&t, NAMES[0]), 0);
        finish(&mut t);
        for name in NAMES {
            assert_eq!(count(&t, name), 1);
        }
    }

    #[test]
    fn a_plain_tick_still_reports_one_version_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, _) = held(&tmp);
        for n in 1..=NAMES.len() {
            t.tick(Duration::ZERO).unwrap();
            while t.backlog {
                t.tick(Duration::ZERO).unwrap();
            }
            let saved = t.take_saved().unwrap();
            assert_eq!(Some(saved.row), t.last_insert);
            assert!(t.take_saved().is_none());
            assert_eq!(t.rows().unwrap().len(), n);
        }
    }

    /// The rows are durable and belong to the host even when something later
    /// in the same call fails.
    #[test]
    fn an_error_after_a_commit_waits_for_the_next_call() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, _) = held(&tmp);
        // Only the last of the individual commits is refused, for good.
        let db = rusqlite::Connection::open(tmp.path().join("db")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON versions
             WHEN (SELECT count(*) FROM versions)>=2
             BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
        )
        .unwrap();
        let saves = commit(&mut t);
        assert_eq!(saves.len(), 2);
        assert_eq!(t.rows().unwrap().len(), 2);
        assert_eq!(t.next_wake(), Duration::ZERO);
        assert_eq!(t.tick_batch(Duration::ZERO), Err("storage"));
    }

    /// Pausing keeps the observer. What it still holds becomes part of the
    /// next baseline, like any other result verified while paused.
    #[test]
    fn a_result_held_at_a_pause_is_not_history_until_recording_resumes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = held_by_desktop(&tmp);
        t.park_recording().unwrap();
        resume(&mut t);
        for name in NAMES {
            assert_eq!(count(&t, name), 1);
        }
    }

    #[test]
    fn an_error_kept_for_the_next_call_ends_a_parked_observer() {
        let tmp = tempfile::tempdir().unwrap();
        let mut t = held_by_desktop(&tmp);
        t.failure = Some("storage");
        assert_eq!(t.park_recording(), Err("storage"));
    }

    /// Permission can be withdrawn after the last look of the observer.
    /// Checked in the raw table: the history view hides excluded files.
    #[test]
    fn a_file_withdrawn_while_held_is_refused_without_its_neighbours() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        let db = tmp.path().canonicalize().unwrap().join("db");
        let mut other = Store::open(&db, &root, [91; 32]).unwrap();
        let identity = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
        other.bind_scope(identity, &[NAMES[1].into()]).unwrap();
        let saves = commit(&mut t);
        assert_eq!(saves.len(), 2);
        assert!(other.head(NAMES[1]).unwrap().is_none());
        for name in [NAMES[0], NAMES[2]] {
            let head = other.head(name).unwrap().unwrap();
            assert!(saves.iter().any(|s| s.row == head.id));
        }
        let rows = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT count(*) FROM versions", [], |r| r.get::<_, i64>(0))
            .unwrap();
        assert_eq!(rows, 2);
    }

    /// The fallback would hide a shared transaction that never succeeds.
    #[test]
    fn a_shared_transaction_writes_every_entry_or_none() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, _) = held(&tmp);
        let jobs: Vec<_> = t
            .pending
            .take_ready(true)
            .into_iter()
            .map(|x| x.1)
            .collect();
        for wrong in [Some(2), None] {
            let group: Vec<_> = jobs
                .iter()
                .enumerate()
                .map(|(n, job)| {
                    let ready = job.ready.as_ref().unwrap();
                    let intent = job
                        .intent
                        .map(|seq| if wrong == Some(n) { -1 } else { seq });
                    ready.write.entry(&ready.opened, intent, None)
                })
                .collect();
            let result = t.store.commit_group(&group);
            if wrong.is_some() {
                assert!(result.is_err());
                assert!(t.rows().unwrap().is_empty());
            } else {
                let ids: Vec<_> = result.unwrap().into_iter().map(Option::unwrap).collect();
                assert_eq!(ids.len(), NAMES.len());
                assert!(ids.is_sorted_by(|a, b| a < b));
            }
        }
    }

    #[test]
    fn a_late_member_of_the_burst_cannot_hold_the_others_past_their_deadline() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        let now = Instant::now();
        let deadline = now + HOLD;
        hold_until(&mut t, &root, deadline);
        // A sampled live file waits for a free reader and stays due.
        sampled(&mut t, &root, now);
        assert!(!t.pending.commit_due(now, true), "worth waiting for");
        assert!(t.pending.commit_due(deadline, true));
        assert!(
            t.pending.commit_due(now, false),
            "a single tick never waits"
        );

        let (_, mut job) = t.pending.take_ready(true).pop().unwrap();
        let mut one = job.ready.take().unwrap();
        assert!(!full(&[&*one; FILES - 1]));
        assert!(full(&[&*one; FILES]));
        one.opened.size = HELD_BYTES;
        assert!(full(&[&one]));
    }

    fn hold_until(t: &mut Tracker, root: &Path, end: Instant) {
        for path in NAMES.map(|name| root.join(name)) {
            let mut job = t.pending.remove(&path).unwrap();
            job.due = end;
            t.pending.insert_if_absent(path, job);
        }
    }

    /// One slow call of the system stopped this thread well past the deadline.
    /// A file whose turn came before it, or whose reader finished meanwhile,
    /// is in the same commit as the others.
    #[test]
    fn a_file_kept_from_its_turn_joins_the_shared_commit() {
        for started in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (mut t, root) = held(&tmp);
            let far = Instant::now() + Duration::from_secs(60);
            hold_until(&mut t, &root, far);
            let late = sampled(&mut t, &root, Instant::now());
            // The system's own notice of that write must not start it over.
            t.ignore_before = Some(far);
            t.grouping = true;
            if started {
                while t.pending.jobs[&late].worker.is_none() {
                    t.step(Duration::ZERO).unwrap();
                }
                while !t.pending.jobs[&late].worker.as_ref().unwrap().ready() {
                    std::thread::yield_now();
                }
            }
            let end = Instant::now() - STALL;
            hold_until(&mut t, &root, end);
            if !started {
                let mut job = t.pending.remove(&late).unwrap();
                job.due = end - JOIN;
                t.pending.insert_if_absent(late.clone(), job);
            }
            t.step(Duration::ZERO).unwrap();
            while t.backlog {
                t.step(Duration::ZERO).unwrap();
            }
            t.grouping = false;
            assert!(t.rows().unwrap().is_empty(), "started={started}");
            // The others wait once more, and only briefly.
            let later = Instant::now() + STALL / 2;
            assert!(t.pending.commit_due(later, true));
            assert!(!t.pending.let_late_files_join(later + STALL));
            // Not a test of how fast this computer reads the file.
            t.pending.extended = Some(far);
            let saves = loop {
                let saves = t.tick_batch(Duration::ZERO).unwrap();
                if !saves.is_empty() {
                    break saves;
                }
                assert!(Instant::now() < far);
            };
            assert_eq!(saves.len(), NAMES.len() + 1, "started={started}");
            assert_eq!(count(&t, "late.tscn"), 1);
        }
    }

    /// Waiting for a reader is ordinary. It must not cost the files that are
    /// already verified any more time.
    #[test]
    fn an_ordinary_burst_is_never_held_past_its_deadline() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        let end = Instant::now() + HOLD;
        hold_until(&mut t, &root, end);
        let late = sampled(&mut t, &root, end - JOIN);
        for over in [0, 10, STALL.as_millis() as u64 - 1].map(Duration::from_millis) {
            assert!(!t.pending.let_late_files_join(end + over), "{over:?}");
            assert!(t.pending.commit_due(end + over, true));
        }
        // Its turn came only after the deadline.
        let mut job = t.pending.remove(&late).unwrap();
        job.due = end + JOIN;
        t.pending.insert_if_absent(late, job);
        assert!(!t.pending.let_late_files_join(end + STALL * 2));
        assert_eq!(finish(&mut t).len(), NAMES.len() + 1);
    }

    #[test]
    fn first_looks_are_claimed_together_and_keep_their_own_notice() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [92; 32]).unwrap();
        let notice = |t: &mut Tracker, name: &str, at: Instant| {
            let event = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join(name));
            t.event((at, event)).unwrap();
        };
        for name in NAMES {
            write(&root, name, "text");
        }
        let at = Instant::now();
        for name in NAMES {
            notice(&mut t, name, at);
        }
        let paths = NAMES.map(|name| root.join(name));
        for path in &paths {
            let mut job = t.pending.remove(path).unwrap();
            job.due = at;
            t.pending.insert_if_absent(path.clone(), job);
        }
        // One stale ticket: nobody is claimed ahead, the owner still is.
        let stale = t.pending.jobs[&paths[2]].intent.unwrap();
        t.store.abandon_intent(t.epoch, stale).unwrap();
        let mut owner = t.pending.remove(&paths[0]).unwrap();
        t.claim(&paths[0], &mut owner).unwrap();
        assert!(owner.claimed && !owner.claimed_ahead);
        assert!(!t.pending.jobs[&paths[1]].claimed);
        // Without it the neighbour is claimed in the same transaction.
        t.pending.remove(&paths[2]).unwrap();
        notice(&mut t, NAMES[0], at);
        let mut owner = t.pending.remove(&paths[0]).unwrap();
        owner.due = at;
        t.claim(&paths[0], &mut owner).unwrap();
        let neighbour = &t.pending.jobs[&paths[1]];
        assert!(neighbour.claimed && neighbour.claimed_ahead);
        assert_eq!(neighbour.received, Some(at));
        // A second notice of the same save does not move its first one.
        notice(&mut t, NAMES[1], Instant::now());
        let again = &t.pending.jobs[&paths[1]];
        assert!(!again.claimed);
        assert_eq!(again.received, Some(at));
    }

    #[test]
    fn a_host_about_to_stop_gets_the_held_results_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        // More notices than one look at the inbox takes. The host asks once.
        for n in 0..20 {
            write(&root, &format!("other{n}.tscn"), "unrelated");
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(t.commit_held().unwrap().len(), NAMES.len());
        assert!(t.commit_held().unwrap().is_empty());
    }

    /// Every file changed after its last look, so each needs its ticket put
    /// back. A database locked by another program is waited for only once.
    #[test]
    fn a_locked_database_is_not_waited_for_once_per_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, root) = held(&tmp);
        t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
        for name in NAMES {
            write(&root, name, "changed behind the watcher");
            t.pending.jobs.get_mut(&root.join(name)).unwrap().early = None;
        }
        t.store.wait_for_locks(Duration::from_millis(400));
        let other = rusqlite::Connection::open(tmp.path().join("db")).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let started = Instant::now();
        assert_eq!(t.commit_held(), Err("storage"));
        assert!(started.elapsed() < Duration::from_millis(800));
        other.execute_batch("ROLLBACK").unwrap();
        assert!(t.rows().unwrap().is_empty());
    }
}
