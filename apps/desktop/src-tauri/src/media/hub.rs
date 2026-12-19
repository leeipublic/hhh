//! The media side of the tracking thread: cheap bookkeeping only.
//!
//! `Projects` owns one hub. It records which saves belong to which work
//! session and closes window gates when a session stops. Capture, storage
//! and rendering run on their own threads and never on the tracking thread.

use super::run::GapReason;
use super::timeline::MarkerSource;
use std::time::Instant;

/// A save committed into a running work session, with the instant its
/// change was first observed when the tracker still had it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub project: String,
    pub session: String,
    pub row: i64,
    pub received: Option<Instant>,
    /// The tracker's admission ticket for this save generation.
    pub generation: Option<i64>,
    pub source: MarkerSource,
}

#[derive(Default)]
pub struct Hub {
    saved: Vec<Saved>,
    /// The media service, when this build records windows. Without it the
    /// hub only keeps the saves, as in tests.
    link: Option<super::service::Link>,
}

impl Hub {
    pub fn linked(link: Option<super::service::Link>) -> Self {
        Self {
            saved: Vec::new(),
            link,
        }
    }

    /// The project's block count, read with the session check so a start
    /// checked before a stop is refused.
    pub fn epoch(&self, project: &str) -> u64 {
        self.link.as_ref().map_or(0, |link| link.epoch(project))
    }
}

impl Hub {
    /// Called once a save is part of the session's stored rows.
    pub fn saved(&mut self, saved: Saved) {
        // Bounded: only the most recent saves wait for a media run to claim them.
        if let Some(link) = &self.link {
            // Dropped when the writer is busy; the save itself is stored.
            link.saved(saved.clone());
        }
        if self.saved.len() >= 4096 {
            self.saved.remove(0);
        }
        self.saved.push(saved);
    }

    /// Closes every window gate of a project before any slower work, then
    /// asks the writer to seal the run. Idempotent and never fails: media
    /// trouble must not stop file recording.
    pub fn block(&mut self, project: &str, reason: GapReason) {
        if let Some(link) = &self.link {
            link.block(project, reason);
        }
    }

    /// Saves recorded so far, oldest first.
    pub fn saves(&self) -> &[Saved] {
        &self.saved
    }
}
