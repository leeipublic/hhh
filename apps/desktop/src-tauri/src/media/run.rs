//! One media run inside a work session: its tracks, their gates and gaps.
//!
//! The controller owns a run and is the only writer. Capture callbacks and
//! the storage writer hold the tracks' [`Gate`]s and never the run itself.

use super::clock::{Span, Us};
use super::gate::Gate;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static GENERATIONS: AtomicU64 = AtomicU64::new(1);

/// A fresh approval generation, never reused within the process.
pub fn next_generation() -> u64 {
    GENERATIONS.fetch_add(1, Ordering::Relaxed)
}

/// Why a track has no footage for a while. Playback and timelapse building
/// exclude every gap the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    /// Paused by the user or automatically, screen locked, user switched, sleep.
    Paused,
    /// The window was minimised or stopped sending frames.
    Signal,
    /// Screen-capture permission withdrawn.
    Permission,
    /// The window closed or could no longer be identified.
    Target,
    /// Storage limit reached or a write failed.
    Space,
    /// The encoder or device failed.
    Encoder,
    /// Footage could not be verified on recovery.
    Damaged,
    /// The two clocks disagreed by more than the drift limit.
    Clock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub span: Span,
    pub reason: GapReason,
}

#[derive(Debug)]
pub struct Track {
    pub id: u64,
    pub generation: u64,
    pub gate: Arc<Gate>,
    pub start: Us,
    pub end: Option<Us>,
    pub gaps: Vec<Gap>,
}

impl Track {
    /// The recorded range, open tracks ending at `now`.
    pub fn span(&self, now: Us) -> Option<Span> {
        Span::new(self.start, self.end.unwrap_or(now))
    }

    /// The recorded range minus its gaps.
    pub fn footage(&self, now: Us) -> Vec<Span> {
        let Some(span) = self.span(now) else {
            return Vec::new();
        };
        subtract(span, self.gaps.iter().map(|gap| gap.span))
    }
}

/// Removes every hole from `span`, keeping the pieces in order.
pub fn subtract(span: Span, holes: impl IntoIterator<Item = Span>) -> Vec<Span> {
    let mut holes: Vec<Span> = holes
        .into_iter()
        .filter_map(|hole| hole.intersect(&span))
        .collect();
    holes.sort();
    let mut out = Vec::new();
    let mut cursor = span.start;
    for hole in holes {
        if let Some(piece) = Span::new(cursor, hole.start) {
            out.push(piece);
        }
        cursor = cursor.max(hole.end);
    }
    if let Some(piece) = Span::new(cursor, span.end) {
        out.push(piece);
    }
    out
}

#[derive(Debug, Default)]
pub struct Run {
    pub tracks: Vec<Track>,
    next_track: u64,
    stopped: Option<Us>,
}

impl Run {
    /// Adds a window approved at `at` with a fresh generation. Refused once
    /// the run has stopped: resuming needs a new run and a new approval.
    pub fn add(&mut self, at: Us) -> Option<&Track> {
        if self.stopped.is_some() {
            return None;
        }
        self.next_track += 1;
        let generation = next_generation();
        self.tracks.push(Track {
            id: self.next_track,
            generation,
            gate: Arc::new(Gate::open(at, generation)),
            start: at,
            end: None,
            gaps: Vec::new(),
        });
        self.tracks.last()
    }

    pub fn track(&self, id: u64) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }

    /// Stops one window. The others keep recording.
    pub fn stop_track(&mut self, id: u64, at: Us) -> Option<Us> {
        let track = self.tracks.iter_mut().find(|track| track.id == id)?;
        let at = track.gate.close(at);
        track.end.get_or_insert(at);
        Some(at)
    }

    /// Drops a window's approval: pending frames are discarded too.
    pub fn revoke_track(&mut self, id: u64, at: Us) -> Option<()> {
        let track = self.tracks.iter_mut().find(|track| track.id == id)?;
        track.gate.revoke(at);
        let end = track.gate.snapshot().stop;
        track.end.get_or_insert(end);
        Some(())
    }

    /// Closes every gate first, before any slower settling work, so nothing
    /// is admitted after the stop instant. Used by pause, stop, the tray,
    /// locking, releasing a project and quitting alike.
    pub fn stop_all(&mut self, at: Us) {
        self.stopped.get_or_insert(at);
        for track in &mut self.tracks {
            let at = track.gate.close(at);
            track.end.get_or_insert(at);
        }
    }

    /// Withdraws every approval at once (permission revoked or deletion).
    pub fn revoke_all(&mut self, at: Us) {
        self.stopped.get_or_insert(at);
        for track in &mut self.tracks {
            track.gate.revoke(at);
            let end = track.gate.snapshot().stop;
            track.end.get_or_insert(end);
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    /// Records a gap on one track; it is clipped to the track's range.
    pub fn gap(&mut self, id: u64, span: Span, reason: GapReason) -> Option<()> {
        let track = self.tracks.iter_mut().find(|track| track.id == id)?;
        let limit = Span::new(track.start, track.end.unwrap_or(Us::MAX))?;
        let span = span.intersect(&limit)?;
        track.gaps.push(Gap { span, reason });
        Some(())
    }
}
