//! The admission check every captured frame passes, on both OSes.
//!
//! A track is admitted for one approval generation from its start. Stopping
//! closes the gate at an instant: a frame stamped at or after it, or arriving
//! at or after it, is refused. Revoking (consent withdrawn, deletion, the
//! window lost) moves the generation, so nothing pending from the old one can
//! be written. A gate never reopens; a new approval builds a new gate.

use super::clock::Us;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

/// Generation `0` never matches a granted approval.
pub const REVOKED: u64 = 0;

/// A track's admitted range and approval, as the pure rule sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Admitted {
    pub start: Us,
    /// `Us::MAX` while the track is recording.
    pub stop: Us,
    pub generation: u64,
}

impl Admitted {
    /// Whether a frame may enter the pipeline when it arrives.
    pub fn admits(&self, generation: u64, frame: Us, arrival: Us) -> bool {
        generation != REVOKED
            && generation == self.generation
            && self.start <= frame
            && frame < self.stop
            && arrival < self.stop
    }

    /// Whether an already admitted frame may still be written: the stop seals
    /// what came before it, while a revoke drops everything pending.
    pub fn keeps(&self, generation: u64, frame: Us) -> bool {
        generation != REVOKED
            && generation == self.generation
            && self.start <= frame
            && frame < self.stop
    }
}

/// The lock-free form shared between a capture callback and the controller.
/// Callbacks check it on arrival and the writer checks it again just before
/// persisting, so an emergency stop is never queued behind full frame queues.
#[derive(Debug)]
pub struct Gate {
    start: Us,
    stop: AtomicI64,
    generation: AtomicU64,
}

impl Gate {
    pub fn open(start: Us, generation: u64) -> Self {
        Self {
            start,
            stop: AtomicI64::new(Us::MAX),
            generation: AtomicU64::new(generation),
        }
    }

    pub fn snapshot(&self) -> Admitted {
        Admitted {
            start: self.start,
            stop: self.stop.load(Ordering::Acquire),
            generation: self.generation.load(Ordering::Acquire),
        }
    }

    pub fn admits(&self, generation: u64, frame: Us, arrival: Us) -> bool {
        self.snapshot().admits(generation, frame, arrival)
    }

    pub fn keeps(&self, generation: u64, frame: Us) -> bool {
        self.snapshot().keeps(generation, frame)
    }

    /// Closes the gate at `at`. An earlier stop wins; a gate never reopens.
    /// Returns the effective stop instant.
    pub fn close(&self, at: Us) -> Us {
        let at = at.max(self.start);
        let previous = self.stop.fetch_min(at, Ordering::AcqRel);
        previous.min(at)
    }

    /// Drops the approval so pending frames are discarded too.
    pub fn revoke(&self, at: Us) {
        self.close(at);
        self.generation.store(REVOKED, Ordering::Release);
    }

    pub fn is_open(&self) -> bool {
        let snapshot = self.snapshot();
        snapshot.stop == Us::MAX && snapshot.generation != REVOKED
    }
}
