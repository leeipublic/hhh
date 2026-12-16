//! Monotonic, half-open observation intervals. Execution identity is memory only.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Execution {
    pub session: u32,
    pub pid: u32,
    pub start: u128,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Locked,
    Sleep,
    Session,
    Permission,
    Lost,
    Stopped,
    Crash,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Both,
    Foreground,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
    pub from_ms: u64,
    pub to_ms: Option<u64>,
    pub channel: Channel,
    pub reason: Reason,
}
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct Row {
    pub running: Vec<(u64, u64)>,
    pub foreground: Vec<(u64, u64)>,
}
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub apps: BTreeMap<u32, Row>,
    pub gaps: Vec<Gap>,
    pub end: u64,
}
pub enum Event {
    Snapshot(BTreeMap<Execution, u32>, Option<Execution>),
    Launch(Execution, u32),
    Exit(Execution),
    Foreground(Option<Execution>),
    Interrupt(Reason),
    MissingFocus,
}
#[derive(Debug, PartialEq)]
pub enum TimelineError {
    TimeReversed,
    InvalidExecution,
}
#[derive(Default, Clone)]
pub struct Timeline {
    result: Summary,
    live: BTreeMap<Execution, u32>,
    front: Option<Execution>,
    gap: Option<(Channel, Reason)>,
    started: bool,
}
fn extend(v: &mut Vec<(u64, u64)>, a: u64, b: u64) {
    if let Some((_, end)) = v.last_mut()
        && *end == a
    {
        *end = b;
    } else {
        v.push((a, b));
    }
}
impl Timeline {
    /// Confirmed intervals only. Does not extend the current frame to wall time.
    pub fn confirmed(&self) -> &Summary {
        &self.result
    }
    fn advance(&mut self, end: u64) -> Result<(), TimelineError> {
        let a = self.result.end;
        if end < a {
            self.interrupt(Reason::Lost);
            return Err(TimelineError::TimeReversed);
        }
        if end == a {
            return Ok(());
        }
        if !self.started {
            self.interrupt(Reason::Lost)
        }
        if let Some((channel, reason)) = self.gap {
            if let Some(last) = self.result.gaps.last_mut()
                && last.channel == channel
                && last.reason == reason
                && last.to_ms == Some(a)
            {
                last.to_ms = Some(end)
            } else {
                self.result.gaps.push(Gap {
                    from_ms: a,
                    to_ms: Some(end),
                    channel,
                    reason,
                });
            }
        }
        let active = self.front.and_then(|k| self.live.get(&k));
        for id in self.live.values().copied().collect::<BTreeSet<_>>() {
            let row = self.result.apps.entry(id).or_default();
            extend(&mut row.running, a, end);
            if Some(&id) == active {
                extend(&mut row.foreground, a, end);
            }
        }
        self.result.end = end;
        Ok(())
    }
    fn interrupt(&mut self, r: Reason) {
        self.live.clear();
        self.front = None;
        self.gap = Some((Channel::Both, r));
    }
    fn focus(&mut self, f: Option<Execution>) {
        self.front = f.filter(|key| self.live.contains_key(key));
        self.gap = (self.front != f).then_some((Channel::Foreground, Reason::Lost));
    }
    /// A fresh snapshot is the only way to resume after a full interruption.
    pub fn apply(&mut self, at_ms: u64, event: Event) -> Result<(), TimelineError> {
        self.advance(at_ms)?;
        self.started = true;
        match event {
            Event::Snapshot(apps, f) => {
                self.live = apps;
                self.focus(f);
            }
            Event::Interrupt(r) => self.interrupt(r),
            _ if matches!(self.gap, Some((Channel::Both, _))) => {}
            Event::Launch(key, id) => {
                if self.live.iter().any(|(k, v)| {
                    k.pid == key.pid && k.session == key.session && (*k != key || *v != id)
                }) {
                    self.interrupt(Reason::Lost);
                    return Err(TimelineError::InvalidExecution);
                }
                self.live.insert(key, id);
            }
            Event::Exit(key) => {
                self.live.remove(&key);
                if self.front == Some(key) {
                    self.front = None;
                }
            }
            Event::Foreground(f) => self.focus(f),
            Event::MissingFocus => {
                self.front = None;
                self.gap = Some((Channel::Foreground, Reason::Lost));
            }
        }
        Ok(())
    }
    pub fn finish(mut self, end_ms: u64) -> Result<Summary, TimelineError> {
        self.advance(end_ms)?;
        Ok(self.result)
    }
}
