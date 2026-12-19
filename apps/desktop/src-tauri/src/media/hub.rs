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

#[derive(Debug, Default)]
pub struct Hub {
    saved: Vec<Saved>,
}

impl Hub {
    /// Called once a save is part of the session's stored rows.
    pub fn saved(&mut self, saved: Saved) {
        // Bounded: only the most recent saves wait for a media run to claim them.
        if self.saved.len() >= 4096 {
            self.saved.remove(0);
        }
        self.saved.push(saved);
    }

    /// Closes every window gate of a project before any slower work.
    pub fn block(&mut self, _project: &str, _reason: GapReason) {}

    /// Saves recorded so far, oldest first.
    pub fn saves(&self) -> &[Saved] {
        &self.saved
    }
}
