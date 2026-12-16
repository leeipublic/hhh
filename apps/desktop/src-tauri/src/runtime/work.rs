use super::*;
use crate::app_sessions::consent::Choice;
use crate::journal::{self, Phase, Phase::*, Session, Settings};
impl Projects {
    fn save(&mut self, id: &str) -> Result<()> {
        let s = self.journal.active.get(id).ok_or("stale")?;
        self.sessions
            .storage()?
            .save_work(&s.id, s)
            .inspect_err(|_| self.journal.error = true)
    }
    fn capture(&mut self, id: &str, apps: Option<Choice>) {
        self.sessions.start(id, apps, false);
        if let Some(s) = self.journal.active.get_mut(id) {
            s.apps = false;
            if let Some(cid) = self.sessions.capture(id) {
                s.apps = true;
                s.captures.push(cid)
            }
        }
    }
    pub fn begin(&mut self, id: &str, exclusions: &[PathBuf], apps: Option<Choice>) -> Result<()> {
        if self.journal.active.contains_key(id) {
            return Err("stale");
        }
        self.sessions.storage()?;
        self.tracking(id, true, exclusions)?;
        let now = crate::now_ms();
        let s = Session::new(id, now);
        if self.journal.active.is_empty() {
            self.journal.last = None;
        }
        self.journal.active.insert(id.to_owned(), s);
        self.capture(id, apps);
        if self.save(id).is_err() {
            self.sessions.stop(id);
            let _ = self.tracking(id, false, &[]);
            self.journal.active.remove(id);
            return Err("journal");
        }
        self.journal.revision += 1;
        Ok(())
    }
    pub fn change(&mut self, id: &str, next: Phase, now: u64, gap: bool) -> Result<()> {
        let s = self.journal.active.get(id).ok_or("stale")?;
        let mut changed = s.clone();
        let running = s.state == Running;
        if gap {
            changed.interrupt(now)
        } else {
            changed.transition(next, now)?;
        }
        let mut result = Ok(());
        if running {
            self.sessions.stop(id);
            if self
                .items
                .iter()
                .any(|p| p.view.id == id && p.view.tracking)
            {
                result = self.tracking(id, false, &[]);
            }
        } else if next == Running {
            self.tracking(id, true, &[])?;
        }
        let apps = changed.apps;
        self.journal.active.insert(id.to_owned(), changed);
        if next == Running {
            self.capture(
                id,
                Some(Choice {
                    enabled: apps,
                    remember: false,
                }),
            )
        }
        let saved = self.save(id);
        if saved.is_err() && next == Running {
            self.sessions.stop(id);
            let _ = self.tracking(id, false, &[]);
            if let Some(s) = self.journal.active.get_mut(id) {
                let _ = s.transition(Manual, crate::now_ms());
            }
        }
        if matches!(next, Ended | Recovered)
            && let Some(s) = self.journal.active.remove(id)
        {
            self.journal.history.insert(0, s);
        }
        self.journal.revision += 1;
        result.and(saved)
    }
    pub fn action(
        &mut self,
        id: &str,
        kind: &str,
        session: Option<&str>,
        title: Option<String>,
        settings: Option<Settings>,
    ) -> Result<()> {
        if kind == "settings" {
            let cfg = settings.ok_or("invalid")?;
            if !(1..=1440).contains(&cfg.minutes) || cfg.enabled && !self.journal.supported {
                return Err("invalid");
            }
            self.sessions.storage()?.save_work("settings", &cfg)?;
            self.journal.settings = cfg;
            return Ok(());
        }
        if kind == "rename" {
            let title = title.ok_or("invalid")?;
            if title.chars().count() > 64 || title.chars().any(char::is_control) {
                return Err("invalid");
            }
            let s = self
                .journal
                .active
                .values_mut()
                .chain(&mut self.journal.history)
                .find(|s| s.project == id && Some(s.id.as_str()) == session)
                .ok_or("stale")?;
            let mut updated = s.clone();
            updated.title = title.trim().into();
            self.sessions.storage()?.save_work(&s.id, &updated)?;
            *s = updated;
            self.journal.revision += 1;
            return Ok(());
        }
        if self.journal.active.get(id).map(|s| s.id.as_str()) != session {
            return Err("stale");
        }
        self.change(
            id,
            match kind {
                "stop" => Ended,
                "resume" => Running,
                "pause" => Manual,
                _ => return Err("invalid"),
            },
            crate::now_ms(),
            false,
        )
    }
    pub(super) fn journal_tick(&mut self) {
        if self.journal.active.is_empty() {
            return;
        }
        let now = crate::now_ms();
        let gap = if let Some((last, wall)) = self.journal.last {
            let dt = last.elapsed().as_millis() as u64;
            if dt < 400 {
                return;
            }
            dt > 10000 || wall > now || now.saturating_sub(wall).abs_diff(dt) > 5000
        } else {
            false
        };
        self.journal.last = Some((std::time::Instant::now(), now));
        let cfg = self.journal.settings;
        let sample = cfg.enabled.then(journal::idle).flatten();
        let checkpoint = now.abs_diff(self.journal.saved) >= 5000;
        if checkpoint {
            self.journal.saved = now
        }
        for id in self.journal.active.keys().cloned().collect::<Vec<_>>() {
            let Some(s) = self.journal.active.get_mut(&id) else {
                continue;
            };
            let Some(p) = self.items.iter().find(|p| p.view.id == id) else {
                let _ = self.change(&id, Recovered, now, false);
                continue;
            };
            if s.state == Running && !p.view.tracking {
                let _ = self.change(&id, Recovered, now, false);
                continue;
            }
            if s.state == Running && gap {
                let _ = self.change(&id, Auto, now, true);
                continue;
            }
            if let Some(next) = s.decision(cfg, sample, now) {
                if self.change(&id, next, now, false).is_err() && next == Running {
                    let _ = self.change(&id, Manual, now, false);
                }
            } else {
                s.extend(now);
                if checkpoint && self.save(&id).is_err() {
                    self.journal.error = true;
                }
            }
        }
    }
    pub(super) fn finish_work(&mut self) {
        for id in self.journal.active.keys().cloned().collect::<Vec<_>>() {
            let _ = self.change(&id, Ended, crate::now_ms(), false);
        }
    }
}
