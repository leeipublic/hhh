//! Local work periods. Only the tracking thread changes this journal.
use crate::{Result, app_sessions::store::Store};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Instant;
#[cfg(hhh_online)] #[rustfmt::skip] #[path = "online/journal.rs"] mod online_ext;

#[cfg(target_os = "macos")]
pub fn idle() -> Option<u64> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(source: i32, kind: u32) -> f64;
    }
    crate::macos::console::console().ok()?;
    // SAFETY: both queries return elapsed seconds, never event contents.
    // Remote inputs can reset just one clock. Restrict both to our own
    // unlocked console and require a new input after an automatic pause.
    let clocks = unsafe {
        [
            CGEventSourceSecondsSinceLastEventType(0, u32::MAX),
            CGEventSourceSecondsSinceLastEventType(1, u32::MAX),
        ]
    };
    recent_input(clocks)
}

#[cfg(any(target_os = "macos", test))]
fn recent_input(clocks: [f64; 2]) -> Option<u64> {
    clocks
        .into_iter()
        .filter(|s| s.is_finite() && (0.0..1e9).contains(s))
        .map(|s| (s * 1000.) as u64)
        .min()
}
#[cfg(windows)]
pub fn idle() -> Option<u64> {
    let (id, console, front, up, tick) = crate::windows::snapshot()?;
    (id == console && id == front && crate::windows::app_observer::unlocked(id) && tick != 0)
        .then_some(u64::from((up as u32).wrapping_sub(tick)))
}
#[cfg(not(any(windows, target_os = "macos")))]
pub fn idle() -> Option<u64> {
    None
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Running,
    Manual,
    Auto,
    Gap,
    Ended,
    Recovered,
}
use Phase::*;
#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub minutes: u32,
    pub resume: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            minutes: 5,
            resume: true,
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Part {
    pub(crate) at: u64,
    pub(crate) to: u64,
    pub(crate) kind: Phase,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Session {
    pub id: String,
    pub project: String,
    pub title: String,
    pub state: Phase,
    pub(crate) parts: Vec<Part>,
    pub rows: Vec<i64>,
    pub captures: Vec<String>,
    pub apps: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) options: Option<crate::runtime::RecordingOptions>,
    #[serde(skip)]
    pub(crate) approval: Option<crate::runtime::preferences::Approval>,
    /// The person stopped app recording for this session. A resume without
    /// an answer from the screen, such as the automatic one after idle, keeps
    /// it off. Not saved, because sessions do not stay open across a restart.
    #[serde(skip)]
    pub apps_stopped: bool,
}
impl Session {
    pub fn new(project: &str, at: u64) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            project: project.into(),
            title: String::new(),
            state: Running,
            parts: vec![Part {
                at,
                to: at,
                kind: Running,
            }],
            rows: vec![],
            captures: vec![],
            apps: false,
            options: None,
            approval: None,
            apps_stopped: false,
        }
    }
    pub fn last(&self) -> u64 {
        self.parts.last().map_or(0, |p| p.to)
    }
    pub fn extend(&mut self, now: u64) {
        if let Some(p) = self.parts.last_mut() {
            p.to = p.to.max(now)
        }
    }
    pub fn transition(&mut self, next: Phase, now: u64) -> Result<()> {
        if !matches!(
            (self.state, next),
            (Running, Manual | Auto)
                | (Auto | Manual, Running)
                | (Running | Auto | Manual, Ended | Recovered)
                | (Auto, Manual)
        ) {
            return Err("stale");
        }
        self.extend(now);
        self.state = next;
        if matches!(next, Ended | Recovered) {
            self.apps = false
        } else {
            let at = self.last();
            self.parts.push(Part {
                at,
                to: at,
                kind: next,
            });
        }
        Ok(())
    }
    pub fn interrupt(&mut self, now: u64) {
        let at = self.last();
        self.parts.push(Part {
            at,
            to: now.max(at),
            kind: Gap,
        });
        let _ = self.transition(Auto, now);
    }
    pub fn decision(&self, cfg: Settings, signal: Option<u64>, now: u64) -> Option<Phase> {
        if !cfg.enabled {
            return None;
        }
        let threshold = u64::from(cfg.minutes) * 60_000;
        let since = now.saturating_sub(self.parts.last()?.at);
        match (self.state, signal) {
            (Running, Some(ms)) if ms.min(since) >= threshold => Some(Auto),
            (Running, None) => Some(Auto),
            (Auto, Some(ms)) if cfg.resume && ms < 1500 && ms < since => Some(Running),
            _ => None,
        }
    }
}
#[derive(Default, Serialize)]
pub struct Journal {
    pub active: BTreeMap<String, Session>,
    #[serde(skip)]
    pub history: Vec<Session>,
    pub revision: u64,
    pub settings: Settings,
    pub error: bool,
    pub supported: bool,
    #[serde(skip)]
    pub last: Option<(Instant, u64)>,
    #[serde(skip)]
    pub saved: u64,
}
impl Journal {
    pub fn load(&mut self, store: &Store) -> Result<()> {
        for (key, bytes) in store.work_records()? {
            if key == "settings" {
                self.settings = serde_json::from_slice(&bytes).map_err(|_| "journal")?;
                continue;
            }
            let mut s: Session = serde_json::from_slice(&bytes).map_err(|_| "journal")?;
            if key != s.id || s.parts.is_empty() {
                return Err("journal");
            }
            if !matches!(s.state, Ended | Recovered) {
                s.transition(Recovered, s.last())?;
                store.save_work(&s.id, &s)?;
            }
            self.history.push(s)
        }
        self.history
            .sort_by_key(|s| std::cmp::Reverse(s.parts[0].at));
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manual_wins_and_stop_is_final() {
        let mut s = Session::new("one", 1);
        let cfg = Settings {
            enabled: true,
            minutes: 1,
            resume: true,
        };
        assert_eq!(s.decision(cfg, Some(59000), 60001), None);
        assert_eq!(s.decision(cfg, Some(60000), 60001), Some(Auto));
        s.transition(Auto, 60001).unwrap();
        assert_eq!(s.decision(cfg, Some(0), 61000), Some(Running));
        assert_eq!(
            s.decision(
                Settings {
                    resume: false,
                    ..cfg
                },
                Some(0),
                61000
            ),
            None
        );
        s.transition(Manual, 62000).unwrap();
        assert_eq!(s.decision(cfg, Some(0), 63000), None);
        s.transition(Running, 64001).unwrap();
        s.transition(Ended, 65001).unwrap();
        assert!(s.transition(Running, 65002).is_err());
        assert_eq!(
            s.parts
                .iter()
                .filter(|p| p.kind == Running)
                .map(|p| p.to - p.at)
                .sum::<u64>(),
            61000
        );
    }
    #[test]
    fn recovered_only_through_checkpoint() {
        let store = Store::open(std::path::Path::new(":memory:"), [9; 32]).unwrap();
        let mut s = Session::new("a", 10);
        s.extend(30);
        s.interrupt(1040);
        s.rows.push(41);
        store.save_work(&s.id, &s).unwrap();
        store
            .save_work(
                "settings",
                &Settings {
                    minutes: 12,
                    ..Default::default()
                },
            )
            .unwrap();
        for _ in 0..2 {
            let mut j = Journal::default();
            j.load(&store).unwrap();
            assert!(j.active.is_empty());
            assert_eq!(j.history[0].state, Recovered);
            assert_eq!(j.history[0].last(), 1040);
            assert_eq!(j.history[0].rows, [41]);
            assert_eq!(j.settings.minutes, 12);
        }
    }
    #[test]
    fn settings_and_project_boundaries() {
        let cfg = Settings {
            enabled: true,
            minutes: 1,
            resume: true,
        };
        let mut a = Session::new("A", 0);
        let b = Session::new("B", 40_000);
        assert_ne!(a.id, b.id);
        assert_eq!(a.decision(cfg, Some(90_000), 60_000), Some(Auto));
        assert_eq!(b.decision(cfg, Some(90_000), 60_000), None);
        a.transition(Auto, 60_000).unwrap();
        assert_eq!(a.decision(cfg, Some(65_000), 65_000), None);
        assert_eq!(a.decision(cfg, Some(499), 65_500), Some(Running));
        a.transition(Running, 65_500).unwrap();
        a.transition(Manual, 70_000).unwrap();
        assert_eq!(a.decision(cfg, Some(0), 90_000), None);
        a.transition(Ended, 100_000).unwrap();
        assert_eq!(a.decision(cfg, Some(0), 100_010), None);
        assert_eq!(a.parts.len(), 4);
    }
    #[test]
    fn remote_or_local_activity_can_wake_an_auto_pause_only() {
        let cfg = Settings {
            enabled: true,
            minutes: 1,
            resume: true,
        };
        let mut s = Session::new("p", 0);
        let away = recent_input([80., 60.]);
        assert_eq!(s.decision(cfg, away, 60_000), Some(Auto));
        s.transition(Auto, 60_000).unwrap();
        for sample in [[112., 0.25], [0.25, 112.]] {
            assert_eq!(s.decision(cfg, recent_input(sample), 65_000), Some(Running));
        }
        assert_eq!(recent_input([f64::NAN, -1.]), None);
        s.transition(Manual, 65_000).unwrap();
        assert_eq!(s.decision(cfg, recent_input([112., 0.25]), 66_000), None);
    }
    #[test]
    fn disabled_unknown_and_gap() {
        let mut s = Session::new("a", 100);
        let cfg = Settings {
            enabled: true,
            ..Default::default()
        };
        assert_eq!(s.decision(Settings::default(), None, 400000), None);
        assert_eq!(s.decision(cfg, None, 400000), Some(Auto));
        s.extend(500);
        s.interrupt(900000);
        assert_eq!(s.parts[0].to, 500);
        assert_eq!(s.parts[1].kind, Gap);
        assert_eq!(s.decision(cfg, None, 900001), None);
        assert_eq!(s.decision(cfg, Some(90000), 900030), None);
    }
}
