//! Adjacent Windows notifications for a same-directory temp-file save. The
//! temporary file either overwrites the document (`Temp`, `Removed`, `From`)
//! or takes the name right after the document was moved aside (`Leaving`,
//! `Aside`, `Taking`), as with ReplaceFile and editors that keep a backup.
//! The second kind needs a file that was just created and written under the
//! name it leaves: any older file could be a template, a backup or another work.
//! Removal by itself, reuse of a name and elapsed time cannot prove ancestry.
use super::*;
use crate::scope::{Opened, Stamp};

pub(super) enum Chain {
    Temp(Instant, PathBuf, bool),
    Removed(Instant, PathBuf, Proof),
    From(Instant, PathBuf, Proof),
    Leaving(Instant, PathBuf, String, String),
    Aside(Instant, PathBuf, String, String, PathBuf),
    Taking(Instant, PathBuf, String, String, PathBuf),
}

pub(super) struct Proof {
    temp: PathBuf,
    parent: String,
    old: String,
    new: Stamp,
    // The document's own rename already marked its name as empty.
    aside: bool,
}

impl Proof {
    pub(super) fn valid(&self, t: &Tracker, path: &Path, now: &Opened) -> bool {
        t.automatic_replacement
            && t.staged.is_none()
            && !t.lost.load(Ordering::Acquire)
            && self.new.matches(now)
            && t.known_parent(path, &self.parent)
            && t.present.get(path).is_some_and(|known| match known {
                Some(stamp) => stamp.identity() == self.old,
                None => self.aside,
            })
            && t.scope
                .parent_identity(path)
                .is_ok_and(|p| p == self.parent)
            && t.scope.confirmed_absent(&self.temp, &self.parent) == Ok(true)
    }
    pub(super) fn old(&self) -> &str {
        &self.old
    }
}

/// A file that is no document, with its last notice and whether it was
/// written since its creation was seen.
pub(super) struct Fresh(Instant, PathBuf, bool);
const FRESH: usize = 1024;

impl Tracker {
    /// Follow files created beside documents. Returns true when this notice
    /// takes the name from one that was created and written just now.
    fn fresh_file_left(&mut self, at: Instant, path: &Path, kind: EventKind) -> bool {
        let known = self.fresh.iter().position(|f| f.1 == path);
        match kind {
            EventKind::Create(_) => {
                if let Some(i) = known {
                    self.fresh.remove(i);
                }
                if !eligible(path) {
                    if self.fresh.len() >= FRESH
                        && let Some(oldest) = (0..FRESH).min_by_key(|i| self.fresh[*i].0)
                    {
                        self.fresh.remove(oldest);
                    }
                    self.fresh.push(Fresh(at, path.to_owned(), false));
                }
            }
            EventKind::Modify(ModifyKind::Name(_)) | EventKind::Remove(_) => {
                return known
                    .map(|i| self.fresh.remove(i))
                    .is_some_and(|f| f.2 && at.saturating_duration_since(f.0) <= QUIET);
            }
            EventKind::Modify(_) => {
                if let Some(i) = known {
                    self.fresh[i].0 = at;
                    self.fresh[i].2 = true;
                }
            }
            _ => {}
        }
        false
    }
    /// What a save of this document replaces: its folder, the identity of the
    /// recorded file, and whether that file was moved aside. Either the name
    /// still held that file and no newer contents are waiting, or it held a
    /// file already proven to follow it that was not read yet.
    fn replaced_version(&self, path: &Path) -> Option<(String, String, bool)> {
        let parent = self.scope.parent_identity(path).ok()?;
        if !self.known_parent(path, &parent) {
            return None;
        }
        if let Some(job) = self.pending.jobs.get(path) {
            let earlier = job.replace.as_ref().filter(|p| p.parent == parent)?;
            return Some((parent, earlier.old.clone(), earlier.aside));
        }
        if self.foreign.contains(path) {
            return None;
        }
        let old = self.present.get(path)?.as_ref()?.identity().to_owned();
        Some((parent, old, false))
    }
    // Keep only one chain. An unexpected event, including any other
    // destination, consumes the partial chain without linking anything.
    pub(super) fn replacement_event(&mut self, at: Instant, event: &Event) -> Option<Proof> {
        use Chain::*;
        let prior = self.save_chain.take();
        let [p] = event.paths.as_slice() else {
            return None;
        };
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
            (Some(Temp(first, tmp, true)), EventKind::Remove(_))
                if recent(first) && eligible(p) && tmp.parent() == p.parent() =>
            {
                let (parent, old, aside) = self.replaced_version(p)?;
                let new = self.scope.open(p).ok()?;
                if new.identity == old {
                    return None;
                }
                Some(Removed(
                    first,
                    p.clone(),
                    Proof {
                        temp: tmp,
                        parent,
                        old,
                        new: new.into_stamp(),
                        aside,
                    },
                ))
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
            (_, EventKind::Modify(ModifyKind::Name(RenameMode::From))) if eligible(p) => {
                let (parent, old, _) = self.replaced_version(p)?;
                Some(Leaving(at, p.clone(), parent, old))
            }
            (
                Some(Leaving(first, dest, parent, old)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ) if recent(first) && p.parent() == dest.parent() && !eligible(p) => {
                Some(Aside(first, dest, parent, old, p.clone()))
            }
            // Attributes of the file that stepped aside, or of the folder.
            // Neither says anything about the name the document had.
            (Some(Aside(first, dest, parent, old, aside)), EventKind::Modify(ModifyKind::Any))
                if recent(first) && (p == &aside || dest.parent() == Some(p.as_path())) =>
            {
                Some(Aside(first, dest, parent, old, aside))
            }
            (
                Some(Aside(first, dest, parent, old, _)),
                EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            ) if recent(first) && fresh && p.parent() == dest.parent() && !eligible(p) => {
                Some(Taking(first, dest, parent, old, p.clone()))
            }
            (
                Some(Taking(first, dest, parent, old, temp)),
                EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            ) if recent(first) && p == &dest => {
                let new = self.scope.open(p).ok()?;
                if new.identity == old {
                    return None;
                }
                return Some(Proof {
                    temp,
                    parent,
                    old,
                    new: new.into_stamp(),
                    aside: true,
                });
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

    fn rename(mode: RenameMode) -> EventKind {
        EventKind::Modify(ModifyKind::Name(mode))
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
        for case in [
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
}
