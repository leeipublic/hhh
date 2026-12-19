//! One time axis for a work session's runs.
//!
//! Each media run takes a monotonic origin and the wall-clock time at that
//! origin as one pair. Inside a run every instant is an integer count of
//! microseconds from that origin, and every range is half-open
//! `[start, end)`. Device clocks (ScreenCaptureKit host time, Windows QPC)
//! are converted through an anchor taken when their own observation began,
//! never by aligning a window's first frame with zero.

/// Microseconds on a run's time axis.
pub type Us = i64;

/// The drift above which automatic exact linking is held back.
pub const DRIFT_LIMIT_US: Us = 100_000;

/// Readable test and fixture times are whole milliseconds.
pub fn ms(ms: i64) -> Us {
    ms * 1_000
}

/// A half-open range `[start, end)` on a run's axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub start: Us,
    pub end: Us,
}

impl Span {
    /// Returns `None` for an empty or reversed range.
    pub fn new(start: Us, end: Us) -> Option<Self> {
        (start < end).then_some(Self { start, end })
    }

    pub fn contains(&self, at: Us) -> bool {
        self.start <= at && at < self.end
    }

    pub fn len(&self) -> Us {
        self.end - self.start
    }

    pub fn intersect(&self, other: &Span) -> Option<Span> {
        Span::new(self.start.max(other.start), self.end.min(other.end))
    }
}

/// Converts a device's own clock into the run's axis:
/// `run_us = anchor_us + round((tick - source_anchor) * 1e6 / ticks_per_second)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceClock {
    anchor_us: Us,
    source_anchor: i64,
    ticks_per_second: i64,
}

impl SourceClock {
    pub fn new(anchor_us: Us, source_anchor: i64, ticks_per_second: i64) -> Option<Self> {
        (ticks_per_second > 0).then_some(Self {
            anchor_us,
            source_anchor,
            ticks_per_second,
        })
    }

    /// Rejects a tick from before the anchor (the device clock went back or
    /// the frame predates this observation) and any result out of range.
    pub fn run_us(self, tick: i64) -> Option<Us> {
        let delta = i128::from(tick) - i128::from(self.source_anchor);
        if delta < 0 {
            return None;
        }
        let tps = i128::from(self.ticks_per_second);
        // Half away from zero; delta is never negative here.
        let offset = (delta * 1_000_000 + tps / 2) / tps;
        i64::try_from(i128::from(self.anchor_us) + offset).ok()
    }
}

/// A run's monotonic origin with the wall-clock time taken at the same moment.
#[derive(Clone, Copy, Debug)]
pub struct RunClock {
    origin: std::time::Instant,
    origin_utc_ms: i64,
}

impl RunClock {
    pub fn start(origin_utc_ms: i64) -> Self {
        Self {
            origin: std::time::Instant::now(),
            origin_utc_ms,
        }
    }

    pub fn origin_utc_ms(&self) -> i64 {
        self.origin_utc_ms
    }

    /// Microseconds since the origin on the monotonic clock.
    pub fn now_us(&self) -> Us {
        self.at(std::time::Instant::now())
    }

    /// Converts a monotonic instant; instants before the origin clamp to it.
    pub fn at(&self, instant: std::time::Instant) -> Us {
        i64::try_from(instant.saturating_duration_since(self.origin).as_micros()).unwrap_or(Us::MAX)
    }

    /// Converts a monotonic instant taken on or after the origin; an
    /// earlier instant has no place on this run's axis.
    pub fn since(&self, instant: std::time::Instant) -> Option<Us> {
        instant
            .checked_duration_since(self.origin)
            .and_then(|d| i64::try_from(d.as_micros()).ok())
    }

    /// Whether the wall clock has moved away from the monotonic clock by more
    /// than the limit (sleep, a clock reset, or a jump), so the run's range
    /// should close and exact linking pause until a new run re-anchors.
    pub fn drifted(&self, now_utc_ms: i64) -> bool {
        drift_exceeds(
            self.origin_utc_ms,
            self.now_us(),
            now_utc_ms,
            DRIFT_LIMIT_US,
        )
    }
}

/// Pure form of [`RunClock::drifted`].
pub fn drift_exceeds(origin_utc_ms: i64, elapsed_us: Us, now_utc_ms: i64, limit_us: Us) -> bool {
    let expected = i128::from(origin_utc_ms) * 1_000 + i128::from(elapsed_us);
    let actual = i128::from(now_utc_ms) * 1_000;
    (actual - expected).abs() > i128::from(limit_us)
}
