use super::*;
use crate::store::contention::{Changes, Wait};
use std::collections::VecDeque;

pub(super) struct Capture {
    wait: Wait,
    pending: VecDeque<(Changes, Vec<Saved>)>,
    prior: Vec<Saved>,
    last: Option<i64>,
    drain: bool,
}
impl Tracker {
    pub(super) fn can_switch(&self) -> Result<()> {
        if self.capture_failed || self.capture_wait.is_some() {
            return Err("storage");
        }
        Ok(())
    }
    // Brief contention takes the normal path. Do not let a longer writer
    // wait hide subsequent complete saves. Keep the existing Tracker and
    // its owner lock; only the store used inside the turn is exchanged.
    pub(super) fn try_capture(&mut self) -> Result<()> {
        if self.capture_wait.is_some()
            || !self.grouping
            || self.staged.is_some()
            || self.lost.load(Ordering::Acquire)
            || self.periodic.is_some()
            || !self.folder_moves.is_empty()
            || self.ledger_path.starts_with(self.scope.root())
            || !self.store.contended(Duration::from_millis(15))?
        {
            return Ok(());
        }
        let mut wait = match Wait::start(&self.store, &self.ledger_path, self.epoch) {
            Ok(w) => w,
            Err("limited" | "schema") => return Ok(()),
            Err(e) => return Err(e),
        };

        std::mem::swap(&mut self.store, &mut wait.work);
        self.capture_wait = Some(Capture {
            wait,
            pending: VecDeque::new(),
            prior: std::mem::take(&mut self.saved),
            last: self.last_insert,
            drain: false,
        });
        Ok(())
    }
    pub(super) fn guarded_read(&self) -> Result<()> {
        if let Some(c) = self.capture_wait.as_ref() {
            c.wait.check(&c.wait.work)?
        }
        Ok(())
    }
    // Any error invalidates the private view, including its in-flight
    // readers. The caller must reopen and reconcile the original ledger.
    pub(super) fn buffered(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<()>,
        flush: bool,
    ) -> Result<()> {
        if self.capture_failed {
            return Err("storage");
        }
        let result = self.buffered_inner(work, flush);
        if result.is_err() && self.capture_wait.is_some() {
            self.capture_wait = None;
            self.capture_failed = true;
            self.lost.store(true, Ordering::Release);
            self.pending = schedule::Pending::default();
        }
        result
    }
    fn buffered_inner(
        &mut self,
        work: impl FnOnce(&mut Self) -> Result<()>,
        flush: bool,
    ) -> Result<()> {
        if let Some(c) = self.capture_wait.as_mut() {
            c.wait.check(&self.store)?;
            if flush || c.drain || !self.store.contended(Duration::ZERO)? {
                self.advance_capture(flush)?;
                if !flush {
                    return Ok(());
                }
            } else {
                std::mem::swap(&mut self.store, &mut c.wait.work);
            }
        }
        let result = work(self);
        let Some(c) = self.capture_wait.as_mut() else {
            return result;
        };
        std::mem::swap(&mut self.store, &mut c.wait.work);
        let saved = std::mem::replace(&mut self.saved, std::mem::take(&mut c.prior));
        self.last_insert = c.last;
        result?;
        if self.lost.load(Ordering::Acquire) || !c.wait.work.owns_epoch(self.epoch)? {
            return Err("stale");
        }
        let changes = c.wait.capture(&self.store)?;
        if !changes.empty() || !saved.is_empty() {
            c.pending.push_back((changes, saved));
        }
        if flush || (self.saved.is_empty() && !self.store.contended(Duration::ZERO)?) {
            self.advance_capture(flush)?;
        }
        Ok(())
    }
    // Deliver only after the original commit succeeds. Preserve separate
    // heads for successive ticks, even for several saves of one file. The
    // final explicit flush publishes all outstanding turns in order.
    fn advance_capture(&mut self, flush: bool) -> Result<()> {
        let c = self.capture_wait.as_mut().ok_or("storage")?;
        c.drain = true;
        let mut parts = vec![];
        let mut delivery = vec![];
        while let Some((change, saved)) = c.pending.pop_front() {
            parts.push(change);
            delivery.extend(saved);
            if !flush && !delivery.is_empty() {
                break;
            }
        }
        if !parts.is_empty() {
            c.wait.apply(&self.store, parts)?;
        }
        if let Some(s) = delivery.last() {
            self.last_insert = Some(s.row);
            c.last = self.last_insert;
        }
        self.saved.extend(delivery);
        if c.pending.is_empty() {
            self.capture_wait = None
        }
        Ok(())
    }
}
