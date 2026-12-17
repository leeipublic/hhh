use super::store::{Record, Store};
#[cfg(target_os = "macos")]
use crate::macos::app_observer as native;
#[cfg(windows)]
use crate::windows::app_observer as native;
use hhh_core::app_session::{Event, Execution, Reason, Timeline};
use std::{collections::BTreeMap, time::Instant};
#[cfg(not(any(windows, target_os = "macos")))]
mod native {
    pub const SCOPE: &str = "unsupported";
    pub struct Observer;
    impl Observer {
        pub fn start() -> Option<Self> {
            None
        }
        pub fn changed(&mut self) -> u32 {
            0
        }
        pub fn snapshot(&mut self) -> super::Sample {
            Err(super::Reason::Permission)
        }
    }
}
#[derive(Clone, PartialEq)]
pub struct Frame {
    pub apps: BTreeMap<Execution, String>,
    pub front: Option<Execution>,
}
pub type Sample = Result<Frame, Reason>;
pub struct Capture {
    id: String,
    origin: Instant,
    #[cfg(target_os = "macos")]
    continuous: Option<u64>,
    seq: u32,
    checkpoint: u64,
    keys: BTreeMap<Execution, u32>,
    record: Record,
    catalog: super::catalog::Catalog,
    clock: Timeline,
    previous: Option<Frame>,
    last: u64,
    stopped: bool,
    good: Option<u64>,
    event: Option<(u64, &'static str)>,
    interruption: Option<Reason>,
}
fn credited_input(delta: u64, idle: Option<u64>, stable: bool) -> u64 {
    if stable && delta <= 1500 && idle.is_some_and(|ms| ms < 5000) {
        delta
    } else {
        0
    }
}
impl Capture {
    pub fn new(project: &str, scope: &str) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            origin: Instant::now(),
            #[cfg(target_os = "macos")]
            continuous: (scope == native::SCOPE).then(crate::macos::console::continuous_ms),
            seq: 0,
            checkpoint: 0,
            keys: Default::default(),
            catalog: super::catalog::Catalog::bundled(),
            record: Record {
                started_at: Some(crate::now_ms()),
                revision: super::catalog::Catalog::bundled().revision,
                project: project.into(),
                scope: scope.into(),
                ..Default::default()
            },
            clock: Default::default(),
            previous: None,
            last: 0,
            stopped: false,
            good: None,
            event: None,
            interruption: None,
        }
    }
    fn elapsed(&self) -> u64 {
        #[cfg(target_os = "macos")]
        if let Some(start) = self.continuous {
            return crate::macos::console::continuous_ms().saturating_sub(start);
        }
        self.origin.elapsed().as_millis() as u64
    }
    pub fn observe(&mut self, ms: u64, frame: Sample, signaled: bool) {
        if self.stopped {
            return;
        }
        let conflict = self
            .previous
            .as_ref()
            .is_some_and(|prev| frame.as_ref().is_ok_and(|f| f != prev) && !signaled);
        if let Err(reason) = &frame
            && self.previous.is_some()
        {
            // No time from the previous confirmed sample to an uncertain
            // boundary may be credited to the last frontmost application.
            let _ = self.clock.apply(self.last, Event::Interrupt(*reason));
        } else if conflict || ms.saturating_sub(self.last) > 10000 || ms < self.last {
            let _ = self.clock.apply(self.last, Event::Interrupt(Reason::Lost));
        }
        if ms < self.last {
            return;
        }
        if self.record.scope != "test"
            && ms > self.last
            && ms - self.last <= 1500
            && !signaled
            && let Ok(f) = &frame
            && self.previous.as_ref() == Some(f)
            && let Some(front) = f.front.and_then(|key| self.keys.get(&key))
            && let Some(idle) = crate::journal::idle()
        {
            let active = self.record.active.get_or_insert_default();
            let v = active.entry(*front).or_default();
            *v += credited_input(ms - self.last, Some(idle), true);
        }
        self.last = ms;
        match frame {
            Err(reason) => {
                self.interruption = Some(reason);
                self.previous = None;
                let _ = self.clock.apply(ms, Event::Interrupt(reason));
            }
            Ok(frame) => {
                self.interruption = None;
                if self.previous.as_ref() != Some(&frame) {
                    let kind = match &self.previous {
                        None if self.good.is_none() => "start",
                        None => "resume",
                        Some(old) if old.front != frame.front => "focus",
                        Some(_) => "apps",
                    };
                    self.event = Some((ms, kind));
                }
                self.good = Some(ms);
                let mut ids = BTreeMap::new();
                for (&key, name) in &frame.apps {
                    let next = self.keys.len() as u32 + 1;
                    let id = if let Some(&id) = self.keys.get(&key) {
                        id
                    } else {
                        let identity = if self.record.scope == "test" {
                            None
                        } else {
                            self.catalog.identify(key)
                        };
                        let product = self.catalog.classify(identity.as_deref(), name);
                        let id = self
                            .record
                            .products
                            .iter()
                            .find(|(_, p)| {
                                product.product.is_some() && p.product == product.product
                            })
                            .map_or(next, |(&id, _)| id);
                        if self.record.scope != "test"
                            && let Some(icon) = crate::native_icons::identity(key)
                        {
                            self.record.icons.insert(id, icon);
                        }
                        self.record.products.insert(id, product);
                        self.keys.insert(key, id);
                        id
                    };
                    ids.insert(key, id);
                }
                let _ = self.clock.apply(ms, Event::Snapshot(ids, frame.front));
                if frame.front.is_none() {
                    let _ = self.clock.apply(ms, Event::MissingFocus);
                }
                self.previous = Some(frame);
            }
        }
    }
    pub fn stop(&mut self, ms: u64) {
        if !self.stopped {
            if ms.saturating_sub(self.last) > 10000 {
                let _ = self.clock.apply(self.last, Event::Interrupt(Reason::Lost));
            }
            let _ = self
                .clock
                .apply(ms.max(self.last), Event::Interrupt(Reason::Stopped));
            self.last = ms.max(self.last);
            self.stopped = true;
        }
    }
    fn live_view(&self, details: bool) -> serde_json::Value {
        use serde_json::json;
        let now = self.elapsed();
        let frame = self.previous.as_ref();
        let front = frame
            .and_then(|f| f.front)
            .and_then(|key| self.keys.get(&key));
        let summary = self.clock.confirmed();
        let mut view = json!({"id":self.id,"startedAt":self.record.started_at,"end":summary.end,"lastGood":self.good,
            "age":self.good.map(|t|now.saturating_sub(t)), "stopped":self.stopped,
            "reason":self.interruption,"count":self.record.products.len(),"event":self.event});
        if !details {
            return view;
        }
        let total = |v: &[(u64, u64)]| v.iter().map(|(a, b)| b - a).sum::<u64>();
        let gaps = &summary.gaps;
        view["gaps"] = json!(gaps.iter().rev().take(10).collect::<Vec<_>>());
        view["gapCount"] = json!(gaps.len());
        view["apps"]=json!(self.record.products.iter().map(|(&id,p)|{
            let row=summary.apps.get(&id);
            let running=row.filter(|r|!r.running.is_empty()).map(|r|total(&r.running));
            let foreground=row.and_then(|r|{
                if running.is_none() || (r.foreground.is_empty() && gaps.iter().any(|g|g.channel==hhh_core::app_session::Channel::Foreground && r.running.iter().any(|(a,b)|*a<g.to_ms.unwrap_or(u64::MAX) && *b>g.from_ms))){None}
                else{Some(total(&r.foreground))}
            });
            json!({"id":id,"iconKey":self.record.icons.get(&id).and_then(|v|crate::native_icons::local_key(v)),"name":super::projection::safe_name(&p.name,id),"running":running,"foreground":foreground,"active":self.record.active.as_ref().and_then(|m|m.get(&id)),
                "front":!self.stopped && front==Some(&id),
                "open":!self.stopped && frame.is_some_and(|f|f.apps.keys().any(|k|self.keys.get(k)==Some(&id)))})
        }).collect::<Vec<_>>());
        view
    }
    pub fn snapshot(&self, ms: u64) -> Record {
        let mut r = self.record.clone();
        let mut clock = self.clock.clone();
        if !self.stopped && ms.saturating_sub(self.last) > 10000 {
            let _ = clock.apply(self.last, Event::Interrupt(Reason::Lost));
        }
        r.summary = clock
            .finish(ms.max(self.last))
            .expect("bounded by last observation");
        r
    }
    fn save(&mut self, store: &mut Store, ms: u64, seal: bool) -> crate::Result<()> {
        let r = self.snapshot(ms);
        store.append(&self.id, self.seq + 1, &r)?;
        self.seq += 1;
        self.checkpoint = ms;
        if seal {
            store.seal(&self.id)?;
        }
        Ok(())
    }
}
// An activation can arrive in the middle of reading NSWorkspace.
// Retry once right away, retaining a gap back to the last reliable frame.
// A lock/sleep/error must always win over the retry.
fn stable_sample(mut read: impl FnMut() -> (Sample, u32), changes: u32) -> (Sample, u32) {
    let (frame, late) = read();
    if matches!(
        frame,
        Err(Reason::Sleep | Reason::Session | Reason::Locked | Reason::Permission)
    ) {
        return (frame, changes);
    }
    if late == 0 && frame.is_ok() {
        return (frame, changes);
    }
    let (next, raced) = read();
    if raced != 0 && next.is_ok() {
        (Err(Reason::Lost), 2)
    } else {
        (next, 2)
    }
}
#[derive(Default)]
pub struct Sessions {
    live: BTreeMap<String, Capture>,
    source: Option<native::Observer>,
    checked: Option<Instant>,
    #[cfg(windows)]
    inventory_at: Option<Instant>,
}
impl Sessions {
    pub(super) fn capture(&self, id: &str) -> Option<String> {
        self.live
            .get(id)
            .filter(|c| !c.stopped)
            .map(|c| c.id.clone())
    }
    pub(super) fn summaries(&self, detail: Option<&str>) -> BTreeMap<String, serde_json::Value> {
        self.live
            .iter()
            .map(|(id, c)| (id.clone(), c.live_view(detail == Some(id.as_str()))))
            .collect()
    }
    pub fn link(&mut self, project: &str, row: i64) {
        if let Some(c) = self.live.get_mut(project) {
            c.record.links.insert(row, c.elapsed());
        }
    }

    pub fn start(&mut self, id: &str, catalog: super::catalog::Catalog) -> crate::Result<()> {
        if self.source.is_none() {
            self.source = Some(native::Observer::start().ok_or("unsupported")?);
            #[cfg(windows)]
            {
                self.inventory_at = None;
            }
        }
        if self.live.contains_key(id) {
            return Err("already_tracking");
        }
        let mut capture = Capture::new(id, native::SCOPE);
        capture.record.revision = catalog.revision;
        capture.catalog = catalog;
        self.live.insert(id.into(), capture);
        self.checked = None;
        Ok(())
    }
    pub fn stop(&mut self, id: &str) {
        if let Some(c) = self.live.get_mut(id) {
            c.stop(c.elapsed());
            self.checked = None;
        }
        if self.live.values().all(|c| c.stopped) {
            self.source = None;
        }
    }
    pub fn shutdown(&mut self, store: &mut Store) -> crate::Result<()> {
        self.service(store, |_| false)
    }
    pub fn service(
        &mut self,
        store: &mut Store,
        tracking: impl Fn(&str) -> bool,
    ) -> crate::Result<()> {
        let mut sample = None;
        if let Some(source) = &mut self.source {
            let changes = source.changed();
            let interval = if cfg!(target_os = "macos") { 250 } else { 1000 };
            if changes > 0
                || self
                    .checked
                    .is_none_or(|t| t.elapsed().as_millis() >= interval)
            {
                self.checked = Some(Instant::now());
                #[cfg(windows)]
                let quick = changes == 0
                    && self
                        .inventory_at
                        .is_some_and(|t| t.elapsed().as_millis() < 5000);
                #[cfg(windows)]
                if !quick {
                    self.inventory_at = self.checked;
                }
                sample = Some(stable_sample(
                    || {
                        #[cfg(windows)]
                        if quick {
                            return (source.foreground_frame(), source.changed());
                        }
                        (source.snapshot(), source.changed())
                    },
                    changes,
                ));
            }
        }
        let mut done = Vec::new();
        for (id, c) in &mut self.live {
            let ms = c.elapsed();
            let was_observing = c.previous.is_some();
            if let Some((frame, changes)) = &sample {
                if *changes > 1 && frame.is_ok() && !c.stopped {
                    c.observe(c.last, Err(Reason::Lost), true);
                }
                c.observe(ms, frame.clone(), *changes > 0);
            }
            let seal = !tracking(id);
            if seal
                || c.seq == 0
                || ms >= c.checkpoint + 5000
                || (c.stopped && c.last > c.checkpoint)
                || (was_observing && c.previous.is_none())
            {
                c.save(store, ms, seal)?;
            }
            if seal {
                done.push(id.clone());
            }
        }
        for id in done {
            self.live.remove(&id);
        }
        if self.live.values().all(|c| c.stopped) {
            self.source = None;
        }
        Ok(())
    }
}
#[cfg(all(test, windows))]
#[test]
fn windows_sampling_never_credits_an_unverified_gap() {
    assert_eq!(credited_input(1000, Some(30), true), 1000);
    assert_eq!(credited_input(5000, Some(30), true), 0);
    assert_eq!(credited_input(1000, Some(30), false), 0);
    assert_eq!(credited_input(1000, None, true), 0);
    assert_eq!(credited_input(1000, Some(5000), true), 0);
}

#[cfg(test)]
#[path = "app_observer_tests.rs"]
mod app_observer_tests;
