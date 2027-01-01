use super::*;
use crate::app_sessions::consent::Consent;
use crate::runtime::tests::example_project;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

const KEY: [u8; 32] = [12; 32];
fn choice(enabled: bool, remember: bool) -> Option<Choice> {
    Some(Choice { enabled, remember })
}
fn recording_apps(projects: &Projects, id: &str) -> bool {
    serde_json::to_value(projects.sessions.status()).unwrap()["active"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == id)
}
/// One registered project whose index is ready, with a recorder available.
fn ready(base: &Path) -> (Projects, String) {
    let mut projects = Projects::default();
    projects.sessions.test_storage();
    projects.sessions.test_available();
    projects.set_preference("ask").unwrap();
    let root = base.join("root");
    std::fs::create_dir(&root).unwrap();
    let id = format!("{:064x}", 1);
    let db = base.join(format!("{id}.sqlite"));
    let make = |path: PathBuf| {
        let mut p = example_project(db.clone());
        p.identity = Scope::new(&path, &[])?.root_identity()?;
        p.canonical = path.clone();
        p.root = path;
        p.view.id = id.clone();
        Ok(p)
    };
    make(root).unwrap().register(KEY).unwrap();
    projects.reopen(&db, false, KEY, make).unwrap();
    let p = &mut projects.items[0];
    p.open_index(KEY).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(8);
    while !p.index.ready() && std::time::Instant::now() < until {
        let warm = p.index.warm.as_mut().unwrap();
        warm.tick(Duration::from_millis(10)).unwrap();
    }
    assert!(p.index.ready());
    (projects, id)
}
fn start(projects: &mut Projects, id: &str, apps: Option<Choice>) {
    projects.begin_checked(id, &[], apps, |_| Ok(())).unwrap();
    projects.prepare_round();
    assert!(projects.items[0].view.tracking);
}
/// Pauses, resumes with the screen's answer and reports whether apps record.
fn pause_and_resume(projects: &mut Projects, id: &str, apps: Option<Choice>) -> bool {
    projects
        .change(id, Phase::Manual, crate::now_ms(), false)
        .unwrap();
    assert!(!projects.items[0].view.tracking && !recording_apps(projects, id));
    let session = projects.journal.active[id].id.clone();
    projects.resume(id, Some(&session), apps).unwrap();
    projects.prepare_round();
    assert!(projects.items[0].view.tracking);
    assert_eq!(projects.journal.active[id].state, Phase::Running);
    recording_apps(projects, id)
}

/// Idles out and back in, as the journal tick does, and reports whether apps
/// record.
fn auto_resume(projects: &mut Projects, id: &str) -> bool {
    projects
        .change(id, Phase::Auto, crate::now_ms(), false)
        .unwrap();
    assert!(!projects.items[0].view.tracking && !recording_apps(projects, id));
    projects
        .change(id, Phase::Running, crate::now_ms(), false)
        .unwrap();
    projects.prepare_round();
    assert!(projects.items[0].view.tracking);
    assert_eq!(projects.journal.active[id].state, Phase::Running);
    recording_apps(projects, id)
}
/// Pauses, then resumes through the batch screen's request.
fn batch_resume(projects: &mut Projects, id: &str, apps: Option<Choice>) -> Result<bool> {
    projects
        .change(id, Phase::Manual, crate::now_ms(), false)
        .unwrap();
    let item = Item {
        plan: None,
        request: uuid::Uuid::new_v4().to_string(),
        id: id.into(),
        revision: projects.items[0].view.scope_revision,
        session: Some(projects.journal.active[id].id.clone()),
        kind: "resume".into(),
        apps,
        exclusions: vec![],
    };
    projects.batch(item)?;
    projects.prepare_round();
    assert!(projects.items[0].view.tracking);
    Ok(recording_apps(projects, id))
}
/// A project whose folder is gone, so its start waits and indexing fails.
fn waiting(store: Option<&Path>) -> (Projects, String, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut projects = Projects::default();
    match store {
        Some(path) => projects.sessions.test_storage_at(path),
        None => projects.sessions.test_storage(),
    }
    projects.set_preference("ask").unwrap();
    let mut p = example_project(dir.path().join("p.sqlite"));
    p.root = dir.path().join("missing");
    let id = p.view.id.clone();
    projects.items.push(p);
    (projects, id, dir)
}

#[test]
fn a_remembered_answer_is_saved_before_indexing() {
    for (enabled, mode) in [(true, "always"), (false, "never")] {
        let (mut projects, id, _dir) = waiting(None);
        projects
            .begin_checked(&id, &[], choice(enabled, true), |_| Ok(()))
            .unwrap();
        assert_eq!(projects.sessions.mode(), mode);
        let store = projects.sessions.existing().unwrap();
        assert_eq!(store.preference().unwrap(), mode);
        let p = &projects.items[0];
        assert!(p.index.queued && !p.index.ready());
        assert!(projects.journal.active.is_empty());
        let queued = p.index.request.as_ref().unwrap().apps;
        assert!(queued.is_none_or(|c| c.enabled == enabled && !c.remember));
        // Indexing fails because the folder is gone. The answer stays saved.
        projects.prepare_round();
        let p = &projects.items[0];
        assert_eq!(p.index.status().unwrap()["state"], "failed");
        assert!(p.index.request.is_none() && projects.journal.active.is_empty());
        assert_eq!(projects.sessions.mode(), mode);
    }
}

#[test]
fn never_stops_recording_apps_and_a_resume_does_not_restart_them() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    start(&mut projects, &id, choice(true, false));
    assert!(recording_apps(&projects, &id) && projects.journal.active[&id].apps);
    projects.set_preference("never").unwrap();
    assert!(!recording_apps(&projects, &id));
    assert!(!projects.journal.active[&id].apps);
    // Files keep recording.
    assert!(projects.items[0].view.tracking);
    // Mark the session's earlier answer again: "never" still wins over it.
    projects.journal.active.get_mut(&id).unwrap().apps = true;
    assert!(!pause_and_resume(&mut projects, &id, None));
    projects.journal.active.get_mut(&id).unwrap().apps = true;
    assert!(!auto_resume(&mut projects, &id));
    // A screen still showing the old mode cannot turn apps back on.
    projects
        .change(&id, Phase::Manual, crate::now_ms(), false)
        .unwrap();
    let session = projects.journal.active[&id].id.clone();
    assert_eq!(
        projects.resume(&id, Some(&session), choice(true, false)),
        Err("consent_changed")
    );
    projects
        .resume(&id, Some(&session), choice(false, false))
        .unwrap();
    projects.prepare_round();
    assert!(projects.items[0].view.tracking && !recording_apps(&projects, &id));
}

#[test]
fn a_resume_follows_the_current_mode() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    start(&mut projects, &id, choice(false, false));
    assert!(!recording_apps(&projects, &id));
    // "ask" keeps the session's earlier answer without asking again.
    assert!(!pause_and_resume(&mut projects, &id, None));
    projects.journal.active.get_mut(&id).unwrap().apps = true;
    assert!(pause_and_resume(&mut projects, &id, None));
    // The screen's answer wins when it gives one.
    assert!(!pause_and_resume(&mut projects, &id, choice(false, false)));
    assert!(pause_and_resume(&mut projects, &id, choice(true, true)));
    assert_eq!(projects.sessions.mode(), "ask");
    // "always" adds apps to a session that recorded files only.
    projects.set_preference("always").unwrap();
    projects.journal.active.get_mut(&id).unwrap().apps = false;
    assert!(pause_and_resume(&mut projects, &id, None));
}

#[test]
fn a_quick_resume_records_apps_again_and_keeps_the_earlier_part() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    start(&mut projects, &id, choice(true, false));
    let first = projects.journal.active[&id].captures.clone();
    assert_eq!(first.len(), 1);
    // No service round runs between the pause and the resume.
    assert!(pause_and_resume(&mut projects, &id, choice(true, false)));
    let captures = &projects.journal.active[&id].captures;
    assert_eq!(captures.len(), 2);
    assert_eq!(captures[0], first[0]);
    let store = projects.sessions.existing().unwrap();
    assert!(store.verified(&first[0]).is_ok());
    assert_eq!(store.ids("sealed").unwrap(), first);
}

#[test]
fn a_queued_resume_follows_a_mode_changed_while_it_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    start(&mut projects, &id, choice(false, false));
    projects
        .change(&id, Phase::Manual, crate::now_ms(), false)
        .unwrap();
    let session = projects.journal.active[&id].id.clone();
    projects
        .resume(&id, Some(&session), choice(false, false))
        .unwrap();
    let queued = |p: &Projects| p.items[0].index.request.as_ref().unwrap().apps;
    assert!(queued(&projects).is_some());
    projects.set_preference("always").unwrap();
    assert!(queued(&projects).is_none());
    projects.prepare_round();
    assert!(projects.items[0].view.tracking && recording_apps(&projects, &id));
}

#[test]
fn a_failed_save_still_starts_and_never_still_applies() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app-sessions.sqlite");
    let (mut projects, id, _project) = waiting(Some(&path));
    Consent::test_block_mode_writes(&path);
    // The remembered answer cannot be saved. The start still waits for the
    // index with the person's answer, and the status reports the error.
    projects
        .begin_checked(&id, &[], choice(true, true), |_| Ok(()))
        .unwrap();
    let queued = |p: &Projects| p.items[0].index.request.as_ref().unwrap().apps;
    assert!(queued(&projects).is_some_and(|c| c.enabled && !c.remember));
    let status = serde_json::to_value(projects.sessions.status()).unwrap();
    assert_eq!(
        (status["mode"].as_str(), status["error"].as_bool()),
        (Some("ask"), Some(true))
    );
    // "never" that cannot be saved still applies to the waiting start.
    assert_eq!(projects.set_preference("never"), Err("storage"));
    assert_eq!(projects.sessions.mode(), "never");
    assert!(queued(&projects).is_none());
    assert_eq!(projects.set_preference("always"), Err("storage"));
    assert_eq!(projects.sessions.mode(), "never");
}

#[test]
fn never_stops_apps_even_when_it_cannot_be_saved() {
    let base = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&base.path().canonicalize().unwrap());
    let path = base.path().join("app-sessions.sqlite");
    projects.sessions.test_storage_at(&path);
    projects.set_preference("always").unwrap();
    start(&mut projects, &id, choice(true, false));
    assert!(recording_apps(&projects, &id));
    Consent::test_block_mode_writes(&path);
    assert_eq!(projects.set_preference("never"), Err("storage"));
    assert!(!recording_apps(&projects, &id) && projects.items[0].view.tracking);
    let status = serde_json::to_value(projects.sessions.status()).unwrap();
    assert_eq!(
        (status["mode"].as_str(), status["error"].as_bool()),
        (Some("never"), Some(true))
    );
    // Neither an automatic nor a requested resume turns apps back on.
    projects.journal.active.get_mut(&id).unwrap().apps = true;
    assert!(!auto_resume(&mut projects, &id));
    projects.journal.active.get_mut(&id).unwrap().apps = true;
    assert!(!pause_and_resume(&mut projects, &id, None));
}

#[test]
fn apps_stopped_for_a_session_stay_off_after_an_automatic_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    projects.set_preference("always").unwrap();
    start(&mut projects, &id, choice(true, false));
    assert!(projects.journal.active[&id].apps);
    projects.stop_session_apps(&id).unwrap();
    assert!(!recording_apps(&projects, &id) && projects.items[0].view.tracking);
    // Idle and back, or a sleep gap, keeps the person's stop.
    assert!(!auto_resume(&mut projects, &id));
    projects
        .change(&id, Phase::Auto, crate::now_ms(), true)
        .unwrap();
    projects
        .change(&id, Phase::Running, crate::now_ms(), false)
        .unwrap();
    projects.prepare_round();
    assert!(projects.items[0].view.tracking && !recording_apps(&projects, &id));
    // A resume without the screen's answer keeps it too.
    assert!(!pause_and_resume(&mut projects, &id, None));
    // A resume the person asks for with apps turns them back on, and later
    // automatic resumes follow "always" again.
    assert!(pause_and_resume(&mut projects, &id, choice(true, false)));
    assert!(auto_resume(&mut projects, &id));
}

#[test]
fn a_batch_resume_follows_the_same_rules() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    start(&mut projects, &id, choice(false, false));
    let mark = |projects: &mut Projects, apps: bool| {
        projects.journal.active.get_mut(&id).unwrap().apps = apps;
    };
    // "ask" keeps the session's earlier answer unless the screen gives one.
    mark(&mut projects, true);
    assert_eq!(batch_resume(&mut projects, &id, None), Ok(true));
    mark(&mut projects, false);
    assert_eq!(batch_resume(&mut projects, &id, None), Ok(false));
    mark(&mut projects, true);
    assert_eq!(
        batch_resume(&mut projects, &id, choice(false, false)),
        Ok(false)
    );
    assert_eq!(
        batch_resume(&mut projects, &id, choice(true, false)),
        Ok(true)
    );
    // "always" adds apps.
    projects.set_preference("always").unwrap();
    mark(&mut projects, false);
    assert_eq!(batch_resume(&mut projects, &id, None), Ok(true));
    // "never" records files only and refuses a screen showing the old mode.
    projects.set_preference("never").unwrap();
    mark(&mut projects, true);
    assert_eq!(batch_resume(&mut projects, &id, None), Ok(false));
    mark(&mut projects, true);
    assert_eq!(
        batch_resume(&mut projects, &id, choice(true, false)),
        Err("consent_changed")
    );
}

#[test]
fn a_batch_start_keeps_the_screens_answer_and_remembers_it() {
    for (enabled, remember, mode) in [
        (true, true, "always"),
        (false, true, "never"),
        (true, false, "ask"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
        let item = Item {
            plan: None,
            request: uuid::Uuid::new_v4().to_string(),
            id: id.clone(),
            revision: projects.items[0].view.scope_revision,
            session: None,
            kind: "start".into(),
            apps: choice(enabled, remember),
            exclusions: vec![],
        };
        projects.batch_checked(item, |_| Ok(())).unwrap();
        // A remembered answer is saved before the start activates.
        assert_eq!(projects.sessions.mode(), mode);
        let store = projects.sessions.existing().unwrap();
        assert_eq!(store.preference().unwrap(), mode);
        projects.prepare_round();
        assert!(projects.items[0].view.tracking);
        assert_eq!(recording_apps(&projects, &id), enabled);
    }
}

/// The `work_action` and `stop_session_apps` commands run these methods as
/// they are. A resume passes the screen's answer on; a pause and a stop use
/// the session the screen showed.
#[test]
fn the_work_commands_pass_the_screens_answer_to_a_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    start(&mut projects, &id, choice(false, false));
    assert!(!recording_apps(&projects, &id));
    let session = projects.journal.active[&id].id.clone();
    let command = |projects: &mut Projects, kind: &str, session: &str, apps| {
        projects.work_action(&id, kind, Some(session), None, None, apps)
    };
    assert_eq!(command(&mut projects, "pause", "old", None), Err("stale"));
    command(&mut projects, "pause", &session, None).unwrap();
    assert_eq!(projects.journal.active[&id].state, Phase::Manual);
    assert!(!projects.items[0].view.tracking);
    // "ask" would keep the earlier files-only answer; the screen's answer wins.
    command(&mut projects, "resume", &session, choice(true, false)).unwrap();
    projects.prepare_round();
    assert_eq!(projects.journal.active[&id].state, Phase::Running);
    assert!(projects.items[0].view.tracking && recording_apps(&projects, &id));
    // The person stops apps for this session; files keep recording.
    projects.stop_session_apps(&id).unwrap();
    assert!(projects.journal.active[&id].apps_stopped);
    assert!(projects.items[0].view.tracking && !recording_apps(&projects, &id));
    command(&mut projects, "pause", &session, None).unwrap();
    command(&mut projects, "resume", &session, None).unwrap();
    projects.prepare_round();
    assert!(projects.items[0].view.tracking && !recording_apps(&projects, &id));
    // A screen still showing "ask" cannot turn apps on after "never".
    projects.set_preference("never").unwrap();
    command(&mut projects, "pause", &session, None).unwrap();
    assert_eq!(
        command(&mut projects, "resume", &session, choice(true, false)),
        Err("consent_changed")
    );
    command(&mut projects, "stop", &session, None).unwrap();
    assert!(projects.journal.active.is_empty());
    assert_eq!(projects.journal.history[0].id, session);
}

/// The key was locked at launch, so the saved "never" was not read and the
/// screen still shows "ask". A start after the key unlocks opens the store
/// first and refuses an answer that would record apps.
#[test]
fn a_start_after_the_key_unlocks_follows_the_saved_never() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app-sessions.sqlite");
    let store = crate::app_sessions::store::Store::open(&path, [9; 32]).unwrap();
    store.set_preference("never").unwrap();
    drop(store);
    let mut projects = Projects::default();
    projects.sessions.init(path);
    projects.load_journal();
    assert_eq!(projects.sessions.mode(), "ask");
    assert!(projects.sessions.existing().is_none());
    let mut p = example_project(dir.path().join("p.sqlite"));
    p.root = dir.path().join("missing");
    let id = p.view.id.clone();
    projects.items.push(p);
    projects.sessions.test_keys(Some(|_| Ok([9; 32])));
    assert_eq!(
        projects.begin_checked(&id, &[], choice(true, false), |_| Ok(())),
        Err("consent_changed")
    );
    assert_eq!(projects.sessions.mode(), "never");
    assert!(projects.items[0].index.request.is_none());
    // Files only still starts.
    projects
        .begin_checked(&id, &[], choice(false, false), |_| Ok(()))
        .unwrap();
    assert!(projects.items[0].index.request.is_some());
}

/// Sets a start gate that allows starts while `open` holds. Each question is
/// noted with whether the project recorded and whether the session ran when
/// the gate was asked.
fn gate(projects: &mut Projects, open: &Arc<AtomicBool>) -> Arc<Mutex<Vec<String>>> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (open, notes) = (open.clone(), asked.clone());
    projects.set_start_gate(Box::new(move |p, start| {
        let recording = |id: &str| {
            p.items
                .iter()
                .any(|i| i.view.id == id && (i.view.tracking || i.tracker.is_some()))
        };
        let note = match *start {
            Start::Request { project, session } => {
                format!("request {} {}", recording(project), session.is_some())
            }
            Start::Run {
                project, session, ..
            } => {
                let running = p.journal.active.contains_key(project);
                format!("run {} {running} {session}", recording(project))
            }
            Start::Import { project } => format!("import {}", recording(project)),
        };
        notes.lock().unwrap().push(note);
        if open.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err("closed")
        }
    }));
    asked
}
fn taken(asked: &Mutex<Vec<String>>) -> Vec<String> {
    std::mem::take(&mut asked.lock().unwrap())
}
/// Nothing records for the project: no folder, running session, apps or
/// window recording.
fn idle(projects: &Projects, id: &str) {
    let p = &projects.items[0];
    assert!(!p.view.tracking && p.tracker.is_none() && p.importing.batch.is_none());
    assert!(
        projects
            .journal
            .active
            .get(id)
            .is_none_or(|s| s.state != Phase::Running)
    );
    assert!(!recording_apps(projects, id));
    let session = projects.journal.active.get(id).map(|s| s.id.clone());
    assert_eq!(
        projects.media_check(id, session.as_deref().unwrap_or(""), None),
        Err("session")
    );
}
fn batch_item(projects: &Projects, id: &str, kind: &str) -> Item {
    Item {
        plan: None,
        request: uuid::Uuid::new_v4().to_string(),
        id: id.into(),
        revision: projects.items[0].view.scope_revision,
        session: projects.journal.active.get(id).map(|s| s.id.clone()),
        kind: kind.into(),
        apps: choice(false, false),
        exclusions: vec![],
    }
}

/// The gate is asked when a start or resume is requested and again right
/// before it runs, with the session that then runs. Nothing records before
/// that second answer.
#[test]
fn an_open_gate_is_asked_before_anything_records() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    let asked = gate(&mut projects, &Arc::new(AtomicBool::new(true)));
    start(&mut projects, &id, choice(true, false));
    let session = projects.journal.active[&id].id.clone();
    assert!(recording_apps(&projects, &id));
    assert_eq!(
        taken(&asked),
        ["request false false", &format!("run false false {session}")]
    );
    let resumed = [
        "request false true".to_owned(),
        format!("run false true {session}"),
    ];
    assert!(pause_and_resume(&mut projects, &id, None));
    assert_eq!(taken(&asked), resumed);
    assert!(auto_resume(&mut projects, &id));
    assert_eq!(taken(&asked), resumed);
    assert_eq!(batch_resume(&mut projects, &id, None), Ok(true));
    assert_eq!(taken(&asked), resumed);
    // Stopping, pausing and saving never ask.
    projects
        .action(&id, "pause", Some(&session), None, None)
        .unwrap();
    projects
        .action(&id, "stop", Some(&session), None, None)
        .unwrap();
    assert!(taken(&asked).is_empty());
    assert_eq!(projects.journal.history[0].id, session);
}

/// A closed gate refuses every way to start with its own reason, and nothing
/// starts recording: no folder, session, apps or window recording.
#[test]
fn a_closed_gate_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    let asked = gate(&mut projects, &Arc::new(AtomicBool::new(false)));
    assert_eq!(
        projects.begin_checked(&id, &[], choice(true, true), |_| Ok(())),
        Err("closed")
    );
    // A remembered answer is not saved for a refused start.
    assert_eq!(projects.sessions.mode(), "ask");
    let item = batch_item(&projects, &id, "start");
    assert_eq!(projects.batch_checked(item, |_| Ok(())), Err("closed"));
    let import = |kind: &str| -> HistoryCommand {
        serde_json::from_value(serde_json::json!({ "project": id, "kind": kind })).unwrap()
    };
    assert_eq!(projects.import(import("start")).err(), Some("closed"));
    assert_eq!(
        taken(&asked),
        ["request false false", "request false false", "import false"]
    );
    assert!(projects.items[0].index.request.is_none());
    projects.prepare_round();
    idle(&projects, &id);
    assert!(projects.journal.active.is_empty() && taken(&asked).is_empty());
    // Reading the import status is not a start.
    projects.import(import("status")).unwrap();
}

/// The gate closes while a start or resume waits for the index: it does not
/// run, and the screen gets the gate's reason.
#[test]
fn a_gate_closed_while_a_start_waits_keeps_it_from_running() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    let open = Arc::new(AtomicBool::new(true));
    let asked = gate(&mut projects, &open);
    projects
        .begin_checked(&id, &[], choice(true, false), |_| Ok(()))
        .unwrap();
    open.store(false, Ordering::SeqCst);
    projects.prepare_round();
    idle(&projects, &id);
    assert!(projects.journal.active.is_empty());
    assert!(projects.items[0].index.request.is_none());
    assert_eq!(projects.items[0].view.error, Some("closed"));
    let [_, run] = &taken(&asked)[..] else {
        panic!("asked twice")
    };
    assert!(run.starts_with("run false false "));
    // A queued resume of a paused session stays paused.
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    gate(&mut projects, &open);
    open.store(true, Ordering::SeqCst);
    start(&mut projects, &id, choice(false, false));
    let session = projects.journal.active[&id].id.clone();
    projects
        .action(&id, "pause", Some(&session), None, None)
        .unwrap();
    projects.resume(&id, Some(&session), None).unwrap();
    open.store(false, Ordering::SeqCst);
    projects.prepare_round();
    idle(&projects, &id);
    assert_eq!(projects.journal.active[&id].state, Phase::Manual);
    assert_eq!(projects.items[0].view.error, Some("closed"));
}

/// A closed gate never holds up a session that already runs: it keeps
/// recording, pauses, idles out and stops. Only returning to running is
/// refused, the automatic resume included.
#[test]
fn a_closed_gate_never_blocks_pause_stop_or_saving() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    let open = Arc::new(AtomicBool::new(true));
    let asked = gate(&mut projects, &open);
    start(&mut projects, &id, choice(true, false));
    let session = projects.journal.active[&id].id.clone();
    open.store(false, Ordering::SeqCst);
    taken(&asked);
    projects.media_check(&id, &session, None).unwrap();
    projects.save(&id).unwrap();
    // Idle out, then the automatic resume is refused and, as the journal
    // tick does, falls back to a pause.
    projects
        .change(&id, Phase::Auto, crate::now_ms(), false)
        .unwrap();
    assert_eq!(
        projects.change(&id, Phase::Running, crate::now_ms(), false),
        Err("closed")
    );
    assert_eq!(projects.journal.active[&id].state, Phase::Auto);
    projects
        .change(&id, Phase::Manual, crate::now_ms(), false)
        .unwrap();
    idle(&projects, &id);
    assert_eq!(
        projects.resume(&id, Some(&session), choice(true, false)),
        Err("closed")
    );
    assert_eq!(
        projects.work_action(&id, "resume", Some(&session), None, None, None),
        Err("closed")
    );
    let item = batch_item(&projects, &id, "resume");
    assert_eq!(projects.batch(item), Err("closed"));
    projects.prepare_round();
    idle(&projects, &id);
    assert_eq!(taken(&asked).len(), 4);
    // Back to running with the gate open; with it closed again, a pause and
    // a stop that settles still end the span and the session.
    open.store(true, Ordering::SeqCst);
    projects.resume(&id, Some(&session), None).unwrap();
    projects.prepare_round();
    assert_eq!(projects.journal.active[&id].state, Phase::Running);
    open.store(false, Ordering::SeqCst);
    projects
        .action(&id, "pause", Some(&session), None, None)
        .unwrap();
    assert_eq!(projects.journal.active[&id].state, Phase::Manual);
    idle(&projects, &id);
    open.store(true, Ordering::SeqCst);
    projects.resume(&id, Some(&session), None).unwrap();
    projects.prepare_round();
    assert_eq!(projects.journal.active[&id].state, Phase::Running);
    open.store(false, Ordering::SeqCst);
    projects
        .action(&id, "stop", Some(&session), None, None)
        .unwrap();
    assert!(projects.journal.active.is_empty());
    assert_eq!(projects.journal.history[0].id, session);
    idle(&projects, &id);
}

#[test]
fn app_captures_stay_with_their_own_zero_save_work_across_reload() {
    let dir = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&dir.path().canonicalize().unwrap());
    let mut expected = Vec::new();
    for _ in 0..2 {
        start(&mut projects, &id, choice(true, false));
        assert!(pause_and_resume(&mut projects, &id, choice(true, false)));
        let work = &projects.journal.active[&id];
        assert_eq!(work.captures.len(), 2);
        expected.push((work.id.clone(), work.captures.clone()));
        projects
            .change(&id, Phase::Ended, crate::now_ms(), false)
            .unwrap();
        projects.service_round();
    }
    let store = projects.sessions.existing().unwrap();
    let mut history = crate::journal::Journal::default();
    history.load(store).unwrap();
    assert_eq!(history.history.len(), 2);
    assert!(expected[0].1.iter().all(|c| !expected[1].1.contains(c)));
    for (session, captures) in expected {
        let work = history.history.iter().find(|s| s.id == session).unwrap();
        assert_eq!(work.state, Phase::Ended);
        assert!(work.rows.is_empty());
        assert_eq!(work.captures, captures);
        for capture in captures {
            assert_eq!(store.verified(&capture).unwrap().project, id);
            assert!(projects.sessions.preview(&capture, "other", None).is_err());
        }
    }
}

#[test]
fn a_report_inside_a_recorded_folder_is_refused_for_that_reason() {
    let base = tempfile::tempdir().unwrap();
    let (projects, id) = ready(base.path());
    let root = projects.items[0].root.clone();
    std::fs::create_dir(root.join("reports")).unwrap();
    for inside in [root.clone(), root.join("reports")] {
        assert_eq!(
            projects.report_check(&id, Some(&inside)),
            Err("report_folder")
        );
    }
    assert_eq!(projects.report_check(&id, Some(base.path())), Ok(()));
}

fn queue_choices(
    projects: &mut Projects,
    id: &str,
    account: &str,
    owner: Option<&str>,
    revision: u64,
    options: RecordingOptions,
) {
    let approval = preferences::Approval {
        window: None,
        account: account.into(),
        owner: owner.map(String::from),
        revision,
        scope: projects.items[0].view.scope_revision,
    };
    projects.check_approval(id, &approval, &options).unwrap();
    projects
        .begin_checked(id, &[], choice(options.apps, false), |_| Ok(()))
        .unwrap();
    let p = &mut projects.items[0];
    p.configure_request(options, Some(approval)).unwrap();
    p.open_index(KEY).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(8);
    while !p.index.ready() {
        assert!(std::time::Instant::now() < until);
        p.index
            .warm
            .as_mut()
            .unwrap()
            .tick(Duration::from_millis(10))
            .unwrap();
    }
}

#[test]
fn recording_preferences_require_a_matching_start_and_guard_reset_undo_and_revocation() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&tmp.path().canonicalize().unwrap());
    let settings = tmp.path().join("sessions.sqlite");
    projects.sessions.test_storage_at(&settings);
    let initial = projects.recording_preferences(&id, "one").unwrap();
    assert!(
        !initial.saved && !initial.options.apps && !initial.options.files && !initial.options.other
    );
    assert!(initial.revision < 1 << 53);
    assert!(!initial.limited_apps);
    let mut options = initial.options.clone();
    options.apps = true;
    options.other = true;
    options.files = true;
    options.mode = "interval".into();
    options.seconds = 10;
    assert_eq!(
        projects
            .save_recording_preferences(&id, "one", initial.revision, Some(options.clone()), None)
            .unwrap_err(),
        "stale"
    );
    queue_choices(
        &mut projects,
        &id,
        "one",
        None,
        initial.revision,
        options.clone(),
    );
    projects.prepare_round();
    let sid = projects.journal.active[&id].id.clone();
    assert!(projects.recording_started(&id, &sid, &options));
    assert_eq!(projects.sessions.mode(), "ask");
    let one = projects
        .save_recording_preferences(
            &id,
            "one",
            initial.revision,
            Some(options.clone()),
            Some(&sid),
        )
        .unwrap();
    assert!(one.saved && !one.limited_apps);
    assert_eq!(one.options, options);
    assert!(!projects.recording_preferences(&id, "two").unwrap().saved);
    assert_eq!(
        projects
            .save_recording_preferences(&id, "one", initial.revision, None, None)
            .unwrap_err(),
        "stale"
    );
    let cleared = projects
        .save_recording_preferences(&id, "one", one.revision, None, None)
        .unwrap();
    assert!(!cleared.saved);
    assert_eq!(cleared.options, initial.options);
    assert_eq!(cleared.active, Some(options.clone()));
    assert_eq!(
        projects
            .save_recording_preferences(&id, "one", cleared.revision, Some(initial.options), None)
            .unwrap_err(),
        "stale"
    );
    let restored = projects
        .save_recording_preferences(&id, "one", cleared.revision, Some(options.clone()), None)
        .unwrap();
    assert_eq!(restored.options, options);
    // A build lacking the app observer still reads the saved choices, but
    // cannot silently use a reduced selection or overwrite the opt-in.
    let available = std::mem::take(&mut projects.sessions);
    projects.sessions.test_storage_at(&settings);
    let unavailable = projects.recording_preferences(&id, "one").unwrap();
    assert!(unavailable.limited_apps && !unavailable.options.apps);
    projects.sessions = available;
    assert_eq!(
        projects.recording_preferences(&id, "one").unwrap().options,
        options
    );
    projects.set_preference("ask").unwrap();
    let revised = projects.recording_preferences(&id, "one").unwrap();
    assert!(
        revised.saved && !revised.options.apps && revised.options.files && revised.options.other
    );
    assert!(revised.limited_apps);
    assert_eq!(serde_json::to_value(&revised).unwrap()["limitedApps"], true);
    projects.stop_session_apps(&id).unwrap();
    projects.set_preference("never").unwrap();
    let blocked = projects.recording_preferences(&id, "one").unwrap();
    assert!(blocked.limited_apps && !blocked.options.apps);
    assert!(
        !projects
            .recording_preferences(&id, "two")
            .unwrap()
            .limited_apps
    );
    projects.set_preference("always").unwrap();
    assert!(!pause_and_resume(&mut projects, &id, None));
    let current = projects
        .recording_preferences(&id, "one")
        .unwrap()
        .active
        .unwrap();
    assert!(!current.apps && current.files && current.other);
}

#[test]
fn recording_preferences_reject_owner_change_and_old_file_policy_before_activation() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut projects, id) = ready(&tmp.path().canonicalize().unwrap());
    let owner = Arc::new(AtomicBool::new(true));
    let check = owner.clone();
    projects.set_recording_owner(Box::new(move || {
        ("one".into(), check.load(Ordering::SeqCst).to_string())
    }));
    let initial = projects.recording_preferences(&id, "one").unwrap();
    queue_choices(
        &mut projects,
        &id,
        "one",
        Some("true"),
        initial.revision,
        initial.options,
    );
    owner.store(false, Ordering::SeqCst);
    assert_eq!(projects.activate_pending(&id), Err("stale"));
    owner.store(true, Ordering::SeqCst);
    let p = &projects.items[0];
    Store::open(&p.db, &p.root, KEY)
        .unwrap()
        .set_capture(true)
        .unwrap();
    assert_eq!(projects.activate_pending(&id), Err("stale"));
    assert!(projects.journal.active.is_empty() && !projects.items[0].view.tracking);
    let changed = projects.recording_preferences(&id, "one").unwrap();
    assert!(changed.options.files && !changed.saved && initial.revision != changed.revision);
    let mut invalid = changed.options;
    invalid.seconds = 3;
    assert_eq!(
        projects.begin_with_options(
            &id,
            &[],
            "one",
            projects.items[0].view.scope_revision,
            changed.revision,
            invalid
        ),
        Err("invalid")
    );
}
