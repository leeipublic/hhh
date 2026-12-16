//! T22: only a native, independently qualified adapter may supply executions.
//! UI requests contain an opaque per-launch token, never a time or an AppId.
use hhh_core::{
    activity::{Execution, SAMPLE_MS, Sample},
    store::activity_store::Ledger,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;
type Key = fn(&std::path::Path) -> Result<[u8; 32]>;

pub(crate) trait Signals: Send {
    // Signed identities, unique launch handles and the current local day.
    fn inventory(&mut self) -> Result<(Vec<(Execution, String)>, i64)>;
    fn listen(&mut self, on: bool) -> Result<()>;
    // The adapter must bracket the read with the same continuity generation.
    // A missed transition returns Err. A known interruption returns None.
    fn endpoint(&mut self) -> Result<Option<Sample>>;
}

#[derive(Serialize)]
struct Choice {
    token: String,
    name: String,
    mode: &'static str,
    seconds: Option<u64>,
}
#[derive(Serialize)]
pub(crate) struct View {
    status: &'static str,
    reason: Option<&'static str>,
    apps: Vec<Choice>,
    #[serde(rename = "canManage")]
    can_manage: bool,
}
impl View {
    fn unavailable(status: &'static str, reason: &'static str) -> Self {
        Self {
            status,
            reason: Some(reason),
            apps: vec![],
            can_manage: false,
        }
    }
}

pub(crate) enum Action {
    Support,
    Reset(bool),
    Grant(String, bool),
    Revoke(String),
    Delete(String),
}
type Request = (Action, mpsc::Sender<Result<View>>);
pub(crate) struct Host {
    path: PathBuf,
    key: Key,
    channel: Option<mpsc::SyncSender<Request>>,
    reason: fn() -> Option<&'static str>,
}
impl Host {
    pub(crate) fn new(
        source: Option<Box<dyn Signals>>,
        path: PathBuf,
        key: Key,
        reason: fn() -> Option<&'static str>,
    ) -> Self {
        let channel = source.map(|source| {
            let path = path.clone();
            let (tx, rx) = mpsc::sync_channel(16);
            // The unavailable branch never starts a timer, opens the vault or
            // creates a database. A worker failure only stops this subsystem.
            let _worker = thread::Builder::new()
                .name("hhh-activity".into())
                .spawn(move || {
                    let mut monitor = Monitor::new(source, path, key);
                    if monitor.refresh().is_ok() {
                        monitor.run(rx);
                    }
                });
            tx
        });
        Self {
            channel,
            reason,
            path,
            key,
        }
    }

    pub(crate) fn call(&self, action: Action) -> Result<View> {
        let fallback = match action {
            Action::Support => None,
            Action::Reset(erase) => Some(erase),
            _ => {
                return self.send(action)?.ok_or(if self.channel.is_some() {
                    "interrupted"
                } else {
                    "unsupported"
                });
            }
        };
        if let Some(result) = self.send(action)? {
            return Ok(result);
        }
        // Even after adapter shutdown, explicit withdrawal remains possible.
        // No names, timing data or permission switches are returned here.
        let mut view = if self.channel.is_some() {
            View::unavailable("interrupted", "session_unavailable")
        } else {
            View::unavailable("disabled", (self.reason)().unwrap_or("session_unavailable"))
        };
        view.can_manage = self.path.symlink_metadata().is_ok_and(|m| m.is_file());
        if let Some(erase) = fallback {
            if !view.can_manage {
                return Err("unavailable");
            }
            Ledger::open(
                &self.path,
                (self.key)(&self.path)?,
                *uuid::Uuid::new_v4().as_bytes(),
            )?
            .reset(erase)?;
        }
        Ok(view)
    }

    fn send(&self, action: Action) -> Result<Option<View>> {
        let Some(channel) = &self.channel else {
            return Ok(None);
        };
        let (tx, rx) = mpsc::channel();
        if channel.send((action, tx)).is_ok()
            && let Ok(reply) = rx.recv()
        {
            return reply.map(Some);
        }
        Ok(None)
    }
}

struct Monitor {
    source: Box<dyn Signals>,
    path: PathBuf,
    key: Key,
    ledger: Option<Ledger>,
    choices: BTreeMap<Execution, (String, String)>,
    day: i64,
    deadline: Option<Instant>,
}
impl Monitor {
    fn new(source: Box<dyn Signals>, path: PathBuf, key: Key) -> Self {
        Self {
            source,
            path,
            key,
            ledger: None,
            choices: BTreeMap::new(),
            day: 0,
            deadline: None,
        }
    }
    fn open(&mut self) -> Result<()> {
        if self.ledger.is_none() {
            let key = (self.key)(&self.path)?;
            let origin = *uuid::Uuid::new_v4().as_bytes();
            self.ledger = Some(Ledger::open(&self.path, key, origin)?);
        }
        Ok(())
    }
    fn refresh(&mut self) -> Result<()> {
        let (live, day) = self.source.inventory()?;
        self.day = day;
        let mut ids = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut current = BTreeMap::new();
        for (exec, name) in live {
            if exec.launch == 0
                || exec.app.0 == [0; 32]
                || name.trim().is_empty()
                || !ids.insert(exec.app)
                || !names.insert(name.trim().to_lowercase())
            {
                return Err("ambiguous");
            }
            let token = self
                .choices
                .remove(&exec)
                .map(|(t, _)| t)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            current.insert(exec, (token, name));
        }
        self.choices = current;
        if self.ledger.is_none() && self.path.try_exists().map_err(|_| "storage")? {
            self.open()?;
        }
        if let Some(db) = &mut self.ledger {
            db.running(self.choices.keys().copied())
        }
        self.update_timer()
    }
    fn update_timer(&mut self) -> Result<()> {
        let enabled = self
            .ledger
            .as_ref()
            .is_some_and(|db| self.choices.keys().any(|e| db.enabled(*e)));
        if enabled != self.deadline.is_some() {
            self.source.listen(enabled)?;
            self.deadline = enabled.then(|| Instant::now() + Duration::from_millis(SAMPLE_MS));
            if let Some(db) = &mut self.ledger {
                db.interrupt()
            }
        }
        Ok(())
    }
    fn tick(&mut self) -> Result<()> {
        self.refresh()?;
        if self.deadline.is_none() {
            return Ok(());
        }
        let db = self.ledger.as_mut().ok_or("storage")?;
        match self.source.endpoint()? {
            Some(sample) => {
                db.sample(sample)?;
            }
            None => db.interrupt(),
        }
        // Never synthesize catch-up samples after a delay.
        self.deadline = Some(Instant::now() + Duration::from_millis(SAMPLE_MS));
        Ok(())
    }
    fn handle(&mut self, action: Action) -> Result<View> {
        if let Action::Reset(erase) = action {
            let db = self.ledger.as_mut().ok_or("unavailable")?;
            db.reset(erase)?;
            self.update_timer()?;
            return Ok(View {
                status: "available",
                reason: None,
                can_manage: true,
                apps: vec![],
            });
        }
        self.refresh()?;
        let token = match &action {
            Action::Support | Action::Reset(_) => None,
            Action::Grant(t, _) | Action::Revoke(t) | Action::Delete(t) => Some(t),
        };
        if let Some(token) = token {
            let exec = self
                .choices
                .iter()
                .find_map(|(e, (t, _))| (t == token).then_some(*e))
                .ok_or("stale_launch")?;
            if matches!(action, Action::Grant(..)) && self.ledger.is_none() {
                self.open()?;
                // An OS vault prompt may have outlived the selected process.
                self.refresh()?;
                if !self.choices.contains_key(&exec) {
                    return Err("stale_launch");
                }
            }
            if let Action::Grant(_, remember) = action {
                // Validate all reads and install the subscription BEFORE committing
                // consent. A failed subscription must never arm the next launch.
                let next = self.view(Some((exec, remember)))?;
                if self.deadline.is_none() {
                    self.source.listen(true)?;
                    self.deadline = Some(Instant::now() + Duration::from_millis(SAMPLE_MS));
                }
                self.ledger
                    .as_mut()
                    .ok_or("storage")?
                    .grant(exec, remember)?;
                return Ok(next);
            }
            if let Some(db) = &mut self.ledger {
                match action {
                    Action::Revoke(_) => db.revoke(exec.app, false)?,
                    Action::Delete(_) => db.revoke(exec.app, true)?,
                    _ => unreachable!(),
                }
            }
            self.update_timer()?;
        }
        self.view(None)
    }
    fn view(&self, pending: Option<(Execution, bool)>) -> Result<View> {
        let mut apps = Vec::new();
        for (&exec, (token, name)) in &self.choices {
            let (mode, seconds) = match &self.ledger {
                Some(db) if pending.is_some_and(|(e, _)| e == exec) || db.enabled(exec) => (
                    if pending
                        .filter(|(e, _)| *e == exec)
                        .map_or_else(|| db.remembered(exec.app), |(_, r)| r)
                    {
                        "remember"
                    } else {
                        "once"
                    },
                    db.totals(exec.app)?.get(&self.day).copied(),
                ),
                _ => ("off", None),
            };
            apps.push(Choice {
                token: token.clone(),
                name: name.clone(),
                mode,
                seconds,
            });
        }
        apps.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(View {
            status: "available",
            reason: None,
            apps,
            can_manage: self.ledger.is_some(),
        })
    }
    fn run(&mut self, rx: mpsc::Receiver<Request>) {
        loop {
            let request = match self.deadline {
                None => rx.recv().ok(),
                Some(due) => {
                    let wait = due.saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        if self.tick().is_err() {
                            break;
                        }
                        continue;
                    }
                    match rx.recv_timeout(wait) {
                        Ok(request) => Some(request),
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => None,
                    }
                }
            };
            let Some((action, reply)) = request else {
                break;
            };
            let result = self.handle(action);
            let stop = matches!(result,Err(e) if e!="stale_launch");
            let _ = reply.send(result);
            if stop {
                break;
            }
        }
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        if self.deadline.is_some() {
            let _ = self.source.listen(false);
        }
    }
}

#[tauri::command]
pub(crate) async fn activity_support(app: tauri::AppHandle) -> Result<View> {
    request(app, Action::Support).await
}
#[tauri::command]
pub(crate) async fn activity_grant(
    app: tauri::AppHandle,
    token: String,
    remember: bool,
) -> Result<View> {
    request(app, Action::Grant(token, remember)).await
}
#[tauri::command]
pub(crate) async fn activity_revoke(app: tauri::AppHandle, token: String) -> Result<View> {
    request(app, Action::Revoke(token)).await
}
#[tauri::command]
pub(crate) async fn activity_delete(app: tauri::AppHandle, token: String) -> Result<View> {
    request(app, Action::Delete(token)).await
}
#[tauri::command]
pub(crate) async fn activity_reset(app: tauri::AppHandle, erase: bool) -> Result<View> {
    request(app, Action::Reset(erase)).await
}
async fn request(app: tauri::AppHandle, action: Action) -> Result<View> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || app.state::<Host>().call(action))
        .await
        .map_err(|_| "worker")?
}
#[cfg(test)]
#[path = "activity_host_tests.rs"]
mod tests;
