pub(crate) mod evidence;
mod indexing;
mod overlap;
pub(crate) mod preferences;
pub(crate) use preferences::{RecordingOptions, RecordingPreferences};
mod settle;
mod split;
#[cfg(hhh_online)] #[rustfmt::skip] #[path = "online/runtime.rs"] mod online_ext;
use indexing::Preparation;
pub(crate) use overlap::ChooseResult;
mod work;
use hhh_core::{
    contract::validate_record,
    import::{ImportBatch, ImportReport},
    scope::Scope,
    store::{
        HistoryEdit, Store, database_root, matching_grant,
        migration::{rebind_v1, root_parts},
    },
    vault::{existing_project_key, project_key},
    watch::{PendingPage, Tracker, database_path},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc::{self, RecvTimeoutError, SyncSender},
    thread,
    time::Duration,
};
pub(crate) use work::Item;

type Result<T> = std::result::Result<T, &'static str>;

fn marker(filename: &str) -> Option<(&str, bool)> {
    let (id, mode) = filename.rsplit_once('.')?;
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return None;
    }
    match mode {
        "tracking" => Some((id, true)),
        "paused" => Some((id, false)),
        _ => None,
    }
}

// Use precisely the same path comparison at registration and rebind.
fn overlap(a: &Path, b: &Path) -> bool {
    match (root_parts(a), root_parts(b)) {
        (Ok(a), Ok(b)) => a.starts_with(&b) || b.starts_with(&a),
        _ => true,
    }
}

fn marker_valid(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() == 0 => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err("storage"),
    }
}

fn pause_registration(db: &Path) -> Result<()> {
    let paused = db.with_extension("paused");
    let tracking = db.with_extension("tracking");
    match (marker_valid(&paused)?, marker_valid(&tracking)?) {
        (false, true) => std::fs::rename(tracking, paused).map_err(|_| "storage"),
        (true, false) => Ok(()),
        _ => Err("storage"),
    }
}

pub(crate) fn write_export(path: &Path, bytes: &[u8]) -> Result<()> {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
    {
        return Err("export_extension");
    }
    let mut file = File::create_new(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "export_exists",
        _ => "storage",
    })?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| "storage")
}

#[derive(Clone, Serialize)]
pub(crate) struct View {
    id: String,
    name: String,
    tracking: bool,
    #[serde(rename = "startedAt")]
    started_at: Option<u64>,
    #[serde(rename = "elapsedMs")]
    elapsed_ms: u64,
    #[serde(rename = "scopeRevision")]
    scope_revision: u64,
    #[serde(rename = "splitParent", skip_serializing_if = "Option::is_none")]
    split_parent: Option<String>,
    #[serde(rename = "recordingPeers", skip_serializing_if = "Vec::is_empty")]
    recording_peers: Vec<String>,
    #[serde(rename = "importState")]
    import_state: Option<Value>,
    inventory: Option<Value>,
    index: Option<Value>,
    pending: usize,
    rows: Vec<Value>,
    error: Option<&'static str>,
}

struct Project {
    root: PathBuf,
    canonical: PathBuf,
    identity: String,
    db: PathBuf,
    tracker: Option<Tracker>,
    index: Preparation,
    // Saves were delivered, but the history could not be read after them.
    reread: bool,
    exclusions: Option<Vec<PathBuf>>,
    children: Vec<hhh_core::store::delegation::Delegation>,
    since: Option<std::time::Instant>,
    scan: std::sync::Arc<std::sync::atomic::AtomicU64>,
    // Only for automatic album reads following a successful restore. Never
    // serialized, shared across projects or extended by an access.
    startup: Option<StartupKey>,
    importing: ImportState,
    view: View,
}

struct StartupKey {
    loaded: std::time::SystemTime,
    key: zeroize::Zeroizing<[u8; 32]>,
}

impl StartupKey {
    fn expired(&self) -> bool {
        // Include sleep and fail closed if the wall clock went backwards.
        !self
            .loaded
            .elapsed()
            .is_ok_and(|d| d < Duration::from_secs(30))
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HistoryCommand {
    project: String,
    pub(crate) kind: String,
    #[serde(skip)]
    pub(crate) picked: Option<PathBuf>,
    earlier: Option<i64>,
    later: Option<i64>,
    day: Option<String>,
    day_source: Option<String>,
    revision: Option<usize>,
    middle_revision: Option<usize>,
    #[serde(default)]
    exclusions: Vec<PathBuf>,
}

#[derive(Default)]
struct ImportState {
    stopped: bool,
    batch: Option<ImportBatch>,
    report: ImportReport,
    resume_report: Option<ImportReport>,
    single_file: bool,
    error: Option<&'static str>,
}

impl Project {
    fn invalidate_scope(&mut self) {
        self.exclusions = None;
        self.view.scope_revision += 1;
        self.scan.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    fn verified_scope(&self) -> Result<Scope> {
        self.check_children()?;
        let scope = Scope::new(&self.root, &[])?;
        if scope.root_identity()? != self.identity {
            return Err("root_changed");
        }
        Ok(scope)
    }

    fn check_folder(&self) -> Result<()> {
        self.check_folder_using(existing_project_key)
    }

    fn check_folder_using(&self, key_for: impl FnOnce(&Path) -> Result<[u8; 32]>) -> Result<()> {
        let scope = self.verified_scope()?;
        if database_path(&self.root)? != self.db
            && !matching_grant(&self.db, key_for(&self.db)?, &scope)?.1
        {
            return Err("root_mismatch");
        }
        Ok(())
    }

    // History can be displayed before background preparation completes.
    fn load_history(&mut self, store: &Store, reopened: bool) -> Result<()> {
        self.exclusions = Some(store.exclusions()?);
        self.children = store.delegations()?;
        self.view.rows = store.rows()?;
        self.importing.resume_report = store.import_progress()?;
        if reopened {
            self.importing.report = self
                .importing
                .resume_report
                .clone()
                .or(store.last_folder_import()?)
                .unwrap_or_default();
        }
        Ok(())
    }
    fn begin_import(&mut self, exclusions: &[PathBuf], picked: Option<&Path>) -> Result<()> {
        if self.importing.batch.is_some() {
            return Err("busy");
        }
        if self.tracker.is_some() && !exclusions.is_empty() {
            return Err("pause_required");
        }
        self.check_folder()?;
        let key = project_key(&self.db)?;
        if !exclusions.is_empty() {
            self.invalidate_scope()
        }
        let batch = if let Some(path) = picked {
            ImportBatch::one(&self.root, &self.db, key, exclusions, &self.identity, path)
        } else {
            ImportBatch::open_paged(&self.root, &self.db, key, exclusions, &self.identity)
        };
        if !exclusions.is_empty() {
            // The grant may have changed before enumeration failed. Do not
            // leave stale paths or comparisons in the next desktop snapshot.
            self.view.rows.clear();
            self.importing = ImportState::default();
            if self.db.is_file() {
                self.load_history(&Store::open(&self.db, &self.root, key)?, true)?;
            }
        }
        let batch = batch?;
        self.exclusions = Some(batch.exclusions());
        // Import-only projects must reopen without activating observation.
        if self.tracker.is_none() {
            let marker = self.db.with_extension("paused");
            if !marker.try_exists().map_err(|_| "storage")? {
                File::create_new(marker).map_err(|_| "storage")?;
            }
        }
        self.importing = ImportState {
            stopped: false,
            single_file: picked.is_some(),
            resume_report: None,
            report: if batch.enumerating() {
                self.importing.resume_report.clone().unwrap_or_default()
            } else {
                batch.report.clone()
            },
            batch: Some(batch),
            error: None,
        };
        Ok(())
    }
    fn finish_import(&mut self, error: Option<&'static str>) {
        self.importing.batch = None;
        self.importing.error = error;
        let result = self
            .check_folder()
            .and_then(|_| Store::open(&self.db, &self.root, existing_project_key(&self.db)?))
            .and_then(|store| self.load_history(&store, false));
        if let Err(reason) = result {
            self.importing.error = Some(reason);
        }
    }
    fn advance_import(&mut self) {
        let Some(batch) = self.importing.batch.as_mut() else {
            return;
        };
        let outcome = batch.step_background();
        self.importing
            .report
            .counts
            .clone_from(&batch.report.counts);
        if !batch.enumerating() {
            self.importing.report = batch.report.clone();
        }
        match outcome {
            Ok(true) => (),
            Ok(false) => self.finish_import(None),
            Err(e) => self.finish_import(Some(e)),
        }
    }
    fn edit_import(&mut self, input: HistoryCommand) -> Result<()> {
        if self.importing.batch.is_some() {
            return Err("busy");
        }
        self.check_folder()?;
        if !self.db.is_file() {
            return Err("unknown_record");
        }
        let mut store = Store::open(&self.db, &self.root, existing_project_key(&self.db)?)?;
        self.apply_edit(&mut store, input)
    }

    fn apply_edit(&mut self, store: &mut Store, input: HistoryCommand) -> Result<()> {
        let later = input.later.ok_or("invalid")?;
        match input.kind.as_str() {
            "insert" | "link" | "separate" | "date" | "undo_history" => {
                let action = match input.kind.as_str() {
                    "link" => HistoryEdit::Link(input.earlier.ok_or("invalid_link")?),
                    "insert" => HistoryEdit::Insert {
                        middle: input.earlier.ok_or("invalid_link")?,
                        middle_revision: input.middle_revision.ok_or("stale")?,
                    },
                    "separate" => HistoryEdit::Separate,
                    "date" => HistoryEdit::Date(input.day.as_deref(), input.day_source.as_deref()),
                    _ => HistoryEdit::Undo,
                };
                store.edit_history(later, Some(input.revision.ok_or("stale")?), action)?;
            }
            "live_separate" => store.correct(later, hhh_core::store::Correction::Separate)?,
            "live_restore" => store.correct(later, hhh_core::store::Correction::Restore)?,
            "live_link" => store.correct(
                later,
                hhh_core::store::Correction::Link(input.earlier.ok_or("invalid_link")?),
            )?,
            _ => return Err("invalid"),
        }
        self.view.rows = store.rows()?;
        Ok(())
    }
}

impl Project {
    fn new(root: PathBuf) -> Result<Self> {
        Self::new_in(root, database_path)
    }
    /// [`Project::new`] with the database location chosen by `db_for`.
    fn new_in(root: PathBuf, db_for: impl FnOnce(&Path) -> Result<PathBuf>) -> Result<Self> {
        // Validate the selected path via Scope before resolving links for overlap checks.
        let identity = Scope::new(&root, &[])?.root_identity()?;
        let db = db_for(&root)?;
        let canonical = root.canonicalize().map_err(|_| "scope")?;
        let id = db
            .file_stem()
            .and_then(|n| n.to_str())
            .ok_or("storage")?
            .to_owned();
        let name = root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("프로젝트")
            .to_owned();
        Ok(Self {
            root,
            canonical,
            identity,
            db,
            tracker: None,
            index: Default::default(),
            reread: false,
            exclusions: Some(vec![]),
            children: vec![],
            since: None,
            scan: Default::default(),
            startup: None,
            importing: ImportState::default(),
            view: View {
                id,
                name,
                tracking: false,
                started_at: None,
                elapsed_ms: 0,
                scope_revision: 0,
                split_parent: None,
                recording_peers: vec![],
                import_state: None,
                inventory: None,
                index: None,
                pending: 0,
                rows: vec![],
                error: None,
            },
        })
    }

    fn start(&mut self) -> Result<()> {
        if self.tracker.is_some() || self.importing.batch.is_some() {
            return Err("busy");
        }
        self.startup = None;
        self.verified_scope()?;
        self.scan.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.set_mode("paused", "tracking")?;
        // Use a single cutover timestamp before publishing the staged batch.
        // New notifications while SQLite commits belong to this session.
        let since = std::time::Instant::now();
        let at = crate::now_ms();
        let activation = (|| {
            let t = self.index.warm.as_mut().ok_or("index")?;
            t.activate_recording()?;
            t.rows()
        })();
        let rows = match activation {
            Ok(rows) => rows,
            Err(e) => {
                self.set_mode("tracking", "paused")
                    .map_err(|_| "pause_storage")?;
                return Err(e);
            }
        };
        let tracker = self.index.warm.take().ok_or("index")?;
        self.view.pending = tracker.pending();
        self.view.rows = rows;
        self.exclusions = Some(tracker.exclusions());
        self.since = Some(since);
        self.view.started_at = Some(at);
        self.view.elapsed_ms = 0;
        self.view.tracking = true;
        self.view.error = None;
        self.tracker = Some(tracker);
        Ok(())
    }

    fn pause(&mut self) -> Result<()> {
        let mut error = None;
        let mut tracker = self.tracker.take();
        // No step follows. Learn now whether the last saves failed, and read
        // the history if the last step could not.
        if let Some(t) = &mut tracker {
            error = t.take_failure();
            if self.reread {
                match t.rows() {
                    Ok(rows) => {
                        self.view.rows = rows;
                        self.reread = false;
                    }
                    Err(e) => error = error.or(Some(e)),
                }
            }
        }
        let parked = tracker
            .filter(|_| error.is_none())
            .and_then(|mut t| t.park_recording().ok().map(|_| t));
        self.stop(error);
        self.set_mode("tracking", "paused").map_err(|_| {
            self.view.error = Some("pause_storage");
            "pause_storage"
        })?;
        self.index.warm = parked;
        Ok(())
    }

    fn set_mode(&self, old: &str, new: &str) -> Result<()> {
        // An empty file is the entire preference. Rename commits a mode change atomically.
        let before = self.db.with_extension(old);
        let after = self.db.with_extension(new);
        let exists = marker_valid(&after)?;
        if marker_valid(&before)? {
            if exists {
                return Err("storage");
            }
            std::fs::rename(before, after).map_err(|_| "storage")?;
        } else if !exists {
            if new == "paused" {
                return Err("not_tracking");
            }
            File::create_new(after).map_err(|_| "storage")?;
        }
        Ok(())
    }

    fn stop(&mut self, error: Option<&'static str>) {
        if let Some(start) = self.since.take() {
            self.view.elapsed_ms = start.elapsed().as_millis() as u64;
        }
        self.tracker = None;
        self.index = Preparation::default();
        self.startup = None;
        self.view.error = error;
        self.view.pending = 0;
        self.view.tracking = false;
    }

    fn expire_startup(&mut self) {
        if self.startup.as_ref().is_some_and(StartupKey::expired) {
            self.startup = None;
        }
    }

    /// One tracker step. Returns every version it committed, in order. The
    /// history is read again once, however many files were saved together.
    fn tick(&mut self) -> Result<Vec<hhh_core::watch::Saved>> {
        self.step(|tracker| tracker.tick_batch(Duration::ZERO))
    }

    fn step(
        &mut self,
        work: impl FnOnce(&mut Tracker) -> Result<Vec<hhh_core::watch::Saved>>,
    ) -> Result<Vec<hhh_core::watch::Saved>> {
        self.expire_startup();
        let mut saved = Vec::new();
        if let Some(tracker) = &mut self.tracker {
            saved = work(tracker)?;
            self.reread |= !saved.is_empty() | tracker.location_changed();
            if self.reread {
                match tracker.rows() {
                    Ok(rows) => {
                        self.view.rows = rows;
                        self.reread = false;
                    }
                    // The caller links the committed saves first. The next
                    // step or a pause reads again and reports a lasting error.
                    Err(_) if !saved.is_empty() => {}
                    Err(error) => return Err(error),
                }
            }
            self.view.pending = tracker.pending();
            self.view.error = tracker.issues().first().copied();
        }
        Ok(saved)
    }
}

/// What the start gate decides on. Stopping, pausing, saving and recovery
/// never ask it.
// Only another edition and the tests read the fields.
#[allow(dead_code)]
pub(crate) enum Start<'a> {
    /// A start, or a resume of the paused `session`, is asked for. It waits
    /// for the index, and the gate is asked again before it runs.
    Request {
        project: &'a str,
        session: Option<&'a str>,
    },
    /// `session` of `project` begins or returns to running from about `at`
    /// as soon as the gate allows it. Nothing records before this.
    Run {
        project: &'a str,
        session: &'a str,
        at: u64,
    },
    /// An import of past files is about to begin.
    Import { project: &'a str },
}

/// Decides on the host thread, right before the change, whether a [`Start`]
/// goes ahead; an error is the reason it does not and goes back to the
/// screen as is. Without a gate every start goes ahead.
pub(crate) type StartGate = Box<dyn Fn(&Projects, &Start<'_>) -> Result<()> + Send>;

#[derive(Default)]
pub(crate) struct Projects {
    pub(crate) journal: crate::journal::Journal,
    pub(crate) sessions: crate::app_sessions::consent::Consent,
    pub(crate) media: crate::media::hub::Hub,
    items: Vec<Project>,
    offer: Option<split::Offer>,
    splitting: Option<String>,
    requests: std::collections::VecDeque<(String, String, Result<()>)>,
    cursor: usize,
    unavailable: std::collections::BTreeSet<String>,
    gate: Option<StartGate>,
    recording_owner: Option<preferences::Owner>,
    undo_recording: Option<preferences::Undo>,
}

impl Projects {
    /// Sets the gate every start asks. Another edition sets one.
    #[allow(dead_code)]
    pub(crate) fn set_start_gate(&mut self, gate: StartGate) {
        self.gate = Some(gate);
    }
    fn allow(&self, start: Start<'_>) -> Result<()> {
        self.gate.as_ref().map_or(Ok(()), |gate| gate(self, &start))
    }
    /// Reads the journal saved in the app session store once the store opens,
    /// at launch or later, for example after a declined keychain prompt.
    pub(crate) fn load_journal(&mut self) {
        if self.sessions.take_opened()
            && let Some(store) = self.sessions.existing()
        {
            if self.journal.load(store).is_err() {
                self.journal.error = true
            }
            self.journal.revision += 1;
        }
    }
    /// Opens the app session store, reading its saved journal before anything
    /// new is written so earlier sessions and settings are kept.
    pub(crate) fn store(&mut self) -> Result<&crate::app_sessions::store::Store> {
        self.sessions.storage()?;
        self.load_journal();
        self.sessions.existing().ok_or("storage")
    }
    // Rotate the first chance to claim a shared slot without changing display order.
    fn service_round(&mut self) {
        self.load_journal();
        self.withdraw_lost(false);
        self.journal_tick();
        self.prepare_round();
        self.sessions.retain(|id| {
            self.items
                .iter()
                .any(|p| p.view.id == id && p.view.tracking)
        });
        // A tracker can fail or disappear before journal_tick notices.
        // Close a running session's gates immediately in that case. An idle
        // or paused folder may be choosing a window for its next start:
        // blocking it on every round would invalidate the picker's epoch.
        for (id, session) in &self.journal.active {
            if session.state == crate::journal::Phase::Running
                && !self
                    .items
                    .iter()
                    .any(|p| p.view.id == *id && p.view.tracking)
            {
                self.media.block(id, crate::media::run::GapReason::Paused);
            }
        }
        let n = self.items.len();
        if n == 0 {
            return;
        }
        let start = self.cursor % n;
        self.cursor = (start + 1) % n;
        for offset in 0..n {
            let index = (start + offset) % n;
            let p = &mut self.items[index];
            match p.tick() {
                Err(error) => p.stop(Some(error)),
                Ok(saved) => self.link_rows(index, &saved),
            }
        }
        for offset in 0..n {
            self.items[(start + offset) % n].advance_import();
        }
    }
    fn delay(&self) -> Duration {
        // An idle project still needs to pull native hints. Ready completions
        // and simultaneous checks do not each incur a 100 ms host round-trip.
        self.items
            .iter()
            .fold(Duration::from_millis(100), |wait, p| {
                let wait = if p.importing.batch.is_some() {
                    wait.min(Duration::from_millis(10))
                } else {
                    wait
                };
                p.tracker
                    .as_ref()
                    .or_else(|| p.index.warm.as_ref().filter(|t| !t.prepared()))
                    .map_or(wait, |t| wait.min(t.next_wake()))
            })
    }

    // No pending result may reach a writer after the approved directory
    // disappears. Drop both owners, including their in-flight workers.
    fn withdraw_lost(&mut self, selecting: bool) {
        self.items.retain_mut(|p| {
            // A paused registration does not poll its old filesystem. Recheck
            // it only on explicit selection or when an attempted open failed.
            if !selecting
                && p.tracker.is_none()
                && p.importing.batch.is_none()
                && !matches!(
                    p.view.error,
                    Some(
                        "root_changed"
                            | "outside_scope"
                            | "unavailable"
                            | "folder_unavailable"
                            | "network_folder"
                            | "pause_storage"
                    )
                )
            {
                return true;
            }
            if p.verified_scope().is_ok() {
                return true;
            }
            p.stop(Some("root_changed"));
            p.importing.batch = None;
            if marker_valid(&p.db.with_extension("tracking")) != Ok(false)
                || marker_valid(&p.db.with_extension("paused")) != Ok(false)
            {
                if pause_registration(&p.db).is_err() {
                    p.view.error = Some("pause_storage");
                    p.view.rows.clear();
                    return true;
                }
                self.unavailable.insert(p.view.id.clone());
            }
            false
        });
    }

    fn restore(&mut self, directory: &Path) {
        // A crash can leave a tracking marker. Reopen the history without
        // resuming the interrupted session.
        if let Ok(entries) = std::fs::read_dir(directory) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_str()
                    .and_then(marker)
                    .is_some_and(|(_, active)| active)
                {
                    let db = entry.path().with_extension("sqlite");
                    let _ = pause_registration(&db);
                }
            }
        }
        self.restore_with(directory, existing_project_key, Project::new);
    }

    fn restore_with(
        &mut self,
        directory: &Path,
        key_for: impl Fn(&Path) -> Result<[u8; 32]>,
        select: impl Fn(PathBuf) -> Result<Project>,
    ) {
        let files = match std::fs::read_dir(directory) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                self.unavailable.insert(String::new());
                return;
            }
        };
        for entry in files {
            let Ok(entry) = entry else {
                self.unavailable.insert(String::new());
                continue;
            };
            let filename = entry.file_name();
            let Some((id, active)) = filename.to_str().and_then(marker) else {
                continue;
            };
            if active
                && entry
                    .path()
                    .with_extension("paused")
                    .try_exists()
                    .unwrap_or(false)
            {
                // A paused marker takes precedence even after an interrupted transition.
                continue;
            }
            let db = entry.path().with_extension("sqlite");
            if marker_valid(&entry.path()) != Ok(true)
                || !db.symlink_metadata().is_ok_and(|m| m.is_file())
                || key_for(&db)
                    .and_then(|key| self.reopen(&db, active, key, &select))
                    .is_err()
            {
                self.unavailable.insert(id.to_owned());
            }
        }
        self.recover_children(directory, &key_for, &select);
    }

    fn reopen(
        &mut self,
        db: &Path,
        active: bool,
        key: [u8; 32],
        select: impl Fn(PathBuf) -> Result<Project>,
    ) -> Result<()> {
        // No CLI-only databases are activated. The encrypted grant must resolve
        // back to the exact database whose desktop marker we found.
        let root = database_root(db, key)?;
        let verified = (|| {
            let project = select(root)?;
            let scope = project.verified_scope()?;
            let (_, rebound) = matching_grant(db, key, &scope)?;
            Ok((project, rebound))
        })();
        let (mut project, rebound) = match verified {
            Ok(pair) => pair,
            Err(error) => {
                if active {
                    pause_registration(db)?;
                }
                return Err(error);
            }
        };
        if project.db != db {
            if !rebound || project.db.parent() != db.parent() {
                return Err("root_mismatch");
            }
            project.db = db.to_owned();
            project.view.id = db
                .file_stem()
                .and_then(|v| v.to_str())
                .ok_or("storage")?
                .to_owned();
        }
        if active {
            pause_registration(db)?;
        }
        let result = Store::open(db, &project.root, key)
            .and_then(|store| project.load_history(&store, true));
        if let Err(error) = result {
            project.invalidate_scope();
            project.stop(Some(error));
        } else {
            if !project.view.tracking {
                project.index = Preparation::queued();
            }
            project.startup = Some(StartupKey {
                loaded: std::time::SystemTime::now(),
                key: zeroize::Zeroizing::new(key),
            });
        }
        self.link_restored_history(&mut project)?;
        self.items.push(project);
        Ok(())
    }

    fn check(&self, project: &Project) -> Result<()> {
        if self.items.iter().any(|p| {
            p.identity == project.identity
                || overlap(&p.canonical, &project.canonical) && !p.owns(project) && !project.owns(p)
        }) {
            return Err("nested_root");
        }
        Ok(())
    }

    pub(crate) fn reconnect(&mut self, root: PathBuf) -> Result<String> {
        let project = Project::new(root)?;
        self.reconnect_selected(project, existing_project_key)
    }

    fn reconnect_selected(
        &mut self,
        mut project: Project,
        key_for: impl Fn(&Path) -> Result<[u8; 32]>,
    ) -> Result<String> {
        self.withdraw_lost(true);
        let scope = project.verified_scope()?;
        let mut others = Vec::new();
        let directory = project.db.parent().ok_or("storage")?;
        let mut candidate = None;
        for id in &self.unavailable {
            if id.is_empty() {
                continue;
            }
            let db = directory.join(format!("{id}.sqlite"));
            if !db.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err("storage");
            }
            let key = key_for(&db)?;
            let epoch = match matching_grant(&db, key, &scope) {
                Ok((epoch, _)) => epoch,
                Err("root_changed") => {
                    others.push(database_root(&db, key)?);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if candidate.is_some() {
                return Err("ambiguous");
            }
            candidate = Some((id.clone(), db, key, epoch));
        }
        let (id, db, key, epoch) = candidate.ok_or("root_changed")?;
        if project.db != db {
            match project.db.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Ok(_) => return Err("overlap"),
                Err(_) => return Err("storage"),
            }
        }
        if project.db == db && project.root == database_root(&db, key)? {
            let store = Store::open(&db, &project.root, key)?;
            project.exclusions = Some(store.exclusions()?);
            project.children = store.delegations()?;
            project.check_children()?;
        }
        self.check(&project)?;
        others.extend(
            self.items
                .iter()
                .filter(|other| !project.owns(other) && !other.owns(&project))
                .map(|other| other.canonical.clone()),
        );
        if others.iter().any(|p| overlap(p, &project.canonical)) {
            return Err("nested_root");
        }
        // Pause before changing the grant. This durable choice also covers
        // a crash after SQLite commits but before the UI sees the new path.
        pause_registration(&db)?;
        #[cfg(test)]
        reconnection::checkpoint(&db, "before");
        let backup = db.with_extension(format!("{}.recovery", uuid::Uuid::new_v4()));
        let committed = rebind_v1(&db, &backup, key, epoch, &scope, &others)?;
        #[cfg(test)]
        reconnection::checkpoint(&db, "after");
        if database_root(&db, key)? != project.root
            || matching_grant(&db, key, &project.verified_scope()?)? != (committed, true)
        {
            return Err("stale");
        }
        project.load_history(&Store::open(&db, &project.root, key)?, true)?;
        project.verified_scope()?;
        project.db = db;
        project.view.id = id.clone();
        self.unavailable.remove(&id);
        project.index = Preparation::queued();
        self.items.push(project);
        Ok(id)
    }

    // A fresh selection must not bypass reconnect by using the old
    // pathname (different directory) or the old identity (different path).
    fn check_unavailable(
        &self,
        project: &Project,
        key_for: impl Fn(&Path) -> Result<[u8; 32]>,
    ) -> Result<()> {
        let scope = project.verified_scope()?;
        let directory = project.db.parent().ok_or("storage")?;
        for id in self.unavailable.iter().filter(|id| !id.is_empty()) {
            if *id == project.view.id {
                return Err("root_changed");
            }
            let db = directory.join(format!("{id}.sqlite"));
            if !db.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err("storage");
            }
            let key = key_for(&db)?;
            match matching_grant(&db, key, &scope) {
                Ok(_) => return Err("root_changed"),
                Err("root_changed") => (),
                Err(e) => return Err(e),
            }
            if overlap(&database_root(&db, key)?, &project.canonical) {
                return Err("nested_root");
            }
        }
        Ok(())
    }

    pub(crate) fn choose(&mut self, root: PathBuf) -> Result<ChooseResult> {
        self.offer = None;
        self.withdraw_lost(true);
        let mut project = Project::new(root)?;
        let id = project.view.id.clone();
        if let Some(existing) = self
            .items
            .iter()
            .find(|p| p.canonical == project.canonical && p.identity == project.identity)
        {
            return Ok(ChooseResult::Id(existing.view.id.clone()));
        }
        if let Some(existing) = self.items.iter().find(|p| p.view.id == id) {
            return if project.identity == existing.identity {
                Ok(ChooseResult::Id(id))
            } else {
                Err("root_changed")
            };
        }
        if let Some(mut conflict) = overlap::classify_overlap(&project, &self.items)? {
            self.check_unavailable(&project, existing_project_key)?;
            self.offer_split(&project, &mut conflict)?;
            return Ok(ChooseResult::Conflict(conflict));
        }
        self.check_unavailable(&project, existing_project_key)?;
        let key = if project.db.try_exists().map_err(|_| "storage")? {
            existing_project_key(&project.db)?
        } else {
            project_key(&project.db)?
        };
        project.register(key)?;
        self.items.push(project);
        Ok(ChooseResult::Id(id))
    }

    pub(crate) fn tracking(&mut self, id: &str, enabled: bool) -> Result<()> {
        if enabled {
            self.check_recording_peers(id)?;
        }
        let p = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if enabled { p.start() } else { p.pause() }
    }

    pub(crate) fn import(&mut self, input: HistoryCommand) -> Result<Value> {
        if matches!(input.kind.as_str(), "start" | "pick") {
            self.check_recording_peers(&input.project)?;
            self.allow(Start::Import {
                project: &input.project,
            })?;
        }
        if self.splitting.as_ref() == Some(&input.project) {
            return Err("busy");
        }
        let project = self
            .items
            .iter_mut()
            .find(|p| p.view.id == input.project)
            .ok_or("unknown_project")?;
        if !matches!(input.kind.as_str(), "status" | "stop") {
            project.invalidate_index()?;
        }
        match input.kind.as_str() {
            "start" => project.begin_import(&input.exclusions, None)?,
            "pick" => project.begin_import(
                &input.exclusions,
                Some(input.picked.as_deref().ok_or("invalid")?),
            )?,
            "status" => (),
            "stop" => {
                if project.importing.batch.is_some() {
                    project.importing.stopped = true;
                    project.finish_import(None)
                }
            }
            "insert" | "link" | "separate" | "date" | "undo_history" | "live_separate"
            | "live_restore" | "live_link" => project.edit_import(input)?,
            _ => return Err("invalid"),
        }
        let state = &project.importing;
        Ok(serde_json::json!({
            "enumerating":state.batch.as_ref().is_some_and(ImportBatch::enumerating),
            "stopped":state.stopped,"running":state.batch.is_some(),"report":state.report,"error":state.error,
            "single_file":state.single_file,
            "resumable":state.resume_report.is_some(),"resume_report":state.resume_report
        }))
    }

    pub(crate) fn inspection(&self, id: &str, row_id: i64) -> Result<hhh_core::watch::Inspection> {
        let project = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        let row = project
            .view
            .rows
            .iter()
            .find(|r| r["id"] == row_id)
            .ok_or("unknown_record")?;
        project.tracker.as_ref().ok_or("not_tracking")?.inspection(
            row.get("currentRelative")
                .unwrap_or(&row["relative"])
                .as_str()
                .ok_or("unknown_record")?,
            row_id,
        )
    }
    pub(crate) fn verify_inspection(
        &self,
        id: &str,
        row_id: i64,
        task: hhh_core::watch::Inspection,
    ) -> Result<()> {
        self.items
            .iter()
            .find(|p| p.view.id == id)
            .and_then(|p| p.tracker.as_ref())
            .ok_or("not_tracking")?
            .verify_inspection(&task, row_id)
    }
    pub(crate) fn comparison_policy(&mut self, id: &str, action: &str) -> Result<bool> {
        let mut store = self.album(
            id,
            if action == "read" { "list" } else { "policy" },
            hhh_core::vault::existing_project_key,
        )?;
        let keep = match action {
            "read" => return store.retain_regions(),
            "enable" => true,
            "disable" => false,
            "erase" => store.retain_regions()?,
            _ => return Err("invalid"),
        };
        store.set_region_retention(keep, action == "erase")?;
        let p = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        // Fail closed if a projection cannot be refreshed after revocation.
        for row in &mut p.view.rows {
            if let Some(item) = row.as_object_mut() {
                item.remove("detail_v2");
            }
        }
        p.view.rows = store.rows()?;
        Ok(keep)
    }
    pub(crate) fn album(
        &mut self,
        id: &str,
        op: &str,
        key_for: impl FnOnce(&Path) -> Result<[u8; 32]>,
    ) -> Result<Store> {
        let project = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        project.expire_startup();
        project.verified_scope()?;
        if !project.db.symlink_metadata().is_ok_and(|m| m.is_file()) {
            project.startup = None;
            return Err("storage");
        }
        let key = match (&project.startup, op) {
            (Some(cached), "list" | "image") => *cached.key,
            _ => {
                project.startup = None;
                key_for(&project.db)?
            }
        };
        project.check_folder_using(|_| Ok(key))?;
        Store::open(&project.db, &project.root, key)
    }
    pub(crate) fn report_check(&self, id: &str, destination: Option<&Path>) -> Result<()> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("report_invalid")?;
        if self.journal.error || p.view.error.is_some() {
            return Err("report_storage");
        }
        if self.journal.active.contains_key(id)
            || p.view.tracking
            || p.importing.batch.is_some()
            || p.view.pending > 0
            || p.index.request.is_some()
            || self.splitting.is_some()
            || p.index.status().is_some_and(|s| {
                matches!(s["state"].as_str(), Some("failed" | "queued" | "indexing"))
            })
        {
            return Err("report_busy");
        }
        if let Some(path) = destination {
            let parts = root_parts(path).map_err(|_| "report_storage")?;
            for other in &self.items {
                if parts.starts_with(&root_parts(&other.root).map_err(|_| "report_storage")?) {
                    return Err("report_folder");
                }
            }
        }
        Ok(())
    }
    pub(crate) fn history_database(&self, id: &str) -> Result<PathBuf> {
        self.items
            .iter()
            .find(|p| p.view.id == id)
            .map(|p| p.db.clone())
            .ok_or("unknown_project")
    }

    pub(crate) fn pending_page(
        &self,
        id: &str,
        path: &Path,
        after: Option<&Path>,
        count_only: bool,
    ) -> Result<PendingPage> {
        let project = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        Ok(project
            .tracker
            .as_ref()
            .map(|tracker| tracker.pending_page(path, after, count_only))
            .unwrap_or_default())
    }

    pub(crate) fn forget_comparison(&mut self, id: &str, ext: &str) {
        let Some(project) = self.items.iter_mut().find(|p| p.view.id == id) else {
            return;
        };
        let key = format!("optional_format_{ext}");
        for row in &mut project.view.rows {
            if let Some(facts) = row
                .get_mut("detail_v2")
                .and_then(|d| d.get_mut("facts"))
                .and_then(|v| v.as_object_mut())
                && facts.contains_key(&key)
            {
                facts.retain(|name, _| !name.starts_with("optional_"));
                if facts.is_empty()
                    && let Some(item) = row.as_object_mut()
                {
                    item.remove("detail_v2");
                }
            }
        }
    }
    pub(crate) fn reset_preparation(&mut self, id: &str, clear: bool) -> Result<()> {
        if self.splitting.as_deref() == Some(id) {
            return Err("busy");
        }
        let p = self
            .items
            .iter_mut()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if p.tracker.is_some() || p.index.request.is_some() || p.importing.batch.is_some() {
            return Err("busy");
        }
        if let Some(t) = p.index.warm.as_mut() {
            t.release_inventory();
        }
        p.invalidate_index()?;
        p.index.queued = !clear;
        p.index.cleared = clear;
        p.view.error = None;
        Ok(())
    }
    pub(crate) fn index_access(
        &self,
        id: &str,
        revision: u64,
        write: bool,
    ) -> Result<(PathBuf, [u8; 32], u64)> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if p.view.scope_revision != revision {
            return Err("stale");
        }
        if write && p.tracker.is_some() {
            return Err("busy");
        }
        p.check_folder()?;
        let key = project_key(&p.db)?;
        let token = if write {
            p.scan.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
        } else {
            0
        };
        Ok((p.db.clone(), key, token))
    }
    pub(crate) fn folder(
        &self,
        id: &str,
        revision: u64,
        additions: Vec<PathBuf>,
    ) -> Result<(Scope, std::sync::Arc<std::sync::atomic::AtomicU64>)> {
        let p = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        if p.view.scope_revision != revision {
            return Err("stale");
        }
        p.check_children()?;
        let mut excluded = p.exclusions.clone().ok_or("scope")?;
        excluded.extend(additions);
        let scope = Scope::new(&p.root, &excluded)?;
        if scope.root_identity()? != p.identity {
            return Err("root_changed");
        }
        Ok((scope, p.scan.clone()))
    }

    pub(crate) fn views(&self) -> (Vec<View>, bool) {
        let parents: std::collections::BTreeMap<_, _> = self
            .items
            .iter()
            .flat_map(|p| p.children.iter().map(|d| (&d.child_id, &p.view.name)))
            .collect();
        (
            self.items.iter().map(|p| {
                let mut v = p.view.clone();v.split_parent=parents.get(&p.view.id).copied().cloned();v.inventory=p.tracker.as_ref().or(p.index.warm.as_ref()).and_then(Tracker::inventory).or_else(|| p.index.kept());v.index=p.index.status();
                if let Some(start) = p.since {
                    v.elapsed_ms = start.elapsed().as_millis() as u64;
                }
                let i = &p.importing;
                if i.batch.is_some() || i.stopped || i.error.is_some() || i.report.counts.is_some() || i.report.total > 0 {
                    v.import_state = Some(serde_json::json!({
                        "running": i.batch.is_some(), "report": i.report, "error": i.error,
                        "single_file": i.single_file, "resumable": i.resume_report.is_some(),
                        "stopped": i.stopped, "enumerating": i.batch.as_ref().is_some_and(ImportBatch::enumerating)
                    }));
                }
                v
            }).collect(),
            !self.unavailable.is_empty(),
        )
    }

    pub(crate) fn export(&self, id: &str, row_id: i64) -> Result<Vec<u8>> {
        let project = self
            .items
            .iter()
            .find(|p| p.view.id == id)
            .ok_or("unknown_project")?;
        let row = project
            .view
            .rows
            .iter()
            .find(|r| r["id"] == row_id)
            .ok_or("unknown_record")?;
        let mut record = row["record"].clone();
        hhh_core::project_record::omit_private_time(&mut record["observation"]);
        let bytes = serde_json::to_vec_pretty(&record).map_err(|_| "invalid")?;
        validate_record(&bytes)?;
        Ok(bytes)
    }
}

#[derive(Serialize)]
pub(crate) struct StorageReport {
    current: hhh_core::store::migration::ReadStatus,
    staged: Option<hhh_core::store::migration::ReadStatus>,
    staged_state: Option<hhh_core::store::migration::CopyState>,
}

// The IPC caller supplies only a registered project ID. Inspect the host's
// database and the optional sibling upgrade copy using the original key.
// Keep credential access and the integrity scan off the watcher thread.
pub(crate) fn storage_report(
    db: &Path,
    key_for: impl FnOnce(&Path) -> Result<[u8; 32]>,
) -> Result<Option<StorageReport>> {
    use hhh_core::store::migration::read_status;
    fn present(path: &Path) -> Result<bool> {
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            _ => Err("storage"),
        }
    }
    if !present(db)? {
        return Ok(None);
    }
    let key = key_for(db)?;
    let current = read_status(db, key)?;
    let copy = db.with_extension("upgrade");
    if current.schema == 1 && present(&copy)? {
        let (current, staged, state) = hhh_core::store::migration::staged_status(db, &copy, key)?;
        return Ok(Some(StorageReport {
            current,
            staged: Some(staged),
            staged_state: Some(state),
        }));
    }
    Ok(Some(StorageReport {
        current,
        staged: None,
        staged_state: None,
    }))
}

type Request = Box<dyn FnOnce(&mut Projects) + Send>;

/// Only this thread touches trackers and their SQLite connections.
pub(crate) struct Host(SyncSender<Request>);

impl Host {
    pub(crate) fn launch(
        directory: PathBuf,
        media: Option<crate::media::service::Link>,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Request>(16);
        // Prepare the shared store before other startup services can write to it.
        let directory_error = hhh_core::watch::create_records_dir(&directory).is_err();
        thread::Builder::new()
            .name("hhh-tracking".into())
            .spawn(move || {
                hhh_core::watch::run_observer(|| {
                    let mut projects = Projects {
                        media: crate::media::hub::Hub::linked(media),
                        ..Projects::default()
                    };
                    if directory_error {
                        projects.journal.error = true;
                    }
                    projects.restore(&directory);
                    projects
                        .sessions
                        .init(directory.with_file_name("app-sessions.sqlite"));
                    projects.journal.supported = cfg!(any(target_os = "macos", windows));
                    projects.load_journal();
                    for p in &mut projects.items {
                        if p.view.tracking {
                            let _ = p.pause();
                        }
                    }
                    loop {
                        match rx.recv_timeout(projects.delay()) {
                            Ok(action) => action(&mut projects),
                            Err(RecvTimeoutError::Timeout) => (),
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                        projects.service_round();
                    }
                })
            })?;
        Ok(Self(tx))
    }

    /// Serves requests on the projects `make` returns, in a thread of its
    /// own, without the records folder and service rounds of [`Host::launch`].
    #[cfg(test)]
    pub(crate) fn serve(make: impl FnOnce() -> Projects + Send + 'static) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Request>(16);
        thread::spawn(move || {
            let mut projects = make();
            rx.iter().for_each(|action| action(&mut projects));
        });
        Self(tx)
    }

    pub(crate) fn shutdown_sessions(&self) {
        let (tx, rx) = mpsc::channel();
        if self
            .0
            .send(Box::new(move |projects| {
                projects.finish_work();
                let _ = tx.send(projects.sessions.shutdown());
            }))
            .is_ok()
        {
            let _ = rx.recv();
        }
    }
    pub(crate) fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Projects) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = mpsc::channel();
        self.0
            .try_send(Box::new(move |projects| {
                let _ = tx.send(action(projects));
            }))
            .map_err(|_| "busy")?;
        rx.recv().map_err(|_| "worker")?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_checks_scope_and_session_and_remembers_per_project_results() {
        let mut projects = Projects {
            items: vec![example_project(PathBuf::new())],
            ..Default::default()
        };
        let item = |id: &str, revision: u64| {
            serde_json::from_value(serde_json::json!({"request":"abc","id":id,"revision":revision,"session":"previous","kind":"stop","exclusions":[]})).unwrap()
        };
        assert_eq!(projects.batch(item("selected", 1)), Err("stale"));
        assert_eq!(projects.batch(item("other", 0)), Err("unknown_project"));
        assert_eq!(projects.batch(item("selected", 1)), Err("stale"));
        assert_eq!(projects.requests.len(), 2);
        assert!(projects.journal.active.is_empty());
    }
    #[test]
    fn import_commands_never_accept_paths_as_projects_or_enable_tracking() {
        let mut projects = Projects {
            items: vec![example_project(PathBuf::new())],
            ..Default::default()
        };
        let dispatch = |projects: &mut Projects, kind: &str, id: &str| {
            projects.import(
                serde_json::from_value(serde_json::json!({"kind":kind,"project":id})).unwrap(),
            )
        };
        assert_eq!(
            dispatch(&mut projects, "start", "../drafts").err(),
            Some("unknown_project")
        );
        assert_eq!(
            dispatch(&mut projects, "status", "selected").unwrap()["running"],
            false
        );
        assert!(dispatch(&mut projects, "link", "selected").is_err());
        assert!(!projects.items[0].view.tracking);
    }

    #[test]
    fn restore_only_opaque_project_markers() {
        let id = "ab".repeat(32);
        assert_eq!(marker(&format!("{id}.tracking")), Some((id.as_str(), true)));
        assert_eq!(marker(&format!("{id}.paused")), Some((id.as_str(), false)));
        for invalid in [
            format!("../{id}.tracking"),
            format!("{id}.sqlite"),
            format!("{id}.tracking.bak"),
            format!("{}.tracking", "z".repeat(64)),
            ".tracking".into(),
        ] {
            assert_eq!(marker(&invalid), None);
        }
    }

    #[test]
    fn reject_nested_roots_in_both_directions_but_allow_siblings() {
        let base = std::env::temp_dir().join("projects");
        let root = &base.join("book");
        assert!(overlap(root, root));
        assert!(overlap(root, &root.join("chapter")));
        assert!(overlap(&base.join("BOOK"), root));
        assert!(overlap(root, &base));
        assert!(!overlap(root, &base.join("bookmark")));
        assert!(overlap(
            &base.join("café"),
            &base.join("CAFE\u{301}/chapter")
        ));
    }

    #[test]
    fn export_never_overwrites_the_destination() {
        let path = std::env::temp_dir().join(format!("hhh-test-{}.json", std::process::id()));
        write_export(&path, b"{}").unwrap();
        assert_eq!(write_export(&path, b"[]"), Err("export_exists"));
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
        std::fs::remove_file(path).unwrap();
    }

    pub(super) fn example_project(db: PathBuf) -> Project {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/contracts/approved-docx.json"
        ))
        .unwrap();
        Project {
            root: PathBuf::from("private"),
            canonical: PathBuf::from("private"),
            identity: "sample".into(),
            db,
            tracker: None,
            index: Default::default(),
            reread: false,
            exclusions: Some(vec![]),
            children: vec![],
            since: None,
            scan: Default::default(),
            startup: None,
            importing: ImportState::default(),
            view: View {
                id: "selected".into(),
                name: "private".into(),
                tracking: false,
                started_at: None,
                elapsed_ms: 0,
                scope_revision: 0,
                split_parent: None,
                recording_peers: vec![],
                import_state: None,
                inventory: None,
                index: None,
                pending: 0,
                rows: vec![
                    serde_json::json!({"id": 42, "relative": "private.docx", "record": fixture["record"]}),
                ],
                error: None,
            },
        }
    }

    #[test]
    fn storage_status_binds_only_selected_ids_and_never_returns_content() {
        use hhh_core::store::{Commit, migration};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("private.sqlite");
        let projects = Projects {
            items: vec![example_project(db.clone())],
            ..Projects::default()
        };
        assert_eq!(
            projects.history_database("private.sqlite"),
            Err("unknown_project")
        );
        let selected = projects.history_database("selected").unwrap();
        assert!(
            storage_report(&selected, |_| panic!("missing DB"))
                .unwrap()
                .is_none()
        );
        let key = [35; 32];
        let mut store = Store::open(&db, dir.path(), key).unwrap();
        let epoch = store.begin_epoch().unwrap();
        for hash in ["first", "last"] {
            store
                .commit(Commit {
                    epoch,
                    previous: if hash == "last" { Some(1) } else { None },
                    relative: "private.docx",
                    identity: "private",
                    hash,
                    record: &serde_json::json!({"private":true}),
                    tokens: None,
                })
                .unwrap();
        }
        drop(store);
        let copy = db.with_extension("upgrade");
        migration::stage_upgrade(&db, &copy, key, 1).unwrap();
        let before = std::fs::read(&db).unwrap();
        let progress = storage_report(&selected, |_| Ok(key)).unwrap().unwrap();
        assert_eq!(progress.current.total, 2);
        assert_eq!(progress.staged.unwrap().mapped, 1);
        assert!(
            !serde_json::to_string(&progress)
                .unwrap()
                .contains("private")
        );
        assert!(storage_report(&selected, |_| Ok([11; 32])).is_err());
        assert_eq!(std::fs::read(&db).unwrap(), before);
        migration::resume_upgrade(&copy, key, 1).unwrap();
        assert!(
            storage_report(&selected, |_| Ok(key))
                .unwrap()
                .unwrap()
                .staged
                .unwrap()
                .complete
        );
        let backup = db.with_extension("backup");
        migration::backup_v1(&db, &backup, key).unwrap();
        migration::activate_copy(&db, &copy, &backup, key).unwrap();
        let state = || {
            serde_json::to_value(storage_report(&selected, |_| Ok(key)).unwrap().unwrap()).unwrap()
        };
        assert_eq!(state()["staged_state"], "selected");
        migration::rollback_copy(&db, &copy, &backup, key).unwrap();
        assert_eq!(state()["staged_state"], "reverted");
        Store::open(&db, dir.path(), key)
            .unwrap()
            .begin_epoch()
            .unwrap();
        let stale = state();
        assert_eq!(stale["staged_state"], "stale");
        assert_eq!(stale["staged"]["total"], stale["current"]["total"]);
        assert!(!stale.to_string().contains("private"));
    }

    #[test]
    fn pending_paths_require_a_selected_project_and_are_not_in_state() {
        let projects = Projects {
            items: vec![example_project(PathBuf::new())],
            ..Projects::default()
        };
        assert_eq!(
            projects
                .pending_page("other", Path::new(""), None, true)
                .err(),
            Some("unknown_project")
        );
        assert_eq!(
            projects
                .pending_page("selected", Path::new(""), None, false)
                .unwrap()
                .total,
            0
        );
        assert!(
            !serde_json::to_string(&projects.views())
                .unwrap()
                .contains("pendingFiles")
        );
    }

    #[test]
    fn export_uses_project_and_row_and_omits_local_metadata() {
        let projects = Projects {
            items: vec![example_project(PathBuf::new())],
            ..Projects::default()
        };
        assert_eq!(projects.export("other", 42), Err("unknown_project"));
        assert_eq!(projects.export("selected", 43), Err("unknown_record"));
        let bytes = projects.export("selected", 42).unwrap();
        let record: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(record, projects.items[0].view.rows[0]["record"]);
    }

    #[test]
    fn erased_metrics_leave_the_cached_log_immediately() {
        let mut p = Projects {
            items: vec![example_project(PathBuf::new())],
            ..Default::default()
        };
        let row = &mut p.items[0].view.rows[0];
        row["detail_v2"] = serde_json::json!({"facts":{"optional_format_ai":1,"optional_pdf_streams":3,"same_file":1}});
        p.forget_comparison("selected", "clip");
        assert_eq!(
            p.items[0].view.rows[0]["detail_v2"]["facts"]["optional_pdf_streams"],
            3
        );
        p.forget_comparison("selected", "ai");
        assert_eq!(
            p.items[0].view.rows[0]["detail_v2"]["facts"],
            serde_json::json!({"same_file":1})
        );
    }

    #[test]
    fn export_keeps_editor_totals_private() {
        let mut item = example_project(PathBuf::new());
        item.view.rows[0]["record"] = serde_json::json!({"schema_version":"1.0","analyzer":{"id":"hhh.kra","version":"1.0.0"},"observed_at":"2026-12-14T09:00:00+07:00","observation":{"source":"local_snapshot","state":"baseline","format":"kra","metrics":{"editor_seconds":420},"limits":["baseline"]}});
        let projects = Projects {
            items: vec![item],
            ..Projects::default()
        };
        let raw = projects.export("selected", 42).unwrap();
        assert!(!String::from_utf8(raw).unwrap().contains("editor_seconds"));
        assert_eq!(
            projects.items[0].view.rows[0]["record"]["observation"]["metrics"]["editor_seconds"],
            420
        );
    }
    #[test]
    fn reconnect_requires_the_same_grant_and_preserves_project_id_while_paused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let original = base.join("first");
        let moved = base.join("second");
        std::fs::create_dir(&original).unwrap();
        let id = "ea".repeat(32);
        let db = base.join(format!("{id}.sqlite"));
        let key = [8; 32];
        let mut tracker = Tracker::with_key(&original, &db, &["hidden".into()], key).unwrap();
        std::fs::write(original.join("test.tscn"), "[gd_scene format=3]\n").unwrap();
        tracker.reconcile().unwrap();
        drop(tracker);
        File::create_new(db.with_extension("tracking")).unwrap();
        std::fs::rename(&original, &moved).unwrap();
        std::fs::create_dir(&original).unwrap();
        let mut projects = Projects::default();
        projects.unavailable.insert(id.clone());
        let selected = |path: &Path| {
            let mut project = example_project(base.join("new.sqlite"));
            project.root = path.to_owned();
            project.canonical = path.to_owned();
            project.identity = Scope::new(path, &[]).unwrap().root_identity().unwrap();
            project
        };
        assert_eq!(
            projects.reconnect_selected(selected(&original), |_| Ok(key)),
            Err("root_changed")
        );
        assert_eq!(
            projects.reconnect_selected(selected(&moved), |_| Err("key_unavailable")),
            Err("key_unavailable")
        );
        assert!(db.with_extension("tracking").exists());
        assert_eq!(
            projects.reconnect_selected(selected(&moved), |_| Ok(key)),
            Ok(id.clone())
        );
        assert!(!db.with_extension("tracking").exists());
        assert!(db.with_extension("paused").is_file());
        let project = &projects.items[0];
        assert_eq!(project.view.id, id);
        assert_eq!(project.db, db);
        assert!(!project.view.tracking);
        assert_eq!(project.view.rows.len(), 1);
        assert!(projects.unavailable.is_empty());
        assert!(
            matching_grant(&db, key, &Scope::new(&moved, &[]).unwrap())
                .unwrap()
                .1
        );
        let backup = std::fs::read_dir(&base)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "recovery"))
            .unwrap();
        assert_eq!(database_root(&backup, key).unwrap(), original);
        assert_eq!(database_root(&db, key).unwrap(), moved);
    }

    #[test]
    fn registered_projects_restore_prepare_and_cancel_independently() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let key = [12; 32];
        let mut projects = Projects::default();
        for i in 1..=2 {
            let root = base.join(format!("root{i}"));
            std::fs::create_dir(&root).unwrap();
            let id = format!("{i:064x}");
            let db = base.join(format!("{id}.sqlite"));
            let make = |path: PathBuf| {
                let mut p = example_project(db.clone());
                p.identity = Scope::new(&path, &[])?.root_identity()?;
                p.canonical = path.clone();
                p.root = path;
                p.view.id = id.clone();
                Ok(p)
            };
            make(root).unwrap().register(key).unwrap();
            assert!(db.with_extension("paused").exists());
            projects.reopen(&db, false, key, make).unwrap();
        }
        let [a, b] = projects.items.as_mut_slice() else {
            panic!()
        };
        for p in [&mut *a, &mut *b] {
            assert!(p.index.queued);
            p.open_index(key).unwrap();
            p.reserve(&[], None, None).unwrap();
            assert!(!p.view.tracking && p.since.is_none());
        }
        let token = b.index.request.as_ref().unwrap().token.clone();
        assert_eq!(b.cancel_start(Some("old")), Err("stale"));
        b.cancel_start(Some(&token)).unwrap();
        assert_eq!(b.cancel_start(Some(&token)), Err("stale"));
        let until = std::time::Instant::now() + Duration::from_secs(8);
        while !a.index.ready() && std::time::Instant::now() < until {
            a.index
                .warm
                .as_mut()
                .unwrap()
                .tick(Duration::from_millis(10))
                .unwrap();
        }
        assert!(a.index.ready() && !b.index.ready());
        let id = a.view.id.clone();
        let other = b.view.id.clone();
        projects.sessions.test_storage();
        assert!(projects.journal.active.is_empty());
        projects.items[0].index.request.as_mut().unwrap().apps =
            Some(crate::app_sessions::consent::Choice {
                enabled: true,
                remember: true,
            });
        projects.set_preference("always").unwrap();
        assert!(
            projects.items[0]
                .index
                .request
                .as_ref()
                .unwrap()
                .apps
                .unwrap()
                .enabled
        );
        projects.set_preference("never").unwrap();
        assert!(
            projects.items[0]
                .index
                .request
                .as_ref()
                .unwrap()
                .apps
                .is_none()
        );
        projects.prepare_round();
        let a = &projects.items[0];
        assert!(a.view.tracking && a.db.with_extension("tracking").exists());
        assert_eq!(projects.journal.active.len(), 1);
        assert!(projects.journal.active.contains_key(&id));
        assert!(!projects.items[1].view.tracking);
        projects
            .change(&id, crate::journal::Phase::Manual, crate::now_ms(), false)
            .unwrap();
        assert!(!projects.items[0].view.tracking);
        assert!(projects.items[0].index.ready());
        projects
            .change(&id, crate::journal::Phase::Running, crate::now_ms(), false)
            .unwrap();
        projects.prepare_round();
        assert!(projects.items[0].view.tracking);
        projects.reset_preparation(&other, true).unwrap();
        projects.prepare_round();
        assert_eq!(
            projects.items[1].index.status().unwrap()["state"],
            "cleared"
        );
        projects
            .action(&other, "rebuild_index", None, None, None)
            .unwrap();
        assert!(projects.items[1].index.queued);
    }
    /// A mode change can be the first thing to open the store after a
    /// declined keychain prompt. It does not read the journal itself; the
    /// next service round does.
    #[test]
    fn a_store_first_opened_by_a_mode_change_loads_its_journal_on_the_next_round() {
        use crate::journal::{Phase, Session, Settings};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-sessions.sqlite");
        let store = crate::app_sessions::store::Store::open(&path, [9; 32]).unwrap();
        let saved = Settings {
            enabled: false,
            minutes: 30,
            resume: false,
        };
        store.save_work("settings", &saved).unwrap();
        let mut old = Session::new("p", 1);
        old.transition(Phase::Ended, 2).unwrap();
        store.save_work(&old.id, &old).unwrap();
        drop(store);
        let mut projects = Projects::default();
        // The keychain refuses the key at launch.
        projects.sessions.init(path);
        projects.load_journal();
        assert!(projects.journal.history.is_empty());
        projects.sessions.test_keys(Some(|_| Ok([9; 32])));
        projects.set_preference("always").unwrap();
        assert!(projects.sessions.existing().is_some());
        // The mode change alone has not read the journal.
        assert!(projects.journal.history.is_empty());
        let revision = projects.journal.revision;
        projects.service_round();
        assert_eq!(projects.journal.history.len(), 1);
        assert_eq!(projects.journal.history[0].id, old.id);
        assert_eq!(projects.journal.settings.minutes, 30);
        assert!(projects.journal.revision > revision);
        assert!(!projects.journal.error);
    }
    #[test]
    fn a_store_opened_after_launch_keeps_the_saved_journal() {
        use crate::journal::{Phase, Session, Settings};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-sessions.sqlite");
        let store = crate::app_sessions::store::Store::open(&path, [9; 32]).unwrap();
        let saved = Settings {
            enabled: false,
            minutes: 30,
            resume: false,
        };
        store.save_work("settings", &saved).unwrap();
        let mut old = Session::new("p", 1);
        old.transition(Phase::Ended, 2).unwrap();
        store.save_work(&old.id, &old).unwrap();
        drop(store);
        let mut projects = Projects::default();
        // The keychain refuses the key at launch.
        projects.sessions.init(path.clone());
        projects.load_journal();
        assert!(projects.journal.history.is_empty());
        assert_eq!(projects.journal.settings.minutes, 5);
        projects.sessions.test_keys(Some(|_| Ok([9; 32])));
        let changed = Settings {
            minutes: 10,
            ..saved
        };
        projects
            .action("p", "settings", None, None, Some(changed))
            .unwrap();
        assert_eq!(projects.journal.history.len(), 1);
        assert_eq!(projects.journal.history[0].id, old.id);
        assert!(!projects.journal.error);
        let store = projects.sessions.existing().unwrap();
        let stored = store.work_records().unwrap();
        assert_eq!(stored.len(), 2);
        let settings: Settings =
            serde_json::from_slice(&stored.iter().find(|(k, _)| k == "settings").unwrap().1)
                .unwrap();
        assert_eq!((settings.minutes, settings.resume), (10, false));
    }
    #[test]
    fn failed_project_still_shows_its_last_inventory() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("book");
        std::fs::create_dir(&root).unwrap();
        // Every supported document is a hard link, so none can be opened.
        for name in ["one.tscn", "two.tscn"] {
            std::fs::write(base.join(name), "[gd_scene format=3]\n").unwrap();
            std::fs::hard_link(base.join(name), root.join(name)).unwrap();
        }
        let key = [13; 32];
        let mut p = example_project(base.join(format!("{}.sqlite", "cd".repeat(32))));
        p.identity = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
        p.canonical = root.clone();
        p.root = root;
        p.register(key).unwrap();
        p.open_index(key).unwrap();
        let mut projects = Projects {
            items: vec![p],
            ..Default::default()
        };
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while projects.items[0].index.status().unwrap()["state"] != "failed" {
            assert!(std::time::Instant::now() < until);
            projects.prepare_round();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(projects.items[0].view.error, Some("unopenable"));
        assert!(projects.items[0].index.warm.is_none());
        let (views, _) = projects.views();
        let inventory = views[0].inventory.clone().unwrap();
        assert_eq!(inventory["unreadable"], 2, "{inventory}");
        assert_eq!(
            inventory["unreadablePaths"],
            serde_json::json!(["one.tscn", "two.tscn"])
        );
        assert_eq!(inventory["scanning"], false);
        assert_eq!(views[0].index.as_ref().unwrap()["state"], "failed");
    }
    #[test]
    fn failed_auto_resume_requires_manual_retry() {
        use crate::journal::{Phase, Session};
        let dir = tempfile::tempdir().unwrap();
        let mut projects = Projects::default();
        projects.sessions.test_storage();
        let mut p = example_project(dir.path().join("missing.sqlite"));
        p.root = dir.path().join("no_such_project");
        let id = p.view.id.clone();
        let mut session = Session::new(&id, crate::now_ms());
        session.transition(Phase::Auto, crate::now_ms()).unwrap();
        p.reserve(&[], Some(session.id.clone()), None).unwrap();
        projects.items.push(p);
        projects.journal.active.insert(id.clone(), session);
        projects.prepare_round();
        assert!(projects.items[0].index.request.is_none());
        assert!(projects.journal.active[&id].state == Phase::Manual);
    }
    #[test]
    fn pause_switches_only_the_empty_project_marker() {
        let dir = std::env::temp_dir().join(format!("hhh-mode-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let db = dir.join("ab".repeat(32)).with_extension("sqlite");
        let mut project = example_project(db.clone());
        project.set_mode("paused", "tracking").unwrap();
        project.pause().unwrap();
        assert!(!db.with_extension("tracking").exists());
        assert!(
            std::fs::read(db.with_extension("paused"))
                .unwrap()
                .is_empty()
        );
        project.set_mode("paused", "tracking").unwrap();
        assert!(!db.with_extension("paused").exists());
        std::fs::remove_file(db.with_extension("tracking")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_pause_persistence_still_stops_collection() {
        let mut project = example_project(std::env::temp_dir().join("hhh-nonexistent/db.sqlite"));
        project.view.pending = 1;
        project.view.tracking = true;
        assert_eq!(project.pause(), Err("pause_storage"));
        assert!(!project.view.tracking);
        assert_eq!(project.view.pending, 0);
        assert_eq!(project.view.error, Some("pause_storage"));
    }
}

#[cfg(test)]
mod reconnection;
