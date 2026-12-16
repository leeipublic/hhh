//! Evaluate one isolated rename window on the encrypted rehearsal copy.
//! No identity decision here changes a version, binding, or approval.
use super::*;
use crate::export::digest;
use notify::{
    Event, EventKind,
    event::{ModifyKind, RenameMode},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Hold,
    /// Same bytes, only a physical binding would change.
    Rebind(i64),
    /// The given immutable version is the predecessor candidate.
    Continue(i64),
    /// Same object and content at a new location.
    Relocate(i64),
}

/// Retain the old object until resolution, preventing file ID reuse during
/// a controlled experiment. Never obtain a handle to a temporary file.
pub struct Before {
    session: [u8; 16],
    seq: i64,
    parent: String,
    opened: Opened,
    head: i64,
    hash: String,
}

fn paired(events: &[Event]) -> Option<(&Path, &Path)> {
    let [event] = events else { return None };
    let [from, to] = event.paths.as_slice() else {
        return None;
    };
    if event.need_rescan() || event.kind != EventKind::Modify(ModifyKind::Name(RenameMode::Both)) {
        return None;
    }
    Some((from, to))
}

impl Queue {
    pub(super) fn binding(&self, head: i64, fallback: String) -> Result<Vec<u8>> {
        let binding: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT identity FROM bindings WHERE version=?",
                [head],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?;
        let identity = match binding {
            Some(blob) => unseal(&self.cipher, format!("binding:{head}").as_bytes(), &blob)?,
            None => fallback.into_bytes(),
        };
        Ok(identity)
    }

    /// Capture only a confirmed v1 head that still describes the current
    /// physical file. Unresolved, imported or already queued paths are skipped.
    pub fn capture_before(&self, path: &Path) -> Result<Before> {
        let opened = self.scope.open(path)?;
        let tag = mac(&self.path_key, opened.relative.as_bytes());
        let (head, v) = latest(&self.db, &self.cipher, &tag)?.ok_or("no_head")?;
        let seq = self
            .db
            .query_row(
                "SELECT next_seq FROM tracking_meta
             WHERE NOT EXISTS(SELECT 1 FROM analysis_jobs WHERE path_key=?)
             AND EXISTS(SELECT 1 FROM version_files vf JOIN logical_files lf USING(logical_file_id)
                 WHERE vf.version=? AND lf.head=vf.version)",
                params![tag, head],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let identity = self.binding(head, v.identity)?;
        if v.evidence.is_some()
            || v.relative != opened.relative
            || identity != opened.identity.as_bytes()
            || digest(&opened.file)? != v.hash
            || !opened.unchanged(&self.scope.open(path)?)
        {
            return Err("stale");
        }
        Ok(Before {
            session: self.session,
            seq,
            parent: self.scope.parent_identity(path)?,
            opened,
            head,
            hash: v.hash,
        })
    }

    fn in_window(&self, before: &Before, ticket: &Ticket) -> Result<bool> {
        if before.session != self.session
            || ticket.session != self.session
            || !ticket.arrival_matches
            || ticket.seq != before.seq
            || ticket.attempts != 0
            || !self
                .db
                .query_row(
                    "SELECT next_seq-1=? FROM tracking_meta WHERE root=1",
                    [ticket.seq],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(storage)?
        {
            return Ok(false);
        }
        let tag = mac(&self.path_key, ticket.relative.as_bytes());
        current_ticket(&self.db, ticket, &tag, self.epoch)
    }

    /// Caller supplies the complete controlled window between capture and
    /// admission. Raw native events with missing or uncertain pairing are
    /// deliberately unsupported by this experiment.
    pub fn resolve_replacement(
        &self,
        before: &Before,
        ticket: &Ticket,
        events: &[Event],
    ) -> Result<Decision> {
        let Some((from, to)) = paired(events) else {
            return Ok(Decision::Hold);
        };
        if !self.in_window(before, ticket)?
            || to != ticket.path
            || ticket.relative != before.opened.relative
            || ticket.observed.same_file(&before.opened)
            || from.parent() != to.parent()
            || !from
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("tmp"))
            || !self
                .scope
                .confirmed_absent(from, &before.parent)
                .unwrap_or(false)
            || self.scope.parent_identity(to).ok().as_ref() != Some(&before.parent)
        {
            return Ok(Decision::Hold);
        }
        let reopened = self.scope.open(to)?;
        if !ticket.observed.matches(&reopened) {
            return Ok(Decision::Hold);
        }
        let same = digest(&reopened.file)? == before.hash;
        if !ticket.observed.matches(&self.scope.open(to)?) {
            return Ok(Decision::Hold);
        }
        Ok(if same {
            Decision::Rebind(before.head)
        } else {
            Decision::Continue(before.head)
        })
    }
}

pub struct MoveBefore {
    source: Before,
    destination: PathBuf,
    parent: String,
}

impl Queue {
    pub fn capture_move(&self, from: &Path, to: &Path) -> Result<MoveBefore> {
        let relative = self.scope.approved(to)?.to_str().ok_or("path")?;
        let parent = self.scope.parent_identity(to)?;
        if !crate::scope::eligible(to)
            || crate::registry::format(from) != crate::registry::format(to)
            || !self.scope.confirmed_absent(to, &parent)?
        {
            return Err("ambiguous");
        }
        let tag = mac(&self.path_key, relative.as_bytes());
        if latest(&self.db, &self.cipher, &tag)?.is_some()
            || self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM analysis_jobs WHERE path_key=?)",
                    [tag],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(storage)?
        {
            return Err("occupied");
        }
        Ok(MoveBefore {
            source: self.capture_before(from)?,
            destination: to.to_owned(),
            parent,
        })
    }

    /// Explicit move with evidence of a formerly empty destination. A copy
    /// or a move into an occupied location is never assigned the source head.
    pub fn resolve_move(
        &self,
        before: &MoveBefore,
        ticket: &Ticket,
        events: &[Event],
    ) -> Result<Decision> {
        let Some((from, to)) = paired(events) else {
            return Ok(Decision::Hold);
        };
        self.check_move(before, ticket, from, to)
    }

    /// Independent comparison for backends without paired rename events.
    /// Requires a retained handle and prior proof of an empty destination.
    /// This cannot reconstruct arbitrary moves after the fact.
    pub fn resolve_move_by_handle(&self, before: &MoveBefore, ticket: &Ticket) -> Result<Decision> {
        if before.source.session != self.session
            || ticket.session != self.session
            || ticket.path != before.destination
            || !self
                .scope
                .handle_at(&before.source.opened, &ticket.path)
                .unwrap_or(false)
        {
            return Ok(Decision::Hold);
        }
        let from = self.scope.root().join(&before.source.opened.relative);
        self.check_move(before, ticket, &from, &ticket.path)
    }

    fn check_move(
        &self,
        before: &MoveBefore,
        ticket: &Ticket,
        from: &Path,
        to: &Path,
    ) -> Result<Decision> {
        let source = &before.source;
        if !self.in_window(source, ticket)?
            || ticket.path != before.destination
            || ticket.path != to
            || self.scope.root().join(&source.opened.relative) != from
            || !ticket.observed.same_file(&source.opened)
            || self.scope.parent_identity(to).ok().as_ref() != Some(&before.parent)
            || !self
                .scope
                .confirmed_absent(from, &source.parent)
                .unwrap_or(false)
        {
            return Ok(Decision::Hold);
        }
        let reopened = self.scope.open(to)?;
        if !ticket.observed.matches(&reopened) {
            return Ok(Decision::Hold);
        }
        let same = digest(&reopened.file)? == source.hash;
        if !ticket.observed.matches(&self.scope.open(to)?) {
            return Ok(Decision::Hold);
        }
        Ok(if same {
            Decision::Relocate(source.head)
        } else {
            Decision::Continue(source.head)
        })
    }
}
