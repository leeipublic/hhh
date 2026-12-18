use super::*;
use crate::app_sessions::consent::Consent;
use crate::runtime::tests::example_project;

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
