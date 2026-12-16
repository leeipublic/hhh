//! Opt-in local experiment. The trusted host authenticates the caller and
//! maps short-lived document handles to identities, never names or paths.
use super::{Consent, Focus};
use crate::activity::{Activity, AppId, Execution, Interval, daily_totals};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Target {
    pub project: [u8; 16],
    pub logical_file: Option<[u8; 16]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub target: Target,
    pub session: [u8; 16],
    pub origin: [u8; 16],
    pub app: AppId,
    pub day: i64,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Only authenticated intersections can become a checkpoint. The uncovered
/// duration is available for diagnostics but never written to a project.
pub struct Batch {
    permit: Arc<()>,
    pub(super) origin: [u8; 16],
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) spans: Vec<Span>,
}
impl Batch {
    pub fn totals(&self) -> BTreeMap<Option<Target>, u64> {
        let mut totals = BTreeMap::new();
        let mut remaining = self.end - self.start;
        for s in &self.spans {
            let duration = s.end_ms - s.start_ms;
            *totals.entry(Some(s.target)).or_default() += duration;
            remaining -= duration;
        }
        if remaining > 0 {
            totals.insert(None, remaining);
        }
        totals
    }
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }
}

pub struct Adapter {
    epoch: Arc<()>,
    permit: Arc<()>,
    grant: Consent,
    origin: [u8; 16],
    targets: BTreeMap<u64, Target>,
    tail: Option<Span>,
    latest: u64,
}
impl Adapter {
    /// Separate document consent, valid only until interruption. The host
    /// must revoke on project pause, scope change, adapter loss or Save As.
    pub fn grant(
        clock: &Activity,
        execution: Execution,
        generation: u64,
        origin: [u8; 16],
        targets: &[(u64, Target)],
    ) -> Option<Self> {
        if !clock.enabled(execution)
            || origin == [0; 16]
            || targets.len() > 4096
            || targets
                .iter()
                .any(|(_, t)| t.project == [0; 16] || t.logical_file == Some([0; 16]))
        {
            return None;
        }
        let grant = Consent::issue(
            execution,
            generation,
            &targets.iter().map(|t| t.0).collect::<Vec<_>>(),
        )?;
        let bindings: BTreeMap<_, _> = targets.iter().copied().collect();
        if bindings.len() != targets.len() {
            return None;
        }
        Some(Self {
            epoch: clock.epoch.clone(),
            permit: Arc::new(()),
            grant,
            origin,
            targets: bindings,
            tail: None,
            latest: 0,
        })
    }
    pub fn challenge(&mut self, now_ms: u64) -> Option<([u8; 32], u64)> {
        if now_ms < self.latest {
            self.revoke();
            return None;
        }
        if self.grant.challenge.is_some() {
            self.tail = None;
        }
        self.latest = now_ms;
        self.grant.challenge(now_ms)
    }
    pub fn revoke(&mut self) {
        self.grant.revoke();
        self.targets.clear();
        self.tail = None;
    }

    pub(super) fn permits(&self, clock: &Activity, batch: &Batch) -> bool {
        !self.grant.allowed.is_empty()
            && Arc::ptr_eq(&self.permit, &batch.permit)
            && Arc::ptr_eq(&self.epoch, &clock.epoch)
            && clock.enabled(self.grant.execution)
    }

    /// The interval is from the local clock. It must never come from IPC.
    #[allow(clippy::too_many_arguments)]
    pub fn receive(
        &mut self,
        clock: &Activity,
        caller: Execution,
        generation: u64,
        now_ms: u64,
        proof: ([u8; 32], u64),
        active: Interval,
        signals: &[Focus],
    ) -> Option<Batch> {
        if !clock.certifies(caller, generation, active)
            || !Arc::ptr_eq(&self.epoch, &clock.epoch)
            || generation != self.grant.generation
            || now_ms < self.latest
            || self
                .grant
                .authenticate(caller, now_ms, proof, active, signals)
                .is_none()
            || daily_totals(&[active], caller.app).is_empty()
        {
            self.revoke();
            return None;
        }
        self.latest = now_ms;
        self.grant.last_end = active.end_ms;
        let mut batch = Batch {
            permit: self.permit.clone(),
            origin: self.origin,
            start: active.start_ms,
            end: active.end_ms,
            spans: vec![],
        };
        let mut tail = self.tail.take();
        for (day, part) in active.split_midnight() {
            for (start, end, target) in split(part, signals, &self.targets) {
                let Some(target) = target else {
                    tail = None;
                    continue;
                };
                let session = match tail {
                    Some(previous) if previous.target == target && previous.end_ms == start => {
                        previous.session
                    }
                    _ => {
                        let mut id = [0; 16];
                        getrandom::fill(&mut id).ok()?;
                        id
                    }
                };
                let span = Span {
                    target,
                    session,
                    origin: self.origin,
                    app: caller.app,
                    day,
                    start_ms: start,
                    end_ms: end,
                };
                batch.spans.push(span);
                tail = Some(span);
            }
        }
        self.tail = tail;
        Some(batch)
    }
}

// Sweep interval boundaries. Distinct documents in one project classify
// only that project. A gap, unknown tab or cross-project overlap gets none.
fn split(
    active: Interval,
    signals: &[Focus],
    targets: &BTreeMap<u64, Target>,
) -> Vec<(u64, u64, Option<Target>)> {
    let mut events = Vec::with_capacity(signals.len() * 2);
    for s in signals {
        let a = active.start_ms.max(s.start);
        let b = active.end_ms.min(s.end);
        if a < b {
            events.push((a, true, s.document));
            events.push((b, false, s.document));
        }
    }
    events.sort_unstable();
    let mut projects = BTreeMap::<[u8; 16], usize>::new();
    let mut docs = BTreeMap::<Option<u64>, usize>::new();
    let mut last = active.start_ms;
    let mut out = vec![];
    for (time, begin, doc) in events {
        if time > last {
            let target = if projects.len() != 1 || docs.contains_key(&None) {
                None
            } else if docs.len() == 1 {
                docs.keys().next().copied().flatten().map(|id| targets[&id])
            } else {
                Some(Target {
                    project: *projects.keys().next().unwrap(),
                    logical_file: None,
                })
            };
            out.push((last, time, target));
        }
        adjust(&mut docs, doc, begin);
        if let Some(id) = doc {
            adjust(&mut projects, targets[&id].project, begin);
        }
        last = time;
    }
    if last < active.end_ms {
        out.push((last, active.end_ms, None));
    }
    out
}
fn adjust<T: Ord + Copy>(counts: &mut BTreeMap<T, usize>, key: T, begin: bool) {
    if begin {
        *counts.entry(key).or_default() += 1;
    } else {
        let count = counts.get_mut(&key).unwrap();
        *count -= 1;
        if *count == 0 {
            counts.remove(&key);
        }
    }
}
