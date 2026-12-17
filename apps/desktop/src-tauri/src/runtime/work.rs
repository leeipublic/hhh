use super::*;
use crate::app_sessions::consent::Choice;
use crate::journal::{self, Phase, Phase::*, Session, Settings};
#[derive(serde::Deserialize)]
pub(crate) struct Item {
    request: String,
    id: String,
    revision: u64,
    session: Option<String>,
    kind: String,
    apps: Option<Choice>,
    exclusions: Vec<PathBuf>,
}
impl Projects {
    pub(crate) fn batch(&mut self, item: Item) -> Result<()> {
        let Item {
            request,
            id,
            revision,
            session,
            kind,
            apps,
            exclusions,
        } = item;
        if request.is_empty() || request.len() > 80 {
            return Err("invalid");
        }
        if let Some((_, _, result)) = self
            .requests
            .iter()
            .find(|(r, p, _)| *r == request && *p == id)
        {
            return *result;
        }
        let result = (|| {
            let project = self
                .items
                .iter()
                .find(|p| p.view.id == id)
                .ok_or("unknown_project")?;
            if project.view.scope_revision != revision
                || self.journal.active.get(&id).map(|s| &s.id) != session.as_ref()
            {
                return Err("stale");
            }
            if kind == "start" && session.is_none() {
                project.check_folder()?;
                self.begin(
                    &id,
                    &exclusions,
                    apps.map(|mut a| {
                        a.remember = false;
                        a
                    }),
                )
            } else if session.is_some() && matches!(kind.as_str(), "resume" | "pause" | "stop") {
                self.action(&id, &kind, session.as_deref(), None, None)
            } else {
                Err("invalid")
            }
        })();
        if self.requests.len() >= 512 {
            self.requests.pop_front();
        }
        self.requests.push_back((request, id, result));
        result
    }
    fn bind(&mut self, id: &str) -> Result<()> {
        let s = self.journal.active.get(id).ok_or("stale")?;
        if let Some(t) = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .and_then(|p| p.tracker.as_mut())
        {
            t.bind_session(&s.id)?;
        }
        Ok(())
    }
    fn save(&mut self, id: &str) -> Result<()> {
        self.journal.active.get(id).ok_or("stale")?;
        self.store()?;
        let s = self.journal.active.get(id).ok_or("stale")?;
        self.sessions
            .storage()?
            .save_work(&s.id, s)
            .inspect_err(|_| self.journal.error = true)
    }
    pub(super) fn capture(&mut self, id: &str, apps: Option<Choice>) {
        self.sessions.start(id, apps, false);
        if let Some(choice) = apps
            && choice.remember
        {
            let mode = if choice.enabled { "always" } else { "never" };
            if self.sessions.mode() == mode {
                self.update_queued_choices(mode)
            }
        }
        if let Some(s) = self.journal.active.get_mut(id) {
            s.apps = false;
            if let Some(cid) = self.sessions.capture(id) {
                s.apps = true;
                s.captures.push(cid)
            }
        }
    }
    pub(crate) fn set_preference(&mut self, mode: &str) -> Result<()> {
        self.sessions.set(mode)?;
        self.update_queued_choices(mode);
        Ok(())
    }
    fn update_queued_choices(&mut self, mode: &str) {
        for p in &mut self.items {
            if let Some(r) = p.index.request.as_mut()
                && r.session.is_none()
            {
                if mode == "ask" {
                    p.index.request = None;
                    p.view.error = Some("consent_changed");
                } else {
                    r.apps = (mode == "always").then_some(Choice {
                        enabled: true,
                        remember: false,
                    });
                }
            }
        }
    }
    pub fn begin(&mut self, id: &str, exclusions: &[PathBuf], apps: Option<Choice>) -> Result<()> {
        self.check_recording_peers(id)?;
        // Opening the store may load a saved mode that launch could not read.
        self.store()?;
        if self.sessions.mode() == "never" && apps.is_some_and(|c| c.enabled) {
            return Err("consent_changed");
        }
        if self.splitting.as_deref() == Some(id) {
            return Err("busy");
        }
        if self.journal.active.contains_key(id) {
            return Err("stale");
        }
        let p = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        p.check_folder()?;
        p.reserve(exclusions, None, apps)
    }
    pub(super) fn activate_pending(&mut self, id: &str) -> Result<()> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        let r = p.index.request.as_ref().ok_or("stale")?;
        if self.journal.active.get(id).map(|s| &s.id) != r.session.as_ref() {
            return Err("stale");
        }
        let resume = r.session.is_some();
        let apps = r.apps;
        self.tracking(id, true)?;
        if let Some(p) = self.items.iter_mut().find(|p| p.view.id == id) {
            p.index = Preparation::default();
        }
        if resume {
            return self.change(id, Running, crate::now_ms(), false);
        }
        let now = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .and_then(|p| p.view.started_at)
            .ok_or("stale")?;
        let s = Session::new(id, now);
        if self.journal.active.is_empty() {
            self.journal.last = None;
        }
        self.journal.active.insert(id.to_owned(), s);
        self.capture(id, apps);
        if self.bind(id).and_then(|_| self.save(id)).is_err() {
            self.sessions.stop(id);
            let _ = self.tracking(id, false);
            self.journal.active.remove(id);
            return Err("journal");
        }
        self.journal.revision += 1;
        Ok(())
    }
    pub fn change(&mut self, id: &str, next: Phase, now: u64, gap: bool) -> Result<()> {
        let s = self.journal.active.get(id).ok_or("stale")?;
        if next == Running {
            self.check_recording_peers(id)?;
        }
        let mut changed = s.clone();
        let running = s.state == Running;
        if gap {
            changed.interrupt(now)
        } else {
            changed.transition(next, now)?;
        }
        if let Some(p) = self.items.iter_mut().find(|p| p.view.id == id) {
            if next == Running && !p.view.tracking {
                return p.reserve(&[], Some(s.id.clone()), None);
            }
            if next != Running {
                p.index.request = None;
            }
        }
        let mut result = Ok(());
        if running {
            self.sessions.stop(id);
            if self
                .items
                .iter()
                .any(|p| p.view.id == id && p.view.tracking)
            {
                result = self.tracking(id, false);
            }
        } else if next == Running {
            if !self
                .items
                .iter()
                .any(|p| p.view.id == id && p.view.tracking)
            {
                return Err("stale");
            }
            changed = self.journal.active[id].clone();
            changed.transition(
                Running,
                self.items
                    .iter()
                    .find(|p| p.view.id == id)
                    .and_then(|p| p.view.started_at)
                    .ok_or("stale")?,
            )?;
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
        let saved = if next == Running {
            self.bind(id).and_then(|_| self.save(id))
        } else {
            self.save(id)
        };
        if saved.is_err() && next == Running {
            self.sessions.stop(id);
            let _ = self.tracking(id, false);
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
        if kind == "rebuild_index" {
            return self.reset_preparation(id, false);
        }
        if kind == "cancel_index" {
            let p = self
                .items
                .iter_mut()
                .find(|p| p.view.id == id)
                .ok_or("unknown_project")?;
            p.cancel_start(session)?;
            if self.journal.active.get(id).is_some_and(|s| s.state == Auto) {
                return self.change(id, Manual, crate::now_ms(), false);
            }
            return Ok(());
        }
        if kind == "settings" {
            let cfg = settings.ok_or("invalid")?;
            if !(1..=1440).contains(&cfg.minutes) || cfg.enabled && !self.journal.supported {
                return Err("invalid");
            }
            self.store()?.save_work("settings", &cfg)?;
            self.journal.settings = cfg;
            return Ok(());
        }
        if kind == "rename" {
            let title = title.ok_or("invalid")?;
            if title.chars().count() > 64 || title.chars().any(char::is_control) {
                return Err("invalid");
            }
            self.store()?;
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
        // Saves made just before the user stops or pauses belong to this span.
        // Automatic pauses, gaps and app exit do not wait.
        if matches!(kind, "stop" | "pause")
            && self
                .journal
                .active
                .get(id)
                .is_some_and(|s| s.state == Running && Some(s.id.as_str()) == session)
        {
            self.settle(id);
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
        for p in &mut self.items {
            p.index.request = None;
        }
        for id in self.journal.active.keys().cloned().collect::<Vec<_>>() {
            let _ = self.change(&id, Ended, crate::now_ms(), false);
        }
    }
}
