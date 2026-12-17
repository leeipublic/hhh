//! Only the detailed analyzer may promote a supported path. Its worker and
//! channel are owned by a single tracker epoch. FIFO preserves revision order.
use super::*;
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Baseline,
    Update,
    Add,
    Remove,
    Detailed,
    Recover,
}
impl Tracker {
    pub(super) fn repair(
        &self,
        path: &Path,
        job: &Job,
        file: &crate::scope::Opened,
    ) -> Option<crate::store::catalog::Repair> {
        let before = *self.skipped.get(path)?;
        if self.staged.is_some()
            || job.source != Source::Live
            || !self
                .index
                .as_ref()?
                .accepts_repair(Path::new(&file.relative))
        {
            return None;
        }
        Some(crate::store::catalog::Repair {
            session: self.session.clone()?,
            epoch: self.epoch,
            ticket: job.intent,
            before,
            after: file.size,
            path: file.relative.clone(),
            at: std::time::UNIX_EPOCH.elapsed().ok()?.as_millis() as u64,
        })
    }
    pub(super) fn fallback(&self, path: &Path, action: Action, stamp: Option<crate::scope::Stamp>) {
        if let Some(index) = &self.index {
            index.fallback(path, action, stamp, &self.lost)
        }
    }
}
