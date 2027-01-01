use super::*;
use crate::app_sessions::consent::Choice;
use crate::journal::{self, Phase, Phase::*, Session, Settings};
use crate::media::run::GapReason;
use crate::media::service::RowInfo;
use crate::media::timeline::MarkerSource;
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchPlan {
    revision: u64,
    options: RecordingOptions,
    pub(crate) owner: String,
}
#[derive(serde::Deserialize)]
pub(crate) struct Item {
    pub(crate) plan: Option<BatchPlan>,
    request: String,
    pub(crate) id: String,
    revision: u64,
    session: Option<String>,
    kind: String,
    apps: Option<Choice>,
    exclusions: Vec<PathBuf>,
}
impl Projects {
    /// The check every window-recording write passes on this thread: the
    /// project records now, `session` is its running work session and,
    /// when given, its folder scope is the one the screen showed. Returns
    /// the project's block count read here, and its history database.
    pub(crate) fn media_check(
        &self,
        id: &str,
        session: &str,
        scope: Option<u64>,
    ) -> Result<(u64, PathBuf)> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        let running = self
            .journal
            .active
            .get(id)
            .is_some_and(|s| s.state == Running && s.id == session);
        if !p.view.tracking || !running {
            return Err("session");
        }
        if scope.is_some_and(|scope| scope != p.view.scope_revision) {
            return Err("stale");
        }
        Ok((self.media.epoch(id), p.db.clone()))
    }
    pub(crate) fn window_image_db(&self, id: &str, session: Option<&str>) -> Result<PathBuf> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if let Some(session) = session
            && !self
                .journal
                .active
                .values()
                .chain(&self.journal.history)
                .any(|s| s.project == id && s.id == session)
        {
            return Err("stale");
        }
        Ok(p.db.clone())
    }
    /// A work session's saves for the timeline, with the first observation
    /// the record holds, and the project's history database.
    pub(crate) fn media_rows(&self, id: &str, session: &str) -> Result<(PathBuf, Vec<RowInfo>)> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        let s = self
            .journal
            .active
            .values()
            .chain(&self.journal.history)
            .find(|s| s.project == id && s.id == session)
            .ok_or("stale")?;
        let rows = s
            .rows
            .iter()
            .map(|&row| {
                let record = p
                    .view
                    .rows
                    .iter()
                    .find(|r| r["id"].as_i64() == Some(row))
                    .map(|r| &r["record"]);
                let source = match record
                    .and_then(|r| r["observation"]["source"].as_str())
                    .unwrap_or("local_snapshot")
                {
                    "rescan" => MarkerSource::Rescan,
                    "historical_import" => MarkerSource::HistoricalImport,
                    _ => MarkerSource::LocalSnapshot,
                };
                let at = record
                    .and_then(|r| r["observed_at"].as_str())
                    .and_then(crate::media::service::rfc3339_ms);
                RowInfo { row, source, at }
            })
            .collect();
        Ok((p.db.clone(), rows))
    }
    pub(crate) fn batch_for(&mut self, item: Item, account: &str) -> Result<()> {
        self.batch_scoped(item, account, Project::check_folder)
    }
    pub(crate) fn batch(&mut self, item: Item) -> Result<()> {
        self.batch_scoped(item, "", Project::check_folder)
    }
    /// Runs one project of a batch. A start passes the screen's answer on as
    /// is, so a remembered answer is saved the same way as a single start.
    #[cfg(test)]
    fn batch_checked(
        &mut self,
        item: Item,
        check_folder: impl FnOnce(&Project) -> Result<()>,
    ) -> Result<()> {
        self.batch_scoped(item, "", check_folder)
    }
    fn batch_scoped(
        &mut self,
        item: Item,
        account: &str,
        check_folder: impl FnOnce(&Project) -> Result<()>,
    ) -> Result<()> {
        let Item {
            plan,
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
            if let Some(plan) = plan {
                if plan.options.images || plan.options.video {
                    return Err("invalid");
                }
                return match (kind.as_str(), session.as_deref()) {
                    ("start", None) => self.begin_with_options(
                        &id,
                        &exclusions,
                        account,
                        revision,
                        plan.revision,
                        plan.options,
                    ),
                    ("resume", Some(s)) => self.resume_with_options(
                        &id,
                        s,
                        account,
                        revision,
                        plan.revision,
                        plan.options,
                    ),
                    _ => Err("invalid"),
                };
            }
            if kind == "start" && session.is_none() {
                self.begin_checked(&id, &exclusions, apps, check_folder)
            } else if session.is_some() && kind == "resume" {
                self.resume(&id, session.as_deref(), apps)
            } else if session.is_some() && matches!(kind.as_str(), "pause" | "stop") {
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
    /// Starts app recording for a running session. A remembered answer was
    /// already saved when the start was requested, so only `enabled` counts.
    pub(super) fn capture(&mut self, id: &str, enabled: bool) {
        self.sessions.start(id, enabled);
        if let Some(s) = self.journal.active.get_mut(id) {
            s.apps = false;
            if let Some(cid) = self.sessions.capture(id) {
                s.apps = true;
                s.captures.push(cid)
            }
        }
    }
    /// Saves the app recording mode and applies it to queued starts and
    /// resumes. "never" also stops apps that are being recorded right now and
    /// applies in full even when it cannot be saved; the status then reports
    /// the storage error.
    pub(crate) fn set_preference(&mut self, mode: &str) -> Result<()> {
        let saved = self.sessions.set(mode);
        if mode == "never" {
            for id in self.journal.active.keys().cloned().collect::<Vec<_>>() {
                self.stop_apps(&id);
            }
        } else {
            saved?;
        }
        self.update_queued_choices(mode);
        saved
    }
    /// Stops app recording for a session and keeps its files recording.
    fn stop_apps(&mut self, id: &str) {
        if let Some(s) = self.journal.active.get_mut(id) {
            s.apps = false;
        }
        self.sessions.stop(id);
    }
    /// The person stopped app recording for one session. Only a resume the
    /// person asks for with apps turns it back on. This is the whole
    /// `stop_session_apps` command.
    pub(crate) fn stop_session_apps(&mut self, id: &str) -> Result<()> {
        if let Some(s) = self.journal.active.get_mut(id) {
            s.apps_stopped = true;
        }
        self.stop_apps(id);
        Ok(())
    }
    fn update_queued_choices(&mut self, mode: &str) {
        for p in &mut self.items {
            if let Some(r) = p.index.request.as_mut() {
                if r.approval.is_some() {
                    p.discard_request();
                    p.view.error = Some("consent_changed");
                } else if r.session.is_some() {
                    // A queued resume follows the mode when it activates.
                    r.apps = None;
                } else if mode == "ask" {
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
        self.begin_checked(id, exclusions, apps, Project::check_folder)
    }
    /// Queues a start until the index is ready. A remembered answer is saved
    /// now, so it holds even if indexing fails; the queue keeps only `enabled`.
    fn begin_checked(
        &mut self,
        id: &str,
        exclusions: &[PathBuf],
        apps: Option<Choice>,
        check_folder: impl FnOnce(&Project) -> Result<()>,
    ) -> Result<()> {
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
        self.allow(Start::Request {
            project: id,
            session: None,
        })?;
        let p = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        check_folder(p)?;
        p.reserve(
            exclusions,
            None,
            apps.map(|c| Choice {
                remember: false,
                ..c
            }),
        )?;
        if let Some(c) = apps
            && c.remember
        {
            // A failed save is reported in the app recording status; the
            // start still uses this answer.
            let _ = self.set_preference(if c.enabled { "always" } else { "never" });
        }
        Ok(())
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
        let session = r
            .session
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let options = r.options.clone();
        let approval = r.approval.clone();
        if let Some(approval) = &approval {
            self.check_approval(id, approval, options.as_ref().ok_or("stale")?)?;
        }
        self.allow(Start::Run {
            project: id,
            session: &session,
            at: crate::now_ms(),
        })?;
        self.tracking(id, true)?;
        if let Some(p) = self.items.iter_mut().find(|p| p.view.id == id) {
            p.index = Preparation::default();
        }
        if resume {
            let s = self.journal.active.get_mut(id).ok_or("stale")?;
            let previous = std::mem::replace(&mut s.options, options);
            let prior_approval = std::mem::replace(&mut s.approval, approval);
            let result = self.shift(id, Running, crate::now_ms(), false, apps);
            if result.is_err()
                && let Some(s) = self.journal.active.get_mut(id)
            {
                s.options = previous;
                s.approval = prior_approval;
            }
            return result;
        }
        let now = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .and_then(|p| p.view.started_at)
            .ok_or("stale")?;
        let mut s = Session::new(id, now);
        s.id = session;
        s.options = options;
        s.approval = approval;
        if self.journal.active.is_empty() {
            self.journal.last = None;
        }
        self.journal.active.insert(id.to_owned(), s);
        self.capture(id, apps.is_some_and(|c| c.enabled));
        if self.bind(id).and_then(|_| self.save(id)).is_err() {
            self.media.block(id, GapReason::Paused);
            self.sessions.stop(id);
            let _ = self.tracking(id, false);
            self.journal.active.remove(id);
            return Err("journal");
        }
        self.journal.revision += 1;
        Ok(())
    }
    pub fn change(&mut self, id: &str, next: Phase, now: u64, gap: bool) -> Result<()> {
        self.shift(id, next, now, gap, None)
    }
    /// Resumes a paused session. `apps` is the screen's answer for this
    /// resume; without one the current mode decides (see `resumed_apps`).
    pub fn resume(&mut self, id: &str, session: Option<&str>, apps: Option<Choice>) -> Result<()> {
        if self.journal.active.get(id).map(|s| s.id.as_str()) != session {
            return Err("stale");
        }
        if self.sessions.mode() == "never" && apps.is_some_and(|c| c.enabled) {
            return Err("consent_changed");
        }
        self.shift(id, Running, crate::now_ms(), false, apps)
    }
    /// Whether a resumed session records apps. "never" always wins, then the
    /// screen's answer. Without one, apps the person stopped for this session
    /// stay off; otherwise "always" adds apps and "ask" keeps the session's
    /// earlier answer without asking again.
    fn resumed_apps(&self, apps: Option<Choice>, s: &Session) -> bool {
        match (self.sessions.mode(), apps) {
            ("never", _) => false,
            (_, Some(c)) => c.enabled,
            _ if s.apps_stopped => false,
            _ if s.options.is_some() => s.apps,
            ("always", None) => true,
            _ => s.apps,
        }
    }
    fn shift(
        &mut self,
        id: &str,
        next: Phase,
        now: u64,
        gap: bool,
        apps: Option<Choice>,
    ) -> Result<()> {
        if next != Running
            && self
                .journal
                .active
                .get(id)
                .is_some_and(|s| s.state == Running)
        {
            // The commit can take a while. As for a stop by the user, windows
            // are no longer recorded from here on.
            self.media.block(id, GapReason::Paused);
            self.keep_verified(id);
        }
        let s = self.journal.active.get(id).ok_or("stale")?;
        if next == Running {
            self.check_recording_peers(id)?;
            // Running with folders recording comes only from
            // `activate_pending`, which asked the gate before they started.
            if !self
                .items
                .iter()
                .any(|p| p.view.id == id && p.view.tracking)
            {
                self.allow(Start::Request {
                    project: id,
                    session: Some(&s.id),
                })?;
            }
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
                let apps = apps.map(|c| Choice {
                    remember: false,
                    ..c
                });
                if p.index.request.is_some() {
                    return Err("busy");
                }
                p.reserve(&[], Some(s.id.clone()), apps)?;
                if let Some(mut options) = s.options.clone() {
                    options.images = false;
                    options.video = false;
                    p.configure_request(options, None)?;
                }
                return Ok(());
            }
            if next != Running && p.index.request.is_some() {
                p.discard_request();
            }
        }
        let mut result = Ok(());
        if running {
            self.media.block(id, GapReason::Paused);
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
        let enabled = next == Running && self.resumed_apps(apps, &changed);
        if next == Running
            && let Some(options) = &mut changed.options
        {
            options.apps = enabled;
        }
        if enabled {
            changed.apps_stopped = false;
        }
        self.journal.active.insert(id.to_owned(), changed);
        if next == Running {
            self.capture(id, enabled)
        }
        let saved = if next == Running {
            self.bind(id).and_then(|_| self.save(id))
        } else {
            self.save(id)
        };
        if saved.is_err() && next == Running {
            self.media.block(id, GapReason::Paused);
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
    /// The `work_action` command. A resume passes the screen's answer on;
    /// other kinds have none.
    pub(crate) fn work_action(
        &mut self,
        id: &str,
        kind: &str,
        session: Option<&str>,
        title: Option<String>,
        settings: Option<Settings>,
        apps: Option<Choice>,
    ) -> Result<()> {
        if kind == "resume" {
            self.resume(id, session, apps)
        } else {
            self.action(id, kind, session, title, settings)
        }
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
        // Automatic pauses, gaps and app exit do not wait. They keep only
        // what is already verified (see `shift`).
        if matches!(kind, "stop" | "pause")
            && self
                .journal
                .active
                .get(id)
                .is_some_and(|s| s.state == Running && Some(s.id.as_str()) == session)
        {
            // Window recording stops at the request, before the bounded
            // wait for saves in flight.
            self.media.block(id, GapReason::Paused);
            self.settle(id);
        }
        if self.journal.active.get(id).map(|s| s.id.as_str()) != session {
            return Err("stale");
        }
        if kind == "resume" {
            return self.resume(id, session, None);
        }
        self.change(
            id,
            match kind {
                "stop" => Ended,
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
            if p.index.request.is_some() && s.state == Auto {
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
#[cfg(test)]
#[path = "work_tests.rs"]
mod tests;
