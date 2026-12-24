//! Adjacent Windows notifications for a same-directory temp-file save.
//! Removal by itself, reuse of a name and elapsed time cannot prove ancestry.
use super::*;
use crate::scope::{Opened, Stamp};

pub(super) enum Chain {
    Temp(Instant, PathBuf, bool),
    Removed(Instant, PathBuf, Proof),
    From(Instant, PathBuf, Proof),
}

pub(super) struct Proof {
    temp: PathBuf,
    parent: String,
    old: String,
    new: Stamp,
}

impl Proof {
    pub(super) fn valid(&self, t: &Tracker, path: &Path, now: &Opened) -> bool {
        t.automatic_replacement
            && t.staged.is_none()
            && !t.lost.load(Ordering::Acquire)
            && self.new.matches(now)
            && t.known_parent(path, &self.parent)
            && t.present
                .get(path)
                .and_then(Option::as_ref)
                .is_some_and(|stamp| stamp.identity() == self.old)
            && t.scope
                .parent_identity(path)
                .is_ok_and(|p| p == self.parent)
            && t.scope.confirmed_absent(&self.temp, &self.parent) == Ok(true)
    }
    pub(super) fn old(&self) -> &str {
        &self.old
    }
}

impl Tracker {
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
                if recent(first)
                    && eligible(p)
                    && tmp.parent() == p.parent()
                    && !self.pending.jobs.contains_key(p) =>
            {
                let old = self.present.get(p)?.as_ref()?;
                let new = self.scope.open(p).ok()?;
                let parent = self.scope.parent_identity(p).ok()?;
                if old.same_file(&new) || !self.known_parent(p, &parent) {
                    return None;
                }
                Some(Removed(
                    first,
                    p.clone(),
                    Proof {
                        temp: tmp,
                        parent,
                        old: old.identity().to_owned(),
                        new: new.into_stamp(),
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
            _ => None,
        };
        None
    }
}
