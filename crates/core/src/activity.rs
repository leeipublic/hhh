//! App-only local estimates. No window titles, document identities, file
//! observations or publishing state enter the clock. Only opted-in AppIds
//! are serializable, for the host's protected user-local settings.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const SAMPLE_MS: u64 = 5_000;
const MAX_GAP_MS: u64 = 10_000;
const MAX_IDLE_MS: u64 = 300_000;
const DAY_MS: i64 = 86_400_000;

/// Opaque digest of a verified executable or bundle identity, never a display
/// name, filename or PID. The all-zero sentinel represents missing identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct AppId(pub [u8; 32]);

/// The host combines process identity and creation time into a nonzero token.
/// Windows of the same launch use the same token. A PID alone is insufficient.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Execution {
    pub app: AppId,
    pub launch: u128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Session {
    /// Continuity generation, advanced after lock, sleep or session changes,
    /// including events that begin and end between consecutive samples.
    Active(u64),
    Locked,
    Sleeping,
    Unknown,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub frontmost: Option<Execution>,
    pub session: Session,
    pub monotonic_ms: u64,
    pub idle_ms: Option<u64>,
    /// Unix milliseconds plus the local UTC offset at this sample.
    pub local_ms: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    pub app: AppId,
    pub start_ms: u64,
    pub end_ms: u64,
    local_start_ms: i64,
    local_end_ms: i64,
}

impl Interval {
    /// Split a short sample into half-open slices indexed by local day since
    /// 1970-01-01. Keep monotonic milliseconds through the split and union.
    pub fn split_midnight(self) -> Vec<(i64, Self)> {
        let day = self.local_start_ms.div_euclid(DAY_MS);
        let next = self.local_end_ms.div_euclid(DAY_MS);
        if day == next || self.local_end_ms.rem_euclid(DAY_MS) == 0 {
            return vec![(day, self)];
        }
        let left = DAY_MS - self.local_start_ms.rem_euclid(DAY_MS);
        let cut = self.start_ms.saturating_add(left as u64);
        if cut >= self.end_ms {
            return vec![(day, self)];
        }
        let midnight = self.local_start_ms + left;
        vec![
            (
                day,
                Self {
                    end_ms: cut,
                    local_end_ms: midnight,
                    ..self
                },
            ),
            (
                next,
                Self {
                    start_ms: cut,
                    local_start_ms: midnight,
                    ..self
                },
            ),
        ]
    }
}

/// Whole seconds across overlapping intervals on the same monotonic clock.
/// Aggregate before rounding, including when more than one app was selected.
pub fn union(intervals: &[Interval]) -> u64 {
    let mut spans: Vec<_> = intervals.iter().map(|i| (i.start_ms, i.end_ms)).collect();
    spans.sort_unstable();
    let mut until = 0;
    let mut total = 0;
    for (start, end) in spans {
        total += end.saturating_sub(until.max(start));
        until = until.max(end);
    }
    total / 1_000
}

#[derive(Default)]
pub struct Activity {
    live: BTreeSet<Execution>,
    once: BTreeSet<Execution>,
    remembered: BTreeSet<AppId>,
    previous: Option<Sample>,
    // Runtime-only proof. A serialized interval must not confer document access.
    latest: Option<(Execution, u64, Interval)>,
    // A new consent boundary cannot revive an adapter issued before it.
    pub(crate) epoch: std::sync::Arc<()>,
}

impl Activity {
    /// Never restore the prior execution list, temporary grants or last sample.
    pub fn restore(ids: impl IntoIterator<Item = AppId>) -> Self {
        Self {
            remembered: ids.into_iter().filter(|id| id.0 != [0; 32]).collect(),
            ..Self::default()
        }
    }

    pub fn persistent(&self) -> Vec<AppId> {
        self.remembered.iter().copied().collect()
    }

    /// Refresh from the verified current-session process list. Pass an empty
    /// list when enumeration fails, so one-run grants cannot silently transfer.
    pub fn running(&mut self, executions: impl IntoIterator<Item = Execution>) {
        self.live = executions
            .into_iter()
            .filter(|e| e.launch != 0 && e.app.0 != [0; 32])
            .collect();
        if self.once.iter().any(|e| !self.live.contains(e)) {
            self.interrupt();
        }
        self.once.retain(|e| self.live.contains(e));
        if let Some(e) = self.previous.and_then(|s| s.frontmost)
            && !self.live.contains(&e)
        {
            self.interrupt();
        }
    }

    pub fn apps(&self) -> BTreeSet<AppId> {
        self.live.iter().map(|e| e.app).collect()
    }

    pub fn enabled(&self, execution: Execution) -> bool {
        self.live.contains(&execution)
            && (self.once.contains(&execution) || self.remembered.contains(&execution.app))
    }

    /// Requests referring to a stale launch cannot authorize a replacement.
    pub fn grant(&mut self, execution: Execution, remember: bool) -> bool {
        if !self.live.contains(&execution) {
            return false;
        }
        self.revoke(execution.app);
        if remember {
            self.remembered.insert(execution.app);
        } else {
            self.once.insert(execution);
        }
        true
    }

    pub fn revoke(&mut self, app: AppId) {
        self.once.retain(|e| e.app != app);
        self.remembered.remove(&app);
        self.epoch = std::sync::Arc::new(());
        if self
            .previous
            .and_then(|s| s.frontmost)
            .is_some_and(|e| e.app == app)
        {
            self.interrupt();
        }
    }

    /// Report foreground transitions and missing continuity signals immediately.
    pub fn interrupt(&mut self) {
        self.previous = None;
        self.latest = None;
        self.epoch = std::sync::Arc::new(());
    }

    pub fn certifies(&self, execution: Execution, generation: u64, span: Interval) -> bool {
        self.enabled(execution) && self.latest == Some((execution, generation, span))
    }

    /// Both endpoints must independently qualify. Unknown signals break the
    /// chain. The host must disable timing entirely on unverified OS adapters.
    pub fn sample(&mut self, now: Sample) -> Option<Interval> {
        let anchored = self.previous.is_some();
        let result = self.advance(now);
        if anchored && result.is_none() {
            self.epoch = std::sync::Arc::new(());
        }
        result
    }

    fn advance(&mut self, now: Sample) -> Option<Interval> {
        self.latest = None;
        let previous = self.previous.take();
        let app = now.frontmost?;
        let idle = now.idle_ms?;
        let Session::Active(generation) = now.session else {
            return None;
        };
        if !self.enabled(app) || idle > MAX_IDLE_MS {
            return None;
        }
        let Some(old) = previous else {
            self.previous = Some(now);
            return None;
        };
        if old.session != now.session || old.frontmost != now.frontmost {
            self.previous = Some(now);
            return None;
        }
        let elapsed = now.monotonic_ms.checked_sub(old.monotonic_ms)?;
        let wall = u64::try_from(now.local_ms.checked_sub(old.local_ms)?).ok()?;
        // Input ticks may predate the host's monotonic origin. Compare their
        // difference without subtracting an idle duration from an unsigned tick.
        if elapsed == 0
            || wall == 0
            || elapsed.abs_diff(wall) > 1_000
            || idle > old.idle_ms?.saturating_add(elapsed)
        {
            return None;
        }
        self.previous = Some(now);
        let interval = (elapsed <= MAX_GAP_MS
            && old.idle_ms?.saturating_add(elapsed) <= MAX_IDLE_MS)
            .then_some(Interval {
                app: app.app,
                start_ms: old.monotonic_ms,
                end_ms: now.monotonic_ms,
                local_start_ms: old.local_ms,
                local_end_ms: now.local_ms,
            })?;
        self.latest = Some((app, generation, interval));
        Some(interval)
    }
}

/// Per-app local seconds from a single boot and consent epoch. The caller
/// supplies validated intervals. Unknown days have no entry.
pub fn daily_totals(intervals: &[Interval], app: AppId) -> std::collections::BTreeMap<i64, u64> {
    let mut by_day = std::collections::BTreeMap::<i64, Vec<Interval>>::new();
    for i in intervals.iter().filter(|i| i.app == app) {
        // Do not distribute time across midnight when the clocks disagree.
        if i.local_start_ms.div_euclid(DAY_MS) != i.local_end_ms.div_euclid(DAY_MS)
            && i.local_start_ms.abs_diff(i.local_end_ms) != i.end_ms - i.start_ms
        {
            continue;
        }
        for (day, part) in i.split_midnight() {
            by_day.entry(day).or_default().push(part);
        }
    }
    by_day
        .into_iter()
        .map(|(day, parts)| (day, union(&parts)))
        .collect()
}
