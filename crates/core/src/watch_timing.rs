//! Debug-only, monotonic live-save measurements. No per-path history, IPC or disk writes.
use super::{Instant, Path, Tracker};

#[derive(Default)]
pub(super) struct Progress {
    // Unlike the first notice used for the timeline, this one can tell us
    // whether another hint has been handled since a synthetic overwrite.
    pub(super) latest: Option<Instant>,
    pub(super) deferred: bool,
    pub(super) observed: Option<Instant>,
    pub(super) stable: Option<Instant>,
}

pub struct SaveTiming {
    pub id: i64,
    pub received: Instant,
    pub observed: Instant,
    pub stable: Instant,
    pub analyzed: Instant,
    pub committed: Instant,
}

impl Progress {
    pub(super) fn complete(
        &self,
        id: i64,
        received: Instant,
        analyzed: Instant,
    ) -> Option<SaveTiming> {
        Some(SaveTiming {
            id,
            received,
            observed: self.observed?,
            stable: self.stable?,
            analyzed,
            committed: Instant::now(),
        })
    }
}

/// Snapshot at a synthetic overwrite boundary, not proof of an OS event loss.
#[derive(Debug, PartialEq, Eq)]
pub enum SaveStage {
    NoCurrentHint,
    Waiting,
    Checking,
    Reading,
    /// Verified, waiting for the shared commit of its burst.
    Held,
}

impl Tracker {
    pub fn save_stage(&self, path: &Path, since: Instant) -> SaveStage {
        let Some(job) = self.pending.jobs.get(path) else {
            return SaveStage::NoCurrentHint;
        };
        if job.progress.latest.is_none_or(|at| at < since) {
            SaveStage::NoCurrentHint
        } else if job.ready.is_some() {
            SaveStage::Held
        } else if job.worker.is_some() {
            SaveStage::Reading
        } else if job.first.is_some() {
            SaveStage::Checking
        } else {
            SaveStage::Waiting
        }
    }

    /// Elapsed time until the latest handled hint, remaining scheduled wait
    /// and whether an early attempt fell back. No file names or byte content.
    pub fn save_wait(
        &self,
        path: &Path,
        since: Instant,
    ) -> Option<(std::time::Duration, std::time::Duration, bool)> {
        let job = self.pending.jobs.get(path)?;
        Some((
            job.progress.latest?.checked_duration_since(since)?,
            job.due.saturating_duration_since(Instant::now()),
            job.progress.deferred,
        ))
    }

    /// Live versions of the most recent commit, in commit order. Check each id
    /// against the delivered row.
    pub fn take_save_timing(&mut self) -> Option<SaveTiming> {
        (!self.last_timing.is_empty()).then(|| self.last_timing.remove(0))
    }
}
