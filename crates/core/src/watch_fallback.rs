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
    pub(super) fn fallback(&self, path: &Path, action: Action, stamp: Option<crate::scope::Stamp>) {
        if let Some(index) = &self.index {
            index.fallback(path, action, stamp, &self.lost)
        }
    }
}
