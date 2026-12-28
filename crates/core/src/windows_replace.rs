//! Adjacent Windows notifications for a same-directory temp-file save. The
//! temporary file either overwrites the document (`Temp`, `Removed`, `From`)
//! or takes the name right after the document was moved aside (`Leaving`,
//! `Aside`, `Taking`), as with ReplaceFile and editors that keep a backup.
//! The second kind needs a file that was just created and written under the
//! name it leaves: any older file could be a template, a backup or another work.
//! Removal by itself, reuse of a name and elapsed time cannot prove ancestry.
use super::*;
use crate::scope::{Opened, Stamp};

/// How long to look at a temporary name that is neither free nor readable.
const LOOKS: Duration = Duration::from_millis(5);

pub(super) enum Chain {
    Temp(Instant, PathBuf, bool),
    Removed(Instant, PathBuf, Proof),
    From(Instant, PathBuf, Proof),
    Reserved(Instant, Reservation),
    Leaving(Instant, PathBuf, Replaced, Option<Backup>),
    Aside(Instant, PathBuf, Replaced, PathBuf, Option<Box<Swap>>),
    Finishing(Instant, PathBuf, Replaced, Box<Swap>),
    Taking(Option<Instant>, PathBuf, Replaced, Fresh),
}

// A slow placeholder can corroborate a witnessed first write, but cannot
// establish a later swap on its own.
pub(super) struct Reservation {
    backup: PathBuf,
    brief: bool,
}

pub(super) enum Backup {
    Reserved(Reservation),
    Editor(Instant, PathBuf),
}

/// Both files were identified while the original was in its backup slot.
pub(super) struct Swap {
    written: Option<Instant>,
    temp: PathBuf,
    new: Stamp,
}
/// What the document's name held before a save.
pub(super) struct Replaced {
    parent: String,
    // The recorded file.
    old: String,
    // Files of later saves that were replaced before they were read.
    unread: Vec<String>,
    // The document's own rename already marked its name as empty.
    aside: bool,
    // The old name was transferred to the application's reserved slot.
    reserved: bool,
}

pub(super) struct Proof {
    temp: PathBuf,
    new: Stamp,
    was: Replaced,
    // Since then a file was renamed to the temporary name. The next save
    // creates its own file there, so this one came from somewhere else.
    refilled: bool,
}

// A directory listing can observe a sibling when an earlier open did not.
// Retry only inconclusive observations. A real conflicting identity is final.
fn probe_name(mut inspect: impl FnMut() -> Result<Option<bool>>) -> bool {
    // These are two different observations. A pending delete can be
    // followed by a name racing the directory listing, or vice versa.
    // A slow lookup in one state must not consume the only follow-up
    // in the other. Each state gets one finite budget, never reset by
    // alternating between them. Only a definite observation can succeed.
    let mut deleting = (None, 0u8);
    let mut listing = (None, 0u8);
    let retry = |state: &mut (Option<Instant>, u8), limit| {
        let start = state.0.get_or_insert_with(Instant::now);
        state.1 = state.1.saturating_add(1);
        state.1 < 4 || start.elapsed() < limit
    };
    loop {
        match inspect() {
            Ok(Some(answer)) => return answer,
            Err("delete_pending") if retry(&mut deleting, Duration::from_millis(40)) => {
                // Let the last open handle close before rechecking.
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(None) if retry(&mut listing, LOOKS) => std::thread::yield_now(),
            _ => return false,
        }
    }
}

#[test]
fn deletion_and_an_inconclusive_listing_need_independent_probes() {
    // Either direction is possible: a raced name may be undergoing a
    // delete on the next open, or be listed again after a pending delete.
    for first in [Err("delete_pending"), Ok(None)] {
        let second = if first.is_err() {
            Ok(None)
        } else {
            Err("delete_pending")
        };
        for answer in [true, false] {
            let mut calls = 0;
            let observed = probe_name(|| {
                calls += 1;
                if calls == 1 {
                    std::thread::sleep(Duration::from_millis(45));
                }
                match calls {
                    1..=3 => first,
                    4 => second,
                    _ => Ok(Some(answer)),
                }
            });
            assert_eq!(observed, answer, "{first:?}");
            assert_eq!(calls, 5);
        }
    }
}
#[test]
fn ready_replacement_rechecks_a_name_refilled_during_enumeration() {
    let mut attempts = 0;
    assert!(probe_name(|| {
        attempts += 1;
        std::thread::sleep(LOOKS);
        Ok((attempts == 4).then_some(true))
    }));
    assert!(!probe_name(|| Ok(Some(false))));
    assert!(!probe_name(|| Ok(None)));
    assert!(!probe_name(|| Err("denied")));
    assert!(!probe_name(|| Err("delete_pending")));
    // A metadata call can itself use up the time budget when the compiler
    // is running. Pending deletion is never an answer, even after that call.
    let mut first = true;
    assert!(probe_name(|| {
        if std::mem::take(&mut first) {
            std::thread::sleep(Duration::from_millis(45));
            Err("delete_pending")
        } else {
            Ok(Some(true))
        }
    }));
}
impl Proof {
    fn new(temp: PathBuf, new: Stamp, was: Replaced) -> Option<Self> {
        (new.identity() != was.old).then_some(Self {
            temp,
            new,
            was,
            refilled: false,
        })
    }
    pub(super) fn valid(&self, t: &Tracker, path: &Path, now: &Opened) -> bool {
        self.valid_since(t, path, &now.stamp(), now.changed().ok())
    }
    /// `named` is when the saved file got its name, or last changed otherwise.
    /// The name of a sealed version can have changed again since.
    pub(super) fn valid_since(
        &self,
        t: &Tracker,
        path: &Path,
        now: &Stamp,
        named: Option<std::time::SystemTime>,
    ) -> bool {
        t.automatic_replacement
            && t.staged.is_none()
            && !t.lost.load(Ordering::Acquire)
            && self.new == *now
            && t.known_parent(path, &self.was.parent)
            && t.present.get(path).is_some_and(|known| match known {
                Some(stamp) => stamp.identity() == self.was.old,
                None => self.was.aside,
            })
            && t.scope
                .parent_identity(path)
                .is_ok_and(|p| p == self.was.parent)
            && self.vacated(t, named)
    }
    /// The saved file no longer has the temporary name. The next save may
    /// already be using it for a new file, which was written after this one
    /// got its name. A file that had the document's name before was written
    /// earlier: if it is there, two files traded their names, which is no save.
    fn vacated(&self, t: &Tracker, named: Option<std::time::SystemTime>) -> bool {
        probe_name(|| {
            let acceptable = |other: Stamp| {
                let id = other.identity();
                !self.refilled
                    && !t.refilled.contains(&self.temp)
                    && id != self.new.identity()
                    && id != self.was.old
                    && self.was.unread.iter().all(|file| file != id)
                    && named.is_some_and(|named| other.modified() > named)
            };
            t.scope
                .replacement_slot(&self.temp, &self.was.parent, acceptable)
        })
    }
    /// A save that is being committed is not among the waiting ones when a
    /// notice about its temporary name arrives. Keep it if it has to wait.
    pub(super) fn remember(&mut self, refilled: &[PathBuf]) {
        self.refilled |= refilled.contains(&self.temp);
    }
    pub(super) fn old(&self) -> &str {
        &self.was.old
    }
}

/// A temporary sibling and its observed writes. ReplaceFile can change the
/// attributes of an older backup. After a pause, a modification notice
/// alone cannot tell whether this file was written for the current save.
pub(super) struct Fresh {
    last: Instant,
    name: PathBuf,
    written: bool,
    resumed: Option<Instant>,
    first: Option<Box<FirstWrite>>,
}

struct FirstWrite {
    at: Instant,
    old: String,
    new: Stamp,
}
impl Fresh {
    fn written_for_this_save(&self, file: &Stamp) -> bool {
        // File times can be as coarse as the system's clock tick.
        const TICK: Duration = Duration::from_millis(20);
        let Some(resumed) = self.resumed else {
            return true;
        };
        file.modified().elapsed().is_ok_and(|age| {
            // A later time is that of an edit under the document's name.
            age <= resumed.elapsed() + QUIET && age + TICK >= self.last.elapsed()
        })
    }
}
const FRESH: usize = 1024;

impl Tracker {
    // ReplaceFile can stall even before its first rename. If it later touches
    // the temporary file after a long pause, the original write may look
    // too old. Check both files on the first write to document.ext.tmp
    // while the recorded document still has its name.
    fn first_write(&self, at: Instant, path: &Path) -> Option<Box<FirstWrite>> {
        if !path.extension()?.eq_ignore_ascii_case("tmp") {
            return None;
        }
        let doc = path.with_extension("");
        let known = self.present.get(&doc)?.as_ref()?;
        let new = self.scope.stamp(path).ok()?;
        if new.identity() == known.identity()
            || new.modified().elapsed().ok()? > at.elapsed() + Duration::from_millis(20)
            || self.scope.stamp(&doc).ok()? != *known
        {
            return None;
        }
        Some(Box::new(FirstWrite {
            at,
            old: known.identity().to_owned(),
            new,
        }))
    }
    /// Return the observed writes when a temporary file loses its name.
    /// The rename chain decides whether the last write is recent enough.
    fn fresh_file_left(&mut self, at: Instant, path: &Path, kind: EventKind) -> Option<Fresh> {
        let known = self.fresh.iter().position(|f| f.name == path);
        match kind {
            EventKind::Create(_) => {
                if let Some(i) = known {
                    self.fresh.remove(i);
                }
                if !eligible(path) {
                    if self.fresh.len() >= FRESH
                        && let Some(oldest) = (0..FRESH).min_by_key(|i| self.fresh[*i].last)
                    {
                        self.fresh.remove(oldest);
                    }
                    self.fresh.push(Fresh {
                        last: at,
                        name: path.to_owned(),
                        written: false,
                        resumed: None,
                        first: None,
                    });
                }
            }
            EventKind::Modify(ModifyKind::Name(_)) | EventKind::Remove(_) => {
                return known.map(|i| self.fresh.remove(i)).filter(|f| f.written);
            }
            EventKind::Modify(_) => {
                if let Some(i) = known {
                    let began = self.fresh[i].last;
                    let paused = at.saturating_duration_since(began) > QUIET;
                    if !paused && !self.fresh[i].written {
                        self.fresh[i].first = self.first_write(began, path);
                    }
                    let file = &mut self.fresh[i];
                    if paused {
                        file.resumed = Some(at);
                    }
                    file.last = at;
                    file.written = true;
                }
            }
            _ => {}
        }
        None
    }
    fn is_fresh(&self, at: Instant, path: &Path) -> bool {
        self.fresh
            .iter()
            .any(|f| f.name == path && f.written && at.saturating_duration_since(f.last) <= QUIET)
    }
    /// What a save of this document replaces. Either the name still held the
    /// recorded file and no newer contents are waiting, or it held a file
    /// already proven to follow it that was not read yet.
    fn replaced_version(&self, path: &Path) -> Option<Replaced> {
        let parent = self.scope.parent_identity(path).ok()?;
        if !self.known_parent(path, &parent) {
            return None;
        }
        if let Some(job) = self.pending.jobs.get(path) {
            let earlier = job.replace.as_ref().filter(|p| p.was.parent == parent)?;
            let mut unread = earlier.was.unread.clone();
            unread.push(earlier.new.identity().to_owned());
            return Some(Replaced {
                parent,
                old: earlier.was.old.clone(),
                unread,
                aside: earlier.was.aside,
                reserved: false,
            });
        }
        if self.foreign.contains(path) {
            return None;
        }
        let old = self.present.get(path)?.as_ref()?.identity().to_owned();
        Some(Replaced {
            parent,
            old,
            unread: Vec::new(),
            aside: false,
            reserved: false,
        })
    }
    // The immediately preceding notices created and wrote document.ext.tmp.
    // This can defer a deletion in the optional index, but is not a link.
    pub(super) fn adjacent_write(&self, at: Instant, event: &Event) -> bool {
        let (Some(Chain::Temp(first, temp, true)), [doc]) =
            (self.save_chain.as_ref(), event.paths.as_slice())
        else {
            return false;
        };
        matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Name(RenameMode::From))
        ) && at.saturating_duration_since(*first) <= QUIET
            && temp.with_extension("") == *doc
    }

    // ReplaceFile without a caller-supplied backup creates and immediately
    // removes a temporary placeholder, then renames the original onto that
    // exact sibling. The name alone is not sufficient to join the history.
    pub(super) fn reserved_backup(&self, at: Instant, event: &Event) -> bool {
        let Some(Chain::Reserved(first, slot)) = self.save_chain.as_ref() else {
            return false;
        };
        let backup = &slot.backup;
        let [path] = event.paths.as_slice() else {
            return false;
        };
        if !matches!(
            event.kind,
            EventKind::Modify(ModifyKind::Name(RenameMode::From))
        ) || at.saturating_duration_since(*first) > QUIET
            || path.parent() != backup.parent()
            || (!slot.brief
                && !self.fresh.iter().any(|f| {
                    f.first.as_ref().is_some_and(|write| {
                        at.saturating_duration_since(write.at) <= REPLACE_WAIT
                            && f.name.with_extension("") == *path
                    })
                }))
        {
            return false;
        }
        let (Some(file), Some(old)) = (
            path.file_name().and_then(|name| name.to_str()),
            backup.file_name().and_then(|name| name.to_str()),
        ) else {
            return false;
        };
        old.strip_prefix(file)
            .and_then(|n| n.strip_prefix("~RF"))
            .and_then(|n| n.strip_suffix(".TMP"))
            .is_some_and(|tail| {
                (1..=8).contains(&tail.len()) && tail.bytes().all(|c| c.is_ascii_hexdigit())
            })
    }

    // Displacement may itself be slow. To keep a link beyond QUIET we must
    // see the recorded file in its reserved slot and the freshly written
    // replacement still at its own name, with no other work in between.
    fn identified_swap(&self, at: Instant, backup: &Path, was: &Replaced) -> Option<Box<Swap>> {
        let fresh = self
            .fresh
            .iter()
            .filter(|f| {
                f.written
                    && f.name.parent() == backup.parent()
                    && f.name
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("tmp"))
                    && at.saturating_duration_since(f.last) <= QUIET
            })
            .max_by_key(|f| f.last)?;
        let new = self.scope.stamp(&fresh.name).ok()?;
        if !fresh.written_for_this_save(&new)
            || self.scope.stamp(backup).ok()?.identity() != was.old
        {
            return None;
        }
        Some(Box::new(Swap {
            written: None,
            temp: fresh.name.clone(),
            new,
        }))
    }
    // Some editors first park the document at a temporary backup of their
    // own. While both files are still there, check the old stamp against
    // the recorded one and the fresh write against its creation notice.
    // The second rename must then carry exactly that file to the document.
    fn editor_swap(&self, backup: &Path, written: Instant, temp: PathBuf) -> Option<Box<Swap>> {
        let (_, doc, old, removed) = self.rename_from.as_ref()?;
        if *removed
            || temp.with_extension("") != *doc
            || !backup.extension()?.eq_ignore_ascii_case("tmp")
            || !backup.file_name()?.as_encoded_bytes().starts_with(b"~")
            || self.scope.stamp(backup).ok()? != *old
        {
            return None;
        }
        let new = self.scope.stamp(&temp).ok()?;
        if new.identity() == old.identity()
            || new.modified().elapsed().ok()? > written.elapsed() + Duration::from_millis(20)
        {
            return None;
        }
        Some(Box::new(Swap {
            written: Some(written),
            temp,
            new,
        }))
    }
    // Keep only one chain. An unexpected event, including any other
    // destination, consumes the partial chain without linking anything.
    pub(super) fn replacement_event(&mut self, at: Instant, event: &Event) -> Option<Proof> {
        use Chain::*;
        let reserved = self.reserved_backup(at, event);
        let adjacent = self.adjacent_write(at, event);
        let prior = self.save_chain.take();
        let [p] = event.paths.as_slice() else {
            return None;
        };
        if event.kind == EventKind::Modify(ModifyKind::Name(RenameMode::To)) && !eligible(p) {
            self.refilled.push(p.clone());
            for job in self.pending.jobs.values_mut() {
                if let Some(proof) = job.replace.as_mut().filter(|proof| proof.temp == *p) {
                    proof.refilled = true;
                }
            }
        }
        if !self.automatic_replacement
            || self.staged.is_some()
            || event.need_rescan()
            || self.lost.load(Ordering::Acquire)
            || self.scope.approved(p).is_err()
        {
            return None;
        }
        let fresh = self.fresh_file_left(at, p, event.kind);
        let recent = |first| at.saturating_duration_since(first) <= QUIET;
        let recent_write = fresh.as_ref().is_some_and(|f| recent(f.last));
        self.save_chain = match (prior, event.kind) {
            (_, EventKind::Create(_))
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("tmp")) =>
            {
                Some(Temp(at, p.clone(), false))
            }
            (Some(Temp(first, tmp, written)), EventKind::Modify(ModifyKind::Any))
                if recent(first) && (p == &tmp || tmp.parent() == Some(p.as_path())) =>
            {
                let changed = written || p == &tmp;
                Some(Temp(first, tmp, changed))
            }
            (Some(Temp(first, tmp, false)), EventKind::Remove(_))
                if at.saturating_duration_since(first) <= REPLACE_WAIT && p == &tmp =>
            {
                Some(Reserved(
                    at,
                    Reservation {
                        backup: tmp,
                        brief: recent(first),
                    },
                ))
            }
            (Some(Temp(first, tmp, true)), EventKind::Remove(_))
                if recent(first) && eligible(p) && tmp.parent() == p.parent() =>
            {
                let was = self.replaced_version(p)?;
                let proof = Proof::new(tmp, self.scope.stamp(p).ok()?, was)?;
                Some(Removed(first, p.clone(), proof))
            }
            (
                Some(Removed(first, dest, proof)),
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            ) if recent(first) && p == &proof.temp => Some(From(first, dest, proof)),
            (
                Some(From(first, dest, proof)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ) if recent(first) && p == &dest => return Some(proof),
            // The recorded version itself leaves the name, for a name that is
            // no document, and the next rename fills the empty name from a
            // file just written. Two renames in a row, in one folder: trading
            // names or putting an older file back never looks like this.
            (prior, EventKind::Modify(ModifyKind::Name(RenameMode::From))) if eligible(p) => {
                let was = self.replaced_version(p)?;
                let name = match prior {
                    Some(Reserved(_, name)) if reserved => Some(Backup::Reserved(name)),
                    Some(Temp(first, temp, true)) if adjacent => Some(Backup::Editor(first, temp)),
                    _ => None,
                };
                Some(Leaving(at, p.clone(), was, name))
            }
            (
                Some(Leaving(first, dest, mut was, name)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ) if recent(first) && p.parent() == dest.parent() && !eligible(p) => {
                let swap = match name {
                    Some(Backup::Reserved(slot)) if slot.backup == *p => {
                        was.reserved = true;
                        slot.brief
                            .then(|| self.identified_swap(first, p, &was))
                            .flatten()
                    }
                    Some(Backup::Editor(written, temp)) if was.unread.is_empty() => {
                        self.editor_swap(p, written, temp)
                    }
                    _ => None,
                };
                Some(Aside(first, dest, was, p.clone(), swap))
            }
            // Attributes of the file that stepped aside, of the folder, or of
            // the new file: ReplaceFile gives it those of the old one, mostly
            // but not always after its rename. None of them says anything
            // about the name the document had.
            (Some(Aside(first, dest, was, aside, swap)), EventKind::Modify(ModifyKind::Any))
                if recent(first)
                    && (p == &aside
                        || dest.parent() == Some(p.as_path())
                        || self.is_fresh(at, p)) =>
            {
                Some(Aside(first, dest, was, aside, swap))
            }
            (
                Some(Aside(first, dest, was, _, Some(swap))),
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            ) if (!recent(first) || !recent_write)
                && at.saturating_duration_since(first) <= REPLACE_WAIT
                && p == &swap.temp =>
            {
                Some(Finishing(at, dest, was, swap))
            }
            (
                Some(Finishing(first, dest, mut was, swap)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ) if recent(first) && p == &dest => {
                if swap
                    .written
                    .is_some_and(|written| at.saturating_duration_since(written) > REPLACE_WAIT)
                    || self.scope.stamp(p).ok()? != swap.new
                {
                    return None;
                }
                was.aside = true;
                return Proof::new(swap.temp, swap.new, was);
            }
            (
                Some(Aside(first, dest, was, _, _)),
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            ) if p.parent() == dest.parent() && !eligible(p) => {
                let temp = fresh?;
                let ordinary = (recent(first) && recent_write).then_some(first);
                if ordinary.is_none() && (!was.reserved || temp.first.is_none()) {
                    return None;
                }
                Some(Taking(ordinary, dest, was, temp))
            }
            (
                Some(Taking(ordinary, dest, mut was, temp)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ) if p == &dest => {
                // ReplaceFile still has the file to itself at this point.
                was.aside = true;
                let new = self.scope.stamp(p).ok()?;
                // The extended path requires the exact reserved rename,
                // both identities and the same size and modification time.
                let witnessed = was.reserved
                    && temp.name.with_extension("") == dest
                    && temp.first.as_ref().is_some_and(|first| {
                        at.saturating_duration_since(first.at) <= REPLACE_WAIT
                            && first.old == was.old
                            && first.new == new
                    });
                if !witnessed && !(ordinary.is_some_and(recent) && temp.written_for_this_save(&new))
                {
                    return None;
                }
                return Proof::new(temp.name, new, was);
            }
            _ => None,
        };
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, RemoveKind};
    use std::fs;

    #[test]
    fn replacement_waits_for_the_last_handle_not_just_a_delete_request() {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let scope = crate::scope::Scope::new(&root, &[]).unwrap();
        let path = root.join("pending.tmp");
        fs::write(&path, b"next").unwrap();
        let parent = scope.parent_identity(&path).unwrap();
        let file = fs::File::options()
            .access_mode(0x10000)
            .read(true)
            .open(&path)
            .unwrap();
        let flag = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: synchronous disposition of a test-only file owned by this test.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&raw const flag).cast(),
                std::mem::size_of_val(&flag) as u32,
            )
        };
        assert_ne!(ok, 0);
        // A pending deletion alone must not establish absence.
        let check = || scope.replacement_slot(&path, &parent, |_| false);
        assert_ne!(check(), Ok(Some(true)));
        let mut held = Some(file);
        let start = Instant::now();
        assert!(probe_name(|| {
            if start.elapsed() >= Duration::from_millis(12) {
                drop(held.take());
            }
            check()
        }));
        assert!(held.is_none());
    }

    fn rename(mode: RenameMode) -> EventKind {
        EventKind::Modify(ModifyKind::Name(mode))
    }

    #[test]
    fn slow_first_write_is_not_a_past_backup_touched_by_replace_file() {
        check_first_write(1200, Some(0), 0, 0);
    }

    #[test]
    fn replace_stalls_after_the_last_write() {
        check_first_write(846, None, 73, 1);
    }

    #[test]
    fn replace_stalls_in_the_backup_and_again_between_renames() {
        check_first_write(2919, Some(2162), 2156, 751);
    }

    // Milliseconds before the final rename, in the order seen on NTFS.
    fn check_first_write(created: u64, touched: Option<u64>, reserved: u64, moved: u64) {
        for case in [
            "save",
            "no reservation",
            "other temporary name",
            "substitution",
            "different size",
            "changed timestamp",
            "wrong reservation",
            "interrupted",
            "stale time",
            "too late",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let root = base.join("project");
            fs::create_dir(&root).unwrap();
            let doc = root.join("동시.tscn");
            let scene = |n| format!("[gd_scene format=3]\n[node name=\"{n}\" type=\"Node\"]\n");
            fs::write(&doc, scene(0)).unwrap();
            let mut tracker = Tracker::with_key(&root, &base.join("db"), &[], [13; 32]).unwrap();
            tracker.reconcile().unwrap();
            let temp = root.join(if case == "other temporary name" {
                "other.tscn.tmp"
            } else {
                "동시.tscn.tmp"
            });
            let backup = root.join("동시.tscn~RF83a9.TMP");
            let wait = if case == "too late" {
                REPLACE_WAIT + QUIET
            } else {
                Duration::from_millis(created)
            };
            let at = Instant::now();
            let before = |ms| at - Duration::from_millis(ms);
            let written = std::time::SystemTime::now()
                - if case == "stale time" {
                    wait + QUIET
                } else {
                    wait
                };
            let write = |n| {
                fs::write(&temp, scene(n)).unwrap();
                fs::File::options()
                    .write(true)
                    .open(&temp)
                    .unwrap()
                    .set_modified(written)
                    .unwrap();
            };
            write(1);
            let mut event = |time, kind, path: &Path| {
                tracker.replacement_event(time, &Event::new(kind).add_path(path.to_owned()))
            };
            let create = EventKind::Create(CreateKind::File);
            let change = EventKind::Modify(ModifyKind::Any);
            event(at - wait, create, &temp);
            event(at - wait, change, &temp);
            if case == "substitution" {
                fs::rename(&temp, root.join("substituted.tmp")).unwrap();
                write(1);
            }
            if case == "different size" {
                write(100);
            }
            if case == "changed timestamp" {
                fs::File::options()
                    .write(true)
                    .open(&temp)
                    .unwrap()
                    .set_modified(written - Duration::from_millis(250))
                    .unwrap();
            }
            // When the later notices are processed both files have already
            // moved. The backup is gone, so it cannot supply the witness.
            fs::rename(&doc, &backup).unwrap();
            fs::rename(&temp, &doc).unwrap();
            fs::remove_file(&backup).unwrap();
            if let Some(ms) = touched {
                event(before(ms), change, &temp);
            }
            if case != "no reservation" {
                let slot = if case == "wrong reservation" {
                    root.join("동시.tscn~RF888.TMP")
                } else {
                    backup.clone()
                };
                event(before(reserved), create, &slot);
                event(before(moved), EventKind::Remove(RemoveKind::Any), &slot);
            }
            event(before(moved), rename(RenameMode::From), &doc);
            event(before(moved), rename(RenameMode::To), &backup);
            if case == "interrupted" {
                event(before(moved), create, &root.join("unrelated.tmp"));
            }
            event(at, rename(RenameMode::From), &temp);
            let proof = event(at, rename(RenameMode::To), &doc);
            assert_eq!(proof.is_some(), case == "save", "{case}");
            if let Some(proof) = proof {
                assert!(proof.valid(&tracker, &doc, &tracker.scope.open(&doc).unwrap()));
            }
        }
    }

    #[test]
    fn a_slow_editor_swap_needs_the_exact_pair_in_the_gap() {
        for case in [
            "save",
            "already moved",
            "other name",
            "no write",
            "wrong backup",
            "other original",
            "changed backup",
            "changed temporary",
            "interrupted",
            "too late",
            "stale",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let root = base.join("project");
            fs::create_dir(&root).unwrap();
            let doc = root.join("연속.tscn");
            let scene = |n| format!("[gd_scene format=3]\n[node name=\"{n}\" type=\"Node\"]\n");
            fs::write(&doc, scene(1)).unwrap();
            let mut t = Tracker::with_key(&root, &base.join("db"), &[], [7; 32]).unwrap();
            t.reconcile().unwrap();
            let temp = root.join(if case == "other name" {
                "other.tscn.tmp"
            } else {
                "연속.tscn.tmp"
            });
            let backup = root.join(if case == "wrong backup" {
                "연속.tscn~RF001.TMP"
            } else {
                "~backup.tmp"
            });
            let start = Instant::now();
            let moved = if case == "stale" {
                start + QUIET * 2
            } else {
                start
            };
            let end = moved
                + if case == "too late" {
                    REPLACE_WAIT + Duration::from_millis(1)
                } else {
                    Duration::from_millis(1620)
                };
            let mut event = |at, kind, path: &Path| {
                t.event((at, Event::new(kind).add_path(path.to_owned())))
                    .unwrap()
            };
            let create = EventKind::Create(CreateKind::File);
            fs::write(&temp, scene(2)).unwrap();
            if case == "other original" {
                fs::rename(&doc, root.join("actual.tmp")).unwrap();
                fs::write(&doc, scene(3)).unwrap();
            }
            fs::rename(&doc, &backup).unwrap();
            if case == "changed backup" {
                fs::write(&backup, scene(300)).unwrap();
            }
            if case == "already moved" {
                fs::rename(&temp, &doc).unwrap();
            }
            // By the time the worker sees the write the first rename is
            // already complete. Both endpoints must still be verifiable.
            event(start, create, &temp);
            if case != "no write" {
                event(start, EventKind::Modify(ModifyKind::Any), &temp);
            }
            event(moved, rename(RenameMode::From), &doc);
            event(moved, rename(RenameMode::To), &backup);
            if case == "changed temporary" {
                fs::write(&temp, scene(200)).unwrap();
            }
            if case == "interrupted" {
                event(moved, create, &root.join("other.tmp"));
            }
            if case != "already moved" {
                fs::rename(&temp, &doc).unwrap();
            }
            event(end, rename(RenameMode::From), &temp);
            event(end, rename(RenameMode::To), &doc);
            let proof = t.pending.jobs[&doc].replace.as_ref();
            assert_eq!(proof.is_some(), case == "save", "{case}");
            if let Some(proof) = proof {
                assert!(proof.valid(&t, &doc, &t.scope.open(&doc).unwrap()));
            }
        }
    }

    #[test]
    fn a_stalled_replace_requires_both_files_and_the_reservation() {
        for case in [
            "save",
            "not reserved",
            "wrong backup",
            "wrong original",
            "different file",
            "changed while waiting",
            "never written",
            "stale",
            "too late",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let root = base.join("project");
            fs::create_dir(&root).unwrap();
            let doc = root.join("장면.tscn");
            let scene = |n| format!("[gd_scene format=3]\n[node name=\"{n}\" type=\"Node\"]\n");
            fs::write(&doc, scene(0)).unwrap();
            let mut tracker = Tracker::with_key(&root, &base.join("db"), &[], [9; 32]).unwrap();
            tracker.reconcile().unwrap();
            let new = root.join("document.tmp");
            let backup = root.join("장면.tscn~RFac81.TMP");
            let at = Instant::now();
            let mut event = |time, kind, path: &Path| {
                tracker.replacement_event(time, &Event::new(kind).add_path(path.to_owned()))
            };
            let create = EventKind::Create(CreateKind::File);
            let old = if case == "stale" { at - QUIET * 2 } else { at };
            fs::write(&new, scene(1)).unwrap();
            event(old, create, &new);
            if case != "never written" {
                event(old, EventKind::Modify(ModifyKind::Any), &new);
            }
            if case != "not reserved" {
                let target = if case == "wrong backup" {
                    root.join("장면.tscn~RFaaaa.TMP")
                } else {
                    backup.clone()
                };
                event(at, create, &target);
                event(at, EventKind::Remove(RemoveKind::Any), &target);
            }
            if case == "wrong original" {
                fs::rename(&doc, root.join("actual.old")).unwrap();
                fs::write(&doc, scene(10)).unwrap();
            }
            fs::rename(&doc, &backup).unwrap();
            event(at, rename(RenameMode::From), &doc);
            event(at, rename(RenameMode::To), &backup);
            if case == "different file" {
                fs::rename(&new, root.join("other.tmp")).unwrap();
                fs::write(&new, scene(1)).unwrap();
            }
            if case == "changed while waiting" {
                fs::write(&new, scene(100)).unwrap();
            }
            fs::rename(&new, &doc).unwrap();
            let then = if case == "too late" {
                at + REPLACE_WAIT + Duration::from_millis(1)
            } else {
                at + Duration::from_millis(1200)
            };
            event(then, rename(RenameMode::From), &new);
            let link = event(then, rename(RenameMode::To), &doc);
            assert_eq!(link.is_some(), case == "save", "{case}");
            if let Some(proof) = link {
                assert!(proof.valid(&tracker, &doc, &tracker.scope.open(&doc).unwrap()));
            }
        }
    }

    /// The same six notices, with one thing different each time.
    #[test]
    fn only_the_recorded_file_and_a_file_written_for_the_save_make_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        let doc = root.join("a.tscn");
        fs::write(
            &doc,
            "[gd_scene format=3]\n[node name=\"a\" type=\"Node\"]\n",
        )
        .unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        assert!(t.present[&doc].is_some());
        let (new, aside) = (root.join("new.data"), root.join("a.old"));
        let other = root.join("other.data");
        let link = |t: &mut Tracker, case: &str| {
            fs::write(&new, "[gd_scene format=3]\n").unwrap();
            fs::rename(&doc, &aside).unwrap();
            fs::rename(&new, &doc).unwrap();
            let now = Instant::now();
            let long = QUIET + Duration::from_millis(1);
            let mut notices = vec![
                (EventKind::Create(CreateKind::Any), &new, now),
                (EventKind::Modify(ModifyKind::Any), &new, now),
                (rename(RenameMode::From), &doc, now),
                (rename(RenameMode::To), &aside, now),
                (EventKind::Modify(ModifyKind::Any), &aside, now),
                (rename(RenameMode::From), &new, now),
                (rename(RenameMode::To), &doc, now),
            ];
            match case {
                "not created" => drop(notices.remove(0)),
                "never written" => drop(notices.remove(1)),
                "written long ago" => notices[2..].iter_mut().for_each(|n| n.2 = now + long),
                "touched" => {
                    notices.insert(5, (EventKind::Modify(ModifyKind::Any), &new, now));
                }
                "paused" => {
                    notices.insert(2, (EventKind::Modify(ModifyKind::Any), &new, now + long));
                    notices[3..].iter_mut().for_each(|n| n.2 = now + long);
                }
                // A backup or template that this session saw being written.
                "old one touched" | "old one touched before" => {
                    let file = fs::File::options().write(true).open(&doc).unwrap();
                    let past = std::time::SystemTime::now() - Duration::from_secs(10);
                    file.set_modified(past).unwrap();
                    let place = if case == "old one touched" { 5 } else { 2 };
                    notices.insert(place, (EventKind::Modify(ModifyKind::Any), &new, now));
                    notices[2..].iter_mut().for_each(|n| n.2 = now + long);
                }
                // It was written again after a pause, but not for this save.
                "rewritten once and touched" | "rewritten once and touched before" => {
                    let file = fs::File::options().write(true).open(&doc).unwrap();
                    let past = std::time::SystemTime::now() - Duration::from_secs(10);
                    file.set_modified(past).unwrap();
                    let then = now - Duration::from_secs(10);
                    let place = if case.ends_with("before") { 2 } else { 5 };
                    notices.insert(place, (EventKind::Modify(ModifyKind::Any), &new, now));
                    notices[..2].iter_mut().for_each(|n| n.2 = then - long);
                    notices.insert(2, (EventKind::Modify(ModifyKind::Any), &new, then));
                }
                // The document was written after an old file had been put there.
                "edited before it was read" => {
                    let then = now - Duration::from_secs(10);
                    notices.iter_mut().for_each(|n| n.2 = then + long);
                    notices[..2].iter_mut().for_each(|n| n.2 = then);
                    notices.insert(5, (EventKind::Modify(ModifyKind::Any), &new, then + long));
                }
                "another touched" => {
                    notices.insert(5, (EventKind::Modify(ModifyKind::Any), &other, now));
                }
                "slow" => notices[5..].iter_mut().for_each(|n| n.2 = now + long),
                "name reused" => {
                    notices.insert(2, (EventKind::Remove(RemoveKind::Any), &new, now));
                    notices.insert(3, (rename(RenameMode::To), &new, now));
                }
                _ => {}
            }
            let mut proof = None;
            for (kind, path, at) in notices {
                assert!(proof.is_none());
                let event = Event::new(kind).add_path(path.clone());
                proof = t.replacement_event(at, &event);
            }
            t.fresh.clear();
            fs::remove_file(&doc).unwrap();
            fs::rename(&aside, &doc).unwrap();
            proof.is_some()
        };
        assert!(link(&mut t, ""));
        // ReplaceFile gives the new file the attributes of the old one. The
        // notice can come before its rename instead of after it.
        assert!(link(&mut t, "touched"));
        // The new file was written with a pause.
        assert!(link(&mut t, "paused"));
        for case in [
            "old one touched",
            "old one touched before",
            "rewritten once and touched",
            "rewritten once and touched before",
            "edited before it was read",
            "another touched",
            "not created",
            "never written",
            "written long ago",
            "slow",
            "name reused",
        ] {
            assert!(!link(&mut t, case), "{case}");
        }
        // An unrelated file took the name and could not be read yet.
        t.foreign.insert(doc.clone());
        assert!(!link(&mut t, "foreign"));
        t.foreign.clear();
        // The recorded file itself was only held by another program.
        t.failed.insert(doc.clone(), "locked");
        assert!(link(&mut t, ""));
        t.failed.clear();
        // Contents not read yet are waiting.
        t.queue(doc.clone(), Source::Periodic, None);
        assert!(!link(&mut t, "waiting"));
        t.pending = schedule::Pending::default();
        assert!(link(&mut t, ""));
    }

    /// ReplaceFile and other savers keep the file to themselves for a moment
    /// after its rename, and the next save can start before this one is read.
    #[test]
    fn neither_a_held_file_nor_the_next_save_costs_the_link() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        let scene = |n: u8| format!("[gd_scene format=3]\n[node name=\"{n}\" type=\"Node\"]\n");
        let (doc, new, aside) = (root.join("a.tscn"), root.join("a.tmp"), root.join("a.old"));
        fs::write(&doc, scene(0)).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        // Only the notices below count, not the ones Windows sends.
        let cut = Instant::now() + Duration::from_secs(60);
        t.ignore_before = Some(cut);
        let notice = |t: &mut Tracker, kind, path: &Path| {
            t.event((cut, Event::new(kind).add_path(path.to_owned())))
                .unwrap()
        };
        for (n, over) in [(1, true), (2, false)] {
            fs::write(&new, scene(n)).unwrap();
            if !over {
                fs::rename(&doc, &aside).unwrap();
            }
            fs::rename(&new, &doc).unwrap();
            let held = fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&doc)
                .unwrap();
            notice(&mut t, EventKind::Create(CreateKind::Any), &new);
            notice(&mut t, EventKind::Modify(ModifyKind::Any), &new);
            if over {
                notice(&mut t, EventKind::Remove(RemoveKind::Any), &doc);
            } else {
                notice(&mut t, rename(RenameMode::From), &doc);
                notice(&mut t, rename(RenameMode::To), &aside);
            }
            notice(&mut t, rename(RenameMode::From), &new);
            notice(&mut t, rename(RenameMode::To), &doc);
            drop(held);
            let job = &t.pending.jobs[&doc];
            assert!(job.early == Some(Early::Replaced), "{over} looked late");
            let valid = |t: &Tracker| {
                let proof = t.pending.jobs[&doc].replace.as_ref().unwrap();
                proof.valid(t, &doc, &t.scope.open(&doc).unwrap())
            };
            assert!(job.replace.is_some(), "{over} lost its proof");
            assert!(valid(&t));
            // The next save has begun, and its writer still holds the file.
            // File times can be as coarse as the system's clock tick.
            std::thread::sleep(Duration::from_millis(20));
            fs::write(&new, scene(9)).unwrap();
            let held = fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&new)
                .unwrap();
            assert!(valid(&t), "{over}");
            drop(held);
            fs::remove_file(&new).unwrap();
            if !over {
                // Trading names is no save: the old document is not gone.
                fs::rename(&aside, &new).unwrap();
                assert!(!valid(&t));
                fs::remove_file(&new).unwrap();
            }
            // Another name of the very same file is no rename either.
            let now = t.scope.open(&doc).unwrap();
            fs::hard_link(&doc, &new).unwrap();
            let proof = t.pending.jobs[&doc].replace.as_ref().unwrap();
            assert!(!proof.vacated(&t, now.changed().ok()));
            drop(now);
            fs::remove_file(&new).unwrap();
            // That link was the last change of the document.
            std::thread::sleep(Duration::from_millis(20));
            // Later saves can take and leave the name during one look at it.
            let done = AtomicBool::new(false);
            let lost = std::thread::scope(|threads| {
                threads.spawn(|| {
                    while !done.load(Ordering::Acquire) {
                        fs::write(&new, scene(9)).unwrap();
                        std::thread::sleep(Duration::from_millis(3));
                        fs::remove_file(&new).unwrap();
                        std::thread::sleep(Duration::from_millis(3));
                    }
                });
                let lost = (0..2000)
                    .filter(|_| {
                        // No tick runs during these checks. Deliver the native
                        // notices to the usual ignore_before filter so that
                        // ignored writes cannot fill the callback queue.
                        let mut ignored = true;
                        while let Ok(event) = t.rx.try_recv() {
                            ignored &= event.0 < cut && t.event(event).is_ok();
                        }
                        !valid(&t) || !ignored
                    })
                    .count();
                done.store(true, Ordering::Release);
                lost
            });
            assert_eq!(lost, 0, "{over}");
            assert!(!t.lost.load(Ordering::Acquire), "notification overflow");
            // Record this one before the next kind of save.
            let end = Instant::now() + Duration::from_secs(20);
            while t.pending() > 0 {
                assert!(Instant::now() < end);
                t.tick(Duration::from_millis(5)).unwrap();
            }
            let rows = t.rows().unwrap();
            let last = rows.last().unwrap();
            assert_eq!(rows.len(), usize::from(n) + 1);
            assert_eq!(last["previous"], rows[rows.len() - 2]["id"], "{over}");
        }
    }

    /// A save that was not read yet can be the file whose name is traded.
    #[test]
    fn a_trade_with_an_unread_save_is_no_save_either() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        let scene = |n: u8| format!("[gd_scene format=3]\n[node name=\"{n}\" type=\"Node\"]\n");
        let (doc, new, aside) = (root.join("a.tscn"), root.join("a.tmp"), root.join("a.old"));
        fs::write(&doc, scene(0)).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [6; 32]).unwrap();
        t.reconcile().unwrap();
        let cut = Instant::now() + Duration::from_secs(60);
        t.ignore_before = Some(cut);
        for n in 1..=3 {
            fs::write(&new, scene(n)).unwrap();
            fs::rename(&doc, &aside).unwrap();
            fs::rename(&new, &doc).unwrap();
            for (kind, path) in [
                (EventKind::Create(CreateKind::Any), &new),
                (EventKind::Modify(ModifyKind::Any), &new),
                (rename(RenameMode::From), &doc),
                (rename(RenameMode::To), &aside),
                (rename(RenameMode::From), &new),
                (rename(RenameMode::To), &doc),
            ] {
                t.event((cut, Event::new(kind).add_path(path.clone())))
                    .unwrap();
            }
            let proof = t.pending.jobs[&doc].replace.as_ref().unwrap();
            assert!(proof.valid(&t, &doc, &t.scope.open(&doc).unwrap()));
            // The file that stepped aside now has the other one's old name.
            fs::rename(&aside, &new).unwrap();
            let now = t.scope.open(&doc).unwrap();
            assert!(!proof.vacated(&t, now.changed().ok()), "save {n}");
            fs::remove_file(&new).unwrap();
        }
    }

    /// A file that had the document's name between two saves can be unknown
    /// here: the notices were read late, or it was never recorded. Its trade
    /// for the saved one is still no save.
    #[test]
    fn a_trade_with_a_file_never_seen_is_no_save() {
        for late in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let root = base.join("project");
            fs::create_dir(&root).unwrap();
            let (doc, new, aside) = (root.join("a.tscn"), root.join("a.tmp"), root.join("a.old"));
            let scene = "[gd_scene format=3]\n";
            fs::write(&doc, scene).unwrap();
            let mut t = Tracker::with_key(&root, &base.join("db"), &[], [6; 32]).unwrap();
            t.reconcile().unwrap();
            // Only the notices below count, not the ones Windows sends.
            let cut = Instant::now() + Duration::from_secs(60);
            t.ignore_before = Some(cut);
            let notice = |t: &mut Tracker, kind, path: &Path| {
                t.event((cut, Event::new(kind).add_path(path.to_owned())))
                    .unwrap()
            };
            for _ in 0..2 {
                let _ = fs::remove_file(&aside);
                fs::write(&new, scene).unwrap();
                fs::rename(&doc, &aside).unwrap();
                fs::rename(&new, &doc).unwrap();
            }
            for _ in 0..if late { 2 } else { 1 } {
                notice(&mut t, EventKind::Create(CreateKind::Any), &new);
                notice(&mut t, EventKind::Modify(ModifyKind::Any), &new);
                notice(&mut t, rename(RenameMode::From), &doc);
                notice(&mut t, rename(RenameMode::To), &aside);
                notice(&mut t, rename(RenameMode::From), &new);
                notice(&mut t, rename(RenameMode::To), &doc);
            }
            let valid = |t: &Tracker| {
                let proof = t.pending.jobs[&doc].replace.as_ref().unwrap();
                proof.valid(t, &doc, &t.scope.open(&doc).unwrap())
            };
            assert!(valid(&t));
            fs::rename(&aside, &new).unwrap();
            // Its notices may still be on their way.
            assert!(!valid(&t), "late {late}");
            // Written to since then, only they can tell it from a new file.
            std::thread::sleep(Duration::from_millis(20));
            fs::write(&new, scene).unwrap();
            notice(&mut t, rename(RenameMode::From), &aside);
            notice(&mut t, rename(RenameMode::To), &new);
            assert!(!valid(&t), "late {late}");
            // Also for a save that had already left the queue by then.
            let proof = t.pending.jobs.get_mut(&doc).unwrap().replace.as_mut();
            let proof = proof.unwrap();
            proof.refilled = false;
            assert!(!valid(&t), "late {late}");
            // It keeps that when it has to wait for another turn.
            let job = t.pending.remove(&doc).unwrap();
            let epoch = t.epoch;
            t.conclude(doc.clone(), job, epoch, Err("unstable"))
                .unwrap();
            t.refilled.clear();
            assert!(!valid(&t), "late {late}");
            // It says nothing about the name once that is free again.
            fs::remove_file(&new).unwrap();
            assert!(valid(&t));
        }
    }
}
