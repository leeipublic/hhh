//! Local adapter experiment. A verified host binds a short-lived invitation to
//! one execution. No sockets, window metadata or project paths enter this module.
use std::collections::BTreeMap;

mod adapter;
mod projection;
pub mod save;
pub use adapter::{Adapter, Batch, Span, Target};
pub use projection::{Journal, Project, WorkSession};
#[derive(Clone, Copy)]
pub struct Focus {
    pub launch: u128,
    pub generation: u64,
    pub document: Option<u64>,
    pub start: u64,
    pub end: u64,
}
// Sweep one authenticated app interval. None denotes unclassified duration.
// The synthetic caller already checked the document grant; overlap or gaps
// cannot be distributed across two files even within the same project.
pub fn classify(active: Focus, signals: &[Focus]) -> Option<BTreeMap<Option<u64>, u64>> {
    if active.launch == 0
        || active.generation == 0
        || active.end <= active.start
        || signals.len() > 4096
    {
        return None;
    }
    let mut events = vec![];
    for (i, signal) in signals.iter().enumerate() {
        if signal.document == Some(0)
            || signal.launch != active.launch
            || signal.generation != active.generation
            || signal.start >= signal.end
        {
            return None;
        }
        let start = signal.start.max(active.start);
        let end = signal.end.min(active.end);
        if start < end {
            events.push((start, true, i));
            events.push((end, false, i));
        }
    }
    events.sort_unstable();
    let mut current = BTreeMap::new();
    let mut totals = BTreeMap::new();
    let mut last = active.start;
    for (time, begin, i) in events {
        if time > last {
            let document = if current.len() == 1 {
                current.keys().next().copied().flatten()
            } else {
                None
            };
            *totals.entry(document).or_insert(0) += time - last;
        }
        let key = signals[i].document;
        if begin {
            *current.entry(key).or_insert(0usize) += 1;
        } else {
            let count = current.get_mut(&key)?;
            *count -= 1;
            if *count == 0 {
                current.remove(&key);
            }
        }
        last = time;
    }
    if last < active.end {
        *totals.entry(None).or_insert(0) += active.end - last;
    }
    Some(totals)
}

/// Never serialize this capability or the in-memory launch token. Adapter
/// identity must be verified by a trusted local caller before issuing it.
pub struct Consent {
    execution: crate::activity::Execution,
    generation: u64,
    allowed: std::collections::BTreeSet<u64>,
    challenge: Option<([u8; 32], u64, u64)>,
    cursor: u64,
    last_end: u64,
}
impl Consent {
    pub fn issue(
        execution: crate::activity::Execution,
        generation: u64,
        allowed: &[u64],
    ) -> Option<Self> {
        if execution.launch == 0
            || execution.app.0 == [0; 32]
            || generation == 0
            || allowed.is_empty()
            || allowed.len() > 4096
            || allowed.contains(&0)
        {
            return None;
        }
        Some(Self {
            execution,
            generation,
            allowed: allowed.iter().copied().collect(),
            challenge: None,
            cursor: 0,
            last_end: 0,
        })
    }
    pub fn challenge(&mut self, now: u64) -> Option<([u8; 32], u64)> {
        self.challenge = None;
        if self.allowed.is_empty() || now < self.last_end {
            return None;
        }
        let mut token = [0; 32];
        getrandom::fill(&mut token).ok()?;
        self.cursor = self.cursor.checked_add(1)?;
        self.challenge = Some((token, self.cursor, now));
        Some((token, self.cursor))
    }
    pub fn revoke(&mut self) {
        self.allowed.clear();
        self.challenge = None;
    }
    pub fn receive(
        &mut self,
        caller: crate::activity::Execution,
        now: u64,
        proof: ([u8; 32], u64),
        active: crate::activity::Interval,
        signals: &[Focus],
    ) -> Option<BTreeMap<Option<u64>, u64>> {
        self.authenticate(caller, now, proof, active, signals)?;
        let split = classify(
            Focus {
                launch: caller.launch,
                generation: self.generation,
                document: None,
                start: active.start_ms,
                end: active.end_ms,
            },
            signals,
        )?;
        self.last_end = active.end_ms;
        Some(split)
    }

    fn authenticate(
        &mut self,
        caller: crate::activity::Execution,
        now: u64,
        proof: ([u8; 32], u64),
        active: crate::activity::Interval,
        signals: &[Focus],
    ) -> Option<()> {
        let (secret, seq, issued) = self.challenge.take()?;
        if caller != self.execution
            || caller.app != active.app
            || proof != (secret, seq)
            || now.checked_sub(issued)? > 10_000
            || active.start_ms >= active.end_ms
            || active.start_ms < issued
            || active.end_ms > now
            || active.start_ms < self.last_end
            || signals.len() > 4096
            || signals.iter().any(|s| {
                s.launch != caller.launch
                    || s.generation != self.generation
                    || s.end <= s.start
                    || s.start < issued
                    || s.end > now
                    || s.document.is_some_and(|id| !self.allowed.contains(&id))
            })
        {
            return None;
        }
        Some(())
    }
}
