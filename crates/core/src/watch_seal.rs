//! A verified result is a version that really was in the folder. It used to be
//! dropped when the next save of the same file arrived before the shared
//! commit, which could be held up by one slow disk sync of another file.
//!
//! The reader now confirms the file once more right after the second digest and
//! notes the instant. A notice received later cannot be about that version, so
//! the version is committed first and the notice is handled right after it, in
//! the same call and in the order Windows sent them. This gives the history of
//! an observer that was a little faster. A notice received before that instant
//! still replaces the result, as always.
use super::*;
use std::collections::{HashSet, VecDeque};

pub(super) struct Seal {
    path: PathBuf,
    // The folder of the file and every folder above it, as they were when the
    // file was read. Later the same names can belong to other folders.
    folders: BTreeMap<PathBuf, String>,
    pub(super) at: Instant,
    // Taking another name later also counts as a change of the file.
    pub(super) changed: Option<std::time::SystemTime>,
}
impl Seal {
    /// Only for a file that was just opened under this path and approved.
    pub(super) fn prepare(scope: &Scope, path: &Path) -> Option<Self> {
        let mut folders = BTreeMap::new();
        scope.remember_parents(path, &mut folders).ok()?;
        folders.contains_key(path.parent()?).then(|| Self {
            path: path.to_owned(),
            folders,
            at: Instant::now(),
            changed: None,
        })
    }
    /// The last step of the reader: still the same file under the same name.
    pub(super) fn confirm(&mut self, opened: &crate::scope::Opened) -> Result<()> {
        self.at = Instant::now();
        self.changed = opened.changed().ok();
        opened.confirm_sample(&self.path).map_err(|_| "unstable")
    }
    fn parent(&self) -> Option<&String> {
        self.folders.get(self.path.parent()?)
    }
}

impl Tracker {
    /// Large files, scans and paused recording never share a commit, so their
    /// results are not kept past a newer notice either.
    pub(super) fn prepare_seal(
        &self,
        path: &Path,
        source: Source,
        opened: &crate::scope::Opened,
    ) -> Option<Seal> {
        (self.staged.is_none() && source == Source::Live && opened.size < hashing::THRESHOLD)
            .then(|| Seal::prepare(&self.scope, path))
            .flatten()
    }
    /// Whether the name now holds something else than the sealed version.
    pub(super) fn moved_on(
        &self,
        path: &Path,
        opened: &crate::scope::Kept,
        seal: &Seal,
    ) -> Result<bool> {
        match self.scope.open(path) {
            Ok(now) => Ok(!opened.unchanged(&now)),
            Err("locked" | "unavailable") => Ok(true),
            // A missing name is refused like one outside the folder.
            Err(_)
                if seal.parent().is_some_and(|parent| {
                    self.scope.confirmed_absent(path, parent) == Ok(true)
                }) =>
            {
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }
    /// Like `recheck`, but the version stays valid when the file has changed.
    /// Returns whether it has.
    pub(super) fn recheck_sealed(
        &self,
        path: &Path,
        job: &mut Job,
        opened: &crate::scope::Kept,
        write: &Write,
        seal: &Seal,
    ) -> Result<bool> {
        let moved = self.moved_on(path, opened, seal)?;
        if !self.link_holds(path, job, opened, write, seal) {
            job.replace = None;
            return Err(if job.replaced() { "defer" } else { "unstable" });
        }
        Ok(moved)
    }
    fn link_holds(
        &self,
        path: &Path,
        job: &Job,
        opened: &crate::scope::Kept,
        write: &Write,
        seal: &Seal,
    ) -> bool {
        write.previous.is_none()
            || job
                .replace
                .as_ref()
                .is_none_or(|proof| proof.valid_since(self, path, &opened.stamp(), seal.changed))
    }
    /// As `remember`, with the folders the version was read in. The disk is
    /// not asked: by now the name can belong to a rebuilt folder.
    pub(super) fn remember_sealed(&mut self, path: &Path, opened: crate::scope::Kept, seal: Seal) {
        self.foreign.remove(path);
        if let Some(id) = seal.parent().cloned() {
            if path.parent().and_then(|p| self.folders.get(p)) != Some(&id) {
                self.folders.extend(seal.folders);
            }
            self.parents.insert(path.to_owned(), id);
        }
        self.present.insert(path.to_owned(), Some(opened.stamp()));
    }

    /// Whether this notice would take the place of a version that was sealed
    /// before it. Only the first waiting notice of a file can, or one about a
    /// folder above it.
    fn overtakes(
        &self,
        (received, event): &(Instant, Event),
        named: &mut HashSet<PathBuf>,
    ) -> bool {
        if event.kind.is_access() || self.ignore_before.is_some_and(|cut| *received < cut) {
            return false;
        }
        // Windows names only the folder when one is moved, and what is below
        // it may be out of reach already.
        let leaves = matches!(
            event.kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From))
        );
        let mut found = leaves
            && self.pending.held().iter().any(|held| {
                event.paths.iter().any(|p| held != p && held.starts_with(p))
                    && self
                        .pending
                        .sealed(held)
                        .is_some_and(|seal| seal.at < *received)
            });
        for path in &event.paths {
            found |= named.insert(path.clone())
                && self
                    .pending
                    .sealed(path)
                    .is_some_and(|seal| seal.at < *received);
        }
        found
    }

    /// Admit waiting notices in order. `separate` marks the last one as
    /// unable to share a transaction.
    pub(super) fn admit_in_order(
        &mut self,
        mut events: VecDeque<(Instant, Event)>,
        separate: bool,
    ) -> Result<()> {
        self.collect_finished();
        // Consecutive groups can consume the rest of a file's lifetime
        // even if every BEGIN succeeds immediately. Give a due, claimed
        // replacement a reader before admitting unrelated notices. Check
        // the whole group, including any notice that would supersede it.
        if !separate
            && self
                .writer_deadline()
                .is_some_and(|due| due <= Instant::now())
            && self.pending.another_replacement(Instant::now(), &[])
        {
            self.start_due_replacements(events.make_contiguous(), &[]);
        }
        let mut named = HashSet::new();
        let mut ready = Vec::new();
        while let Some(next) = events.front() {
            if self.pending.holds_any() && self.overtakes(next, &mut named) {
                // Whatever was reported earlier is still handled earlier.
                self.admit_group(std::mem::take(&mut ready))?;
                self.commit_before(events.make_contiguous())?;
            }
            let Some(event) = events.pop_front() else {
                break;
            };
            if separate && events.is_empty() {
                self.admit_group(std::mem::take(&mut ready))?;
                return self.event(event);
            }
            ready.push(event);
        }
        self.admit_group(ready)
    }

    /// A reader can have finished while this thread was stopped.
    fn collect_finished(&mut self) {
        if !self.grouping
            || self.staged.is_some()
            || self.lost.load(Ordering::Acquire)
            || !self.folder_moves.is_empty()
        {
            return;
        }
        for path in self.pending.being_read() {
            let Some(mut job) = self.pending.remove(&path) else {
                continue;
            };
            let done = job.worker.as_ref().and_then(|worker| {
                worker.take_if(|opened, write| {
                    write.seal.is_some() && self.shares_commit(&job, opened, write)
                })
            });
            if let Some((opened, write)) = done {
                job.worker = None;
                job.ready = Some(Box::new(batch::Ready { opened, write }));
                job.due = Instant::now() + batch::HOLD;
            }
            self.pending.insert_if_absent(path, job);
        }
    }

    /// These are the only non-package formats admitted as Early::Version.
    /// In particular, a direct package still needs the ordinary incomplete
    /// body checks before a notification can seal it.
    pub(super) fn direct_reader(job: &Job, path: &Path) -> bool {
        Self::small_document(job)
            && crate::registry::format(path).is_some_and(|ext| {
                crate::registry::version_only(ext) || matches!(ext, "psd" | "tscn")
            })
    }

    fn small_document(job: &Job) -> bool {
        job.source == Source::Live
            && job.move_from.is_none()
            && job.interrupted.is_none()
            && job.retry == 0
            && job.intent.is_some()
            && job
                .admission
                .as_ref()
                .is_some_and(|stamp| (1..hashing::THRESHOLD).contains(&stamp.len()))
    }

    /// A writer can be taken just before the normal metadata look. For a
    /// proven small replacement, leave a full extra VERIFY for that look.
    /// Claim, admission stamp, both digest checks and the actual read
    /// deadline (latest callback + QUIET or later) remain mandatory.
    pub(super) fn advance_replacement_metadata(&mut self, path: &Path) {
        if self.grouping
            && self.staged.is_none()
            && self.pending.jobs.get(path).is_some_and(|job| {
                job.early == Some(Early::Replaced)
                    && job.replace.is_some()
                    && Self::small_document(job)
            })
            && let Some(mut job) = self.pending.remove(path)
        {
            job.due = job.latest_notice + (QUIET - VERIFY - VERIFY);
            self.pending.insert_if_absent(path.to_owned(), job);
        }
    }

    /// Checking a group can itself take the last few milliseconds before a
    /// sibling is due. Its next save may arrive during the disk sync. Give
    /// one already claimed, stable replacement the ordinary reader now. The
    /// result still goes through the inbox and the usual seal/epoch checks.
    fn start_due_replacement(&mut self, notices: &[(Instant, Event)]) -> Option<()> {
        if !self.folder_moves.is_empty() || self.lost.load(Ordering::Acquire) {
            return None;
        }
        let (_, next) = self.pending.next(Instant::now(), false, self.next_check());
        let path = next?.to_owned();
        if notices
            .iter()
            .any(|(_, e)| e.need_rescan() || e.paths.iter().any(|p| path.starts_with(p)))
        {
            return None;
        }
        let mut job = self.pending.remove(&path)?;
        // This path is reserved for proven replacements. Direct writes
        // are checked separately, after replacement priority is settled.
        let started = if job.replace.is_some() {
            self.read_claimed_version(&path, &mut job)
                .and_then(Result::ok)
        } else {
            None
        };
        self.pending.insert_if_absent(path, job);
        started
    }

    /// A notice burst can occupy the observer between the two digest passes.
    /// A proven replacement or another save of the very same file has a
    /// known predecessor. Everything else still goes through observe().
    /// No candidate means the ordinary path is needed. Once a linked
    /// candidate is selected, a permit race must retry this same path,
    /// never start a split reader in the just-released slot.
    pub(super) fn read_claimed_version(&self, path: &Path, job: &mut Job) -> Option<Result<()>> {
        let (stamp, false) = job.first.as_ref()? else {
            return None;
        };
        let direct = match (job.early, &job.replace) {
            (Some(Early::Replaced), Some(_)) => false,
            (Some(Early::Version), None) => true,
            _ => return None,
        };
        let ext = crate::registry::format(path)?;
        // A bounded reader can be first in line during a writer wait. Run
        // both passes for a proven replacement or a direct write of the
        // same file, including bounded PSD and scene readers. The same
        // policy, capture token, permit, two hashes and seal still apply.
        let version_only = crate::registry::version_only(ext);
        if !self.grouping
            || self.staged.is_some()
            || self.lost.load(Ordering::Acquire)
            || !self.folder_moves.is_empty()
            || job.due > Instant::now()
            || !Self::small_document(job)
            || (direct && !Self::direct_reader(job, path))
            || !job.claimed
            || job.admission.as_ref() != Some(stamp)
        {
            return None;
        }
        if let Err(e) = self.guarded_read() {
            return Some(Err(e));
        }
        let opened = self.scope.open(path).ok()?;
        if !stamp.matches(&opened) {
            return None;
        }
        let identity = if let Some(proof) = &job.replace {
            if !proof.valid(self, path, &opened) {
                return None;
            }
            proof.old()
        } else {
            let prior = self.present.get(path)?.as_ref()?;
            if !prior.same_file(&opened) {
                return None;
            }
            prior.identity()
        };
        let mut previous = self.store.head(&opened.relative).ok()??;
        if previous.identity != identity {
            return None;
        }
        let seal = self.prepare_seal(path, Source::Live, &opened)?;
        let choices = version_only.then(|| self.ledger_path.clone());
        // Preserve the regular observation path's policy and capture token.
        let capture = match ext {
            "kra" | "psd" => self.store.capture().ok()?.map(|token| (ext, token)),
            _ => None,
        };
        let policy = self.store.detail_policy();
        let key = self.key;
        let epoch = self.epoch;
        #[cfg(debug_assertions)]
        let stable = Instant::now();
        if let Err(e) = self.guarded_read() {
            return Some(Err(e));
        }
        let worker = match Worker::linked(
            path.to_owned(),
            opened,
            direct.then(|| previous.hash.clone()),
            move |opened, mut version, hash, stop, slot| {
                let (record, tokens, local_changes, scene) = if hash == previous.hash {
                    // As in observe(), just rebind the identity on equal bytes.
                    (Value::Null, None, None, None)
                } else {
                    version.extra.policy = policy;
                    optional_analysis(&mut version, opened, choices, &key, Source::Live, stop);
                    version.read_reserved(&opened.file, stop, slot);
                    let (record, tokens) =
                        measure(opened, &mut version, Some(&previous), Source::Live, &key)?;
                    if version.extra.paragraphs.is_some() {
                        version.extra.prior_text = previous.tokens.take();
                    }
                    let scene = capture.map(|(ext, token)| {
                        (
                            token,
                            crate::store::scenes::extract(&opened.file, ext),
                            false,
                        )
                    });
                    (record, tokens, Some(version.extra), scene)
                };
                Ok(Write {
                    seal: Some(seal),
                    local_changes,
                    scene,
                    #[cfg(debug_assertions)]
                    analyzed: Instant::now(),
                    expected: previous.revision,
                    epoch,
                    previous: Some(previous.id),
                    moved: None,
                    hash,
                    record,
                    tokens,
                })
            },
        ) {
            Ok(worker) => worker,
            Err(error) => return Some(Err(error)),
        };
        #[cfg(debug_assertions)]
        {
            job.progress.stable = Some(stable);
        }
        job.sample = job.first.take().map(|(stamp, _)| stamp);
        job.worker = Some(worker);
        job.due = Instant::now();
        Some(Ok(()))
    }

    /// A busy observer may get no further turn before the next burst.
    /// Reuse the other slot only for direct writes already due this turn.
    /// A ready first pass, a different lane or a full batch ends the turn.
    pub(super) fn start_due_directs(&mut self) {
        self.read_due_directs(&[], &[]);
    }

    // Keep a forced transaction intact. Only a direct save that is already
    // due and has no superseding notice may use an existing reader slot.
    fn read_due_directs(&mut self, notices: &[(Instant, Event)], group: &[batch::Held]) {
        let now = Instant::now();
        let end = now + batch::STALL / 2;
        while self.pending.direct_due(now) && !self.backlog && Instant::now() < end {
            if !hashing::Permit::available(false) {
                self.pending
                    .wait_for_reader(end.saturating_duration_since(Instant::now()));
            }
            self.collect_finished();
            let check = Instant::now();
            if check >= end
                || self.pending.commit_due(check, true)
                || !group.is_empty() && !self.pending.room_with_group(group)
            {
                break;
            }
            let (_, Some(path)) = self
                .pending
                .next(now, self.live_turns >= 8, self.next_check())
            else {
                break;
            };
            if notices
                .iter()
                .any(|(_, e)| e.need_rescan() || e.paths.iter().any(|p| path.starts_with(p)))
            {
                break;
            }
            let path = path.to_owned();
            let Some(mut job) = self.pending.remove(&path) else {
                break;
            };
            let started = job.early == Some(Early::Version)
                && matches!(self.read_claimed_version(&path, &mut job), Some(Ok(())));
            self.pending.insert_if_absent(path, job);
            if !started {
                break;
            }
            self.live_turns = self.live_turns.saturating_add(1);
        }
    }

    // A forced commit can stall for longer than the remaining lifetime of
    // several siblings. Fill the existing reader slots and reuse the ones
    // that finish promptly. Only the current turn's due replacements may
    // join. Never wait for a future deadline or for another project's slot.
    fn start_due_replacements(&mut self, notices: &[(Instant, Event)], group: &[batch::Held]) {
        let now = Instant::now();
        let end = now + batch::STALL / 2;
        while self.start_due_replacement(notices).is_some() {
            if Instant::now() >= end || !self.pending.another_replacement(now, group) {
                break;
            }
            if !hashing::Permit::available(false) {
                self.pending
                    .wait_for_reader(end.saturating_duration_since(Instant::now()));
            }
            self.collect_finished();
        }
    }

    // Another file can have claimed this one in a group, then get stuck
    // starting its own write. Do not lose the first metadata check while
    // that lock is held. A changed file stays on the ordinary route.
    fn check_claimed_metadata(&mut self, notices: &[(Instant, Event)]) {
        let now = Instant::now();
        for _ in 0..16 {
            let Some((due, path)) = self.pending.claimed_metadata() else {
                break;
            };
            let job = &self.pending.jobs[path];
            if due > now
                || !Self::small_document(job)
                || notices
                    .iter()
                    .any(|(_, e)| e.need_rescan() || e.paths.iter().any(|p| path.starts_with(p)))
            {
                break;
            }
            let Ok(opened) = self.scope.open(path) else {
                break;
            };
            let stamp = opened.into_stamp();
            if job.admission.as_ref() != Some(&stamp) {
                break;
            }
            let path = path.to_owned();
            let Some(mut job) = self.pending.remove(&path) else {
                break;
            };
            job.first = Some((stamp, false));
            job.due = job.verification_due(Instant::now());
            self.pending.insert_if_absent(path, job);
        }
    }

    /// A writer can be busy when an unrelated notification needs a ticket
    /// or forces a group to commit. Keep the caller's notices and verified
    /// results in place. Only an already claimed, stable replacement or direct save may
    /// use a reader between attempts at BEGIN. No ticket, authorization or
    /// transaction is split, and the original lock budget is shared.
    pub(super) fn writer_deadline(&self) -> Option<Instant> {
        if !self.grouping
            || self.staged.is_some()
            || self.lost.load(Ordering::Acquire)
            || !self.folder_moves.is_empty()
        {
            return None;
        }
        self.pending
            .linked_deadline()
            // During the longer metadata-to-read interval a busy BEGIN
            // must still yield at the original read deadline.
            .filter(|due| *due <= Instant::now() + (QUIET - VERIFY))
    }

    pub(super) fn with_writer<T>(
        &mut self,
        mut due: Instant,
        notices: &[(Instant, Event)],
        group: &[batch::Held],
        write: impl FnOnce(crate::store::Writer<'_>) -> T,
    ) -> Result<T> {
        // A long SQLite busy handler can sleep for another 100 ms even
        // after the lock is gone. Keep a single deadline for the transaction
        // and retry BEGIN in short sleeps, also when the reader slots are
        // occupied. No wait takes place inside a successful transaction.
        const SLICE: Duration = Duration::from_millis(12);
        let limit = self.store.writer_timeout()?;
        let until = Instant::now() + limit;
        loop {
            let now = Instant::now();
            let remaining = until.saturating_duration_since(now);
            let wait = if due <= now {
                Duration::ZERO
            } else {
                (due.duration_since(now) + Duration::from_millis(1))
                    .min(remaining)
                    .min(SLICE)
            };
            if let Some(writer) = self.store.reserve_writer(wait, limit)? {
                return Ok(write(writer));
            }
            let now = Instant::now();
            if now >= until {
                return Err("storage");
            }
            if now < due {
                continue;
            }
            self.collect_finished();
            self.check_claimed_metadata(notices);
            if self.pending.direct_due(Instant::now()) {
                self.read_due_directs(notices, group);
            } else {
                self.start_due_replacements(notices, group);
            }
            // If the same job is still due, avoid a spin on the reader
            // permit or on a notice superseding that particular job.
            let now = Instant::now();
            if now >= until {
                return Err("storage");
            }
            due = match self.writer_deadline() {
                Some(next) if next > now => next,
                Some(_) => now + SLICE,
                None => until,
            };
        }
    }

    /// Commit every version sealed before the first of these notices was
    /// received. One that was sealed later stays: an unread notice might be
    /// about it. Never drains the inbox, and what is refused goes back to the
    /// queue for the notice or the next ordinary commit to decide.
    fn commit_before(&mut self, notices: &[(Instant, Event)]) -> Result<()> {
        if !self.grouping || self.staged.is_some() || self.lost.load(Ordering::Acquire) {
            return Ok(());
        }
        let cut = notices[0].0;
        let mut group = Vec::new();
        for path in self.pending.held() {
            let job = &self.pending.jobs[&path];
            let Some(ready) = &job.ready else { continue };
            let batch::Ready { opened, write } = &**ready;
            let Some(seal) = &write.seal else { continue };
            if seal.at >= cut || write.epoch != self.epoch {
                continue;
            }
            let Ok(moved) = self.moved_on(&path, opened, seal) else {
                continue;
            };
            // Windows can report the removal of the previous file late. The
            // file is still there, so its own notices are on their way.
            let leaves = notices
                .iter()
                .find(|(_, event)| event.paths.contains(&path))
                .is_some_and(|(_, event)| {
                    matches!(
                        event.kind,
                        EventKind::Remove(_)
                            | EventKind::Modify(ModifyKind::Name(RenameMode::From))
                    )
                });
            if leaves && !moved || !self.link_holds(&path, job, opened, write, seal) {
                continue;
            }
            // The noted time may belong to another write of the same burst.
            let dated = job.admission.as_ref().is_some_and(|s| *s == opened.stamp());
            let Some(mut job) = self.pending.remove(&path) else {
                continue;
            };
            let Some(ready) = job.ready.take() else {
                continue;
            };
            if !dated {
                job.received = None;
            }
            let batch::Ready { opened, write } = *ready;
            let repair = self.repair(&path, &job, (&opened.relative, opened.size));
            group.push(batch::Held {
                path,
                job,
                opened,
                write,
                repair,
                moved,
            });
        }
        if !group.is_empty() {
            // A worker that finished during the checks above takes priority
            // over every waiting file. Collect it before looking for a
            // reader, leaving its result for the ordinary notice checks.
            self.collect_finished();
            if self.pending.another_replacement(Instant::now(), &group) {
                self.start_due_replacements(notices, &group);
            } else if self.pending.direct_due(Instant::now()) {
                self.read_due_directs(notices, &group);
            }
        }
        let outcome = self.store_group(group, notices);
        let mut result = outcome.fatal;
        for (held, error) in outcome.refused {
            let batch::Held {
                path,
                mut job,
                opened,
                write,
                ..
            } = held;
            job.ready = Some(Box::new(batch::Ready { opened, write }));
            self.pending.insert_if_absent(path, job);
            if let Some(error @ ("storage" | "full")) = error {
                result = result.and(Err(error));
            }
        }
        // These versions are durable. Only the follow-up failed.
        for (_, _, error) in outcome.broken {
            if matches!(
                error,
                "storage" | "full" | "decrypt" | "key_unavailable" | "integrity"
            ) {
                result = result.and(Err(error));
            }
        }
        result
    }

    /// The file had changed when its sealed version was committed. A notice
    /// says so almost always. If none comes, look again.
    pub(super) fn look_again(&mut self, path: PathBuf) {
        self.looks.insert(path, Instant::now() + QUIET);
    }
    pub(super) fn follow_looks(&mut self) {
        let now = Instant::now();
        let due: Vec<_> = self
            .looks
            .iter()
            .filter(|(_, due)| **due <= now)
            .map(|(path, _)| path.clone())
            .collect();
        for path in due {
            self.looks.remove(&path);
            let Some(Some(known)) = self.present.get(&path) else {
                continue;
            };
            let changed = match self.scope.stamp(&path) {
                Ok(stamp) => stamp != *known,
                Err(e) => e == "locked",
            };
            if changed && !self.pending.jobs.contains_key(&path) {
                self.queue(path, Source::Live, None);
            }
        }
    }
}

#[cfg(test)]
#[path = "watch_seal_tests.rs"]
mod tests;
