//! A save that is still being analysed when a recording span ends belongs to
//! that span. Finish it before the tracker is parked, or it would only reach
//! the history as a later baseline and the session would list no saves.
use super::*;
use std::time::Instant;

/// One save waits QUIET (750 ms) and VERIFY (250 ms) before analysis. The
/// final commit may add up to a second for notices that arrived before it, and
/// once more when the span then ends. The window does not judge freshness while
/// its own command runs.
const LIMIT: Duration = Duration::from_millis(2000);
/// File events already on the way need a moment to reach the tracker.
const GRACE: Duration = Duration::from_millis(400);

impl Projects {
    /// Link the saves of one tracker step to the project's running work
    /// session, in commit order. Only a live snapshot joins it; a recheck has
    /// no moment in the session. The session is stored once for all of them.
    pub(super) fn link_rows(&mut self, index: usize, saves: &[hhh_core::watch::Saved]) {
        let p = &self.items[index];
        for saved in saves {
            self.sessions.link(&p.view.id, saved.row);
        }
        let Some(s) = self
            .journal
            .active
            .get_mut(&p.view.id)
            .filter(|s| s.state == crate::journal::Phase::Running)
        else {
            return;
        };
        let mut joined = Vec::new();
        for saved in saves {
            if saved.source == "local_snapshot" && !s.rows.contains(&saved.row) {
                s.rows.push(saved.row);
                joined.push(saved);
            }
        }
        if joined.is_empty() {
            return;
        }
        if self
            .sessions
            .storage()
            .and_then(|store| store.save_work(&s.id, s))
            .is_err()
        {
            self.journal.error = true;
            return;
        }
        // The markers follow the stored rows and never affect them.
        for saved in joined {
            self.media.saved(crate::media::hub::Saved {
                project: p.view.id.clone(),
                session: s.id.clone(),
                row: saved.row,
                received: saved.received,
                generation: saved.generation,
                source: crate::media::timeline::MarkerSource::LocalSnapshot,
            });
        }
    }

    /// Commit the saves still in progress before the user stops or pauses.
    /// Bounded, so a slow or stuck file cannot hold the command.
    pub(super) fn settle(&mut self, id: &str) {
        let started = Instant::now();
        let active = |items: &[Project]| {
            items
                .iter()
                .position(|p| p.view.id == id && p.view.tracking && p.tracker.is_some())
        };
        while started.elapsed() < LIMIT {
            let Some(index) = active(&self.items) else {
                return;
            };
            match self.items[index].tick() {
                // The same failure in service_round stops the project.
                Err(error) => {
                    self.items[index].stop(Some(error));
                    return;
                }
                Ok(saved) if !saved.is_empty() => {
                    self.link_rows(index, &saved);
                    continue;
                }
                Ok(_) => {}
            }
            let elapsed = started.elapsed();
            let p = &self.items[index];
            if p.view.pending == 0 && elapsed >= GRACE {
                return;
            }
            let wake = p.tracker.as_ref().map_or(Duration::ZERO, |t| t.next_wake());
            std::thread::sleep(
                wake.clamp(Duration::from_millis(2), Duration::from_millis(20))
                    .min(LIMIT.saturating_sub(elapsed)),
            );
        }
        // Out of time. What is already verified no longer waits for the rest.
        self.keep_verified(id);
    }

    /// Commit and link the saves that only wait for the rest of their burst.
    /// Every pause, stop and exit comes through here, also an automatic one. A
    /// project that stops because of an error does not.
    pub(super) fn keep_verified(&mut self, id: &str) {
        let Some(index) = self
            .items
            .iter()
            .position(|p| p.view.id == id && p.view.tracking && p.tracker.is_some())
        else {
            return;
        };
        match self.items[index].step(|tracker| tracker.commit_held()) {
            Err(error) => self.items[index].stop(Some(error)),
            Ok(saved) => self.link_rows(index, &saved),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::example_project;
    use super::*;
    use crate::journal::Phase;

    fn recording(base: &Path) -> (Projects, String, PathBuf) {
        let key = [21; 32];
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let file = root.join("draft.docx");
        crate::fixture::write_docx(&file, "first draft", "draft");
        let id = format!("{:064x}", 7);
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
        let mut projects = Projects::default();
        projects.reopen(&db, false, key, make).unwrap();
        projects.sessions.test_storage();
        let p = &mut projects.items[0];
        p.open_index(key).unwrap();
        p.reserve(&[], None, None).unwrap();
        let until = Instant::now() + Duration::from_secs(8);
        while !p.index.ready() && Instant::now() < until {
            p.index
                .warm
                .as_mut()
                .unwrap()
                .tick(Duration::from_millis(10))
                .unwrap();
        }
        assert!(p.index.ready());
        projects.prepare_round();
        assert!(projects.items[0].view.tracking);
        assert_eq!(projects.journal.active[&id].state, Phase::Running);
        (projects, id, file)
    }

    fn saved_rows(projects: &mut Projects, session: &str) -> Vec<i64> {
        let records = projects.sessions.storage().unwrap().work_records().unwrap();
        let (_, bytes) = records.iter().find(|(key, _)| key == session).unwrap();
        let saved: crate::journal::Session = serde_json::from_slice(bytes).unwrap();
        saved.rows
    }

    /// One marker per linked live save, first observed between the write and
    /// the moment the row was linked.
    fn marked(projects: &Projects, session: &str, rows: &[i64], written: Instant, linked: Instant) {
        let saves = projects.media.saves();
        assert_eq!(saves.iter().map(|s| s.row).collect::<Vec<_>>(), rows);
        for saved in saves {
            assert_eq!(saved.session, session);
            assert_eq!(saved.project, projects.items[0].view.id);
            assert_eq!(
                saved.source,
                crate::media::timeline::MarkerSource::LocalSnapshot
            );
            assert!(saved.generation.is_some());
            let at = saved.received.unwrap();
            assert!(written <= at && at <= linked);
        }
    }

    #[test]
    fn a_recheck_joins_neither_the_session_nor_the_timeline() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, _) = recording(&base);
        let row = projects.items[0].view.rows[0]["id"].as_i64().unwrap();
        let rescan = hhh_core::watch::Saved {
            row: row + 1,
            received: None,
            generation: Some(1),
            source: "rescan",
        };
        projects.link_rows(0, &[rescan]);
        assert!(projects.journal.active[&id].rows.is_empty());
        assert!(projects.media.saves().is_empty());
        assert!(!projects.journal.error);
    }

    /// Files saved at the same moment are committed together. Each one still
    /// becomes one row of the session and one marker, before the stop ends.
    #[test]
    fn files_saved_together_each_join_the_session_once() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, file) = recording(&base);
        let session = projects.journal.active[&id].id.clone();
        for _ in 0..20 {
            projects.service_round();
            std::thread::sleep(Duration::from_millis(10));
        }
        let written = Instant::now();
        crate::fixture::write_docx(&file, "saved with the scenes", "draft");
        for n in 0..6 {
            std::fs::write(
                file.with_file_name(format!("{n}.tscn")),
                format!("[gd_scene format=3]\n[node name=\"N{n}\" type=\"Node\"]\n"),
            )
            .unwrap();
        }
        projects
            .action(&id, "stop", Some(&session), None, None)
            .unwrap();
        let rows = projects.journal.history[0].rows.clone();
        assert_eq!(rows.len(), 7);
        assert!(rows.is_sorted_by(|a, b| a < b), "commit order, no repeats");
        assert_eq!(saved_rows(&mut projects, &session), rows);
        marked(&projects, &session, &rows, written, Instant::now());
        let view = &projects.items[0].view.rows;
        assert!(rows.iter().all(|id| view.iter().any(|r| r["id"] == *id)));
    }

    /// Save a burst and return once a save of it is verified and only waits
    /// for the others: the rows linked so far, and how many wait.
    #[cfg(debug_assertions)]
    fn hold(projects: &mut Projects, id: &str, file: &Path) -> (usize, usize) {
        let names: Vec<_> = (0..6)
            .map(|n| file.with_file_name(format!("{n}.tscn")))
            .collect();
        let written = Instant::now();
        for path in &names {
            std::fs::write(
                path,
                "[gd_scene format=3]\n[node name=\"N\" type=\"Node\"]\n",
            )
            .unwrap();
        }
        loop {
            let tracker = projects.items[0].tracker.as_ref().unwrap();
            let held = |path: &&PathBuf| {
                tracker.save_stage(path, written) == hhh_core::watch::SaveStage::Held
            };
            let waiting = names.iter().filter(held).count();
            if waiting > 0 {
                return (projects.journal.active[id].rows.len(), waiting);
            }
            assert!(written.elapsed() < Duration::from_secs(10));
            let saved = projects.items[0].tick().unwrap();
            projects.link_rows(0, &saved);
        }
    }

    /// An automatic pause and the app's exit do not wait for saves in flight.
    /// A save that is verified and only waits for its burst is still kept.
    #[cfg(debug_assertions)]
    #[test]
    fn an_automatic_end_keeps_the_saves_that_are_already_verified() {
        for exit in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let (mut projects, id, file) = recording(&base);
            let (known, waiting) = hold(&mut projects, &id, &file);
            let rows = if exit {
                projects.finish_work();
                projects.journal.history[0].rows.clone()
            } else {
                projects
                    .change(&id, Phase::Auto, crate::now_ms(), false)
                    .unwrap();
                projects.journal.active[&id].rows.clone()
            };
            assert!(rows.len() >= known + waiting, "{rows:?} {known} {waiting}");
        }
    }

    /// The last commit can take a while. Windows stop being recorded before
    /// it, also when nobody asked for the pause.
    #[cfg(debug_assertions)]
    #[test]
    fn window_recording_stops_before_an_automatic_end_commits() {
        use crate::media::service::Msg;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, file) = recording(&base);
        let (gate, messages) = window(&mut projects, &id);
        let (_, waiting) = hold(&mut projects, &id, &file);
        assert!(gate.is_open());
        projects
            .change(&id, Phase::Auto, crate::now_ms(), false)
            .unwrap();
        assert!(!gate.is_open());
        let after: Vec<Msg> = messages
            .try_iter()
            .skip_while(|m| !matches!(m, Msg::Finalize(p, _) if *p == id))
            .collect();
        let saved = after.iter().filter(|m| matches!(m, Msg::Saved(_))).count();
        assert!(saved >= waiting, "sealed before the last {waiting} saves");
    }

    /// The first save of a burst is durable, the next one fails. The user
    /// pauses before the next step, and still learns about the failure.
    #[test]
    fn a_pause_does_not_hide_that_the_last_saves_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, _, file) = recording(&base);
        let p = &mut projects.items[0];
        let db = rusqlite::Connection::open(&p.db).unwrap();
        db.execute_batch(&format!(
            "CREATE TRIGGER refuse BEFORE INSERT ON versions
             WHEN (SELECT count(*) FROM versions)>{}
             BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
            p.view.rows.len()
        ))
        .unwrap();
        for n in 0..6 {
            std::fs::write(
                file.with_file_name(format!("{n}.tscn")),
                format!("[gd_scene format=3]\n[node name=\"N{n}\" type=\"Node\"]\n"),
            )
            .unwrap();
        }
        let end = Instant::now() + Duration::from_secs(10);
        while p.tick().unwrap().is_empty() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(2));
        }
        p.pause().unwrap();
        assert_eq!(p.view.error, Some("storage"));
        assert!(!p.view.tracking && p.index.warm.is_none());
    }

    /// No step follows a pause, so it has to read what the last one could not.
    #[test]
    fn a_pause_shows_the_saves_the_last_step_could_not_read() {
        for lasting in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let (mut projects, _, _) = recording(&base);
            let p = &mut projects.items[0];
            let db = rusqlite::Connection::open(&p.db).unwrap();
            let known = std::mem::take(&mut p.view.rows).len();
            db.execute_batch("ALTER TABLE versions RENAME TO away")
                .unwrap();
            p.step(|_| {
                Ok(vec![hhh_core::watch::Saved {
                    row: 1,
                    received: None,
                    generation: None,
                    source: "local_snapshot",
                }])
            })
            .unwrap();
            if !lasting {
                db.execute_batch("ALTER TABLE away RENAME TO versions")
                    .unwrap();
            }
            p.pause().unwrap();
            assert_eq!(p.view.error.is_some(), lasting);
            assert_eq!(p.view.rows.len(), if lasting { 0 } else { known });
        }
    }

    /// Committed saves reach the session even if the history cannot be read
    /// right after them. The next step reads it again.
    #[test]
    fn an_unreadable_history_does_not_cost_the_session_its_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, _, _) = recording(&base);
        let db = rusqlite::Connection::open(&projects.items[0].db).unwrap();
        let p = &mut projects.items[0];
        let known = p.view.rows.len();
        assert!(known > 0);
        p.view.rows.clear();
        let one = hhh_core::watch::Saved {
            row: 1,
            received: None,
            generation: None,
            source: "local_snapshot",
        };
        let saved = p.step(|_| {
            db.execute_batch("ALTER TABLE versions RENAME TO away")
                .unwrap();
            Ok(vec![one])
        });
        assert_eq!(saved, Ok(vec![one]));
        assert!(p.view.rows.is_empty());
        assert!(
            p.step(|_| Ok(vec![])).is_err(),
            "a lasting error is reported"
        );
        db.execute_batch("ALTER TABLE away RENAME TO versions")
            .unwrap();
        assert_eq!(p.step(|_| Ok(vec![])), Ok(vec![]));
        assert_eq!(p.view.rows.len(), known);
    }

    #[test]
    fn a_save_just_before_stop_belongs_to_the_session() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, file) = recording(&base);
        let session = projects.journal.active[&id].id.clone();
        // Let the live watch settle on the baseline before the save.
        for _ in 0..20 {
            projects.service_round();
            std::thread::sleep(Duration::from_millis(10));
        }
        let written = Instant::now();
        crate::fixture::write_docx(&file, "second draft with more words", "draft");
        projects
            .action(&id, "stop", Some(&session), None, None)
            .unwrap();
        let ended = &projects.journal.history[0];
        assert_eq!(ended.id, session);
        assert_eq!(ended.state, Phase::Ended);
        assert_eq!(ended.rows.len(), 1, "the save before stop is linked");
        let rows = ended.rows.clone();
        assert_eq!(saved_rows(&mut projects, &session), rows);
        marked(&projects, &session, &rows, written, Instant::now());
    }

    #[test]
    fn a_save_during_recording_belongs_to_the_session() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, file) = recording(&base);
        for _ in 0..20 {
            projects.service_round();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(projects.media.saves().is_empty(), "the baseline is no save");
        let written = Instant::now();
        crate::fixture::write_docx(&file, "saved while recording", "draft");
        let until = Instant::now() + Duration::from_secs(8);
        while projects.journal.active[&id].rows.is_empty() && Instant::now() < until {
            projects.service_round();
            std::thread::sleep(Duration::from_millis(10));
        }
        let committed = Instant::now();
        let rows = projects.journal.active[&id].rows.clone();
        assert_eq!(rows.len(), 1);
        let session = projects.journal.active[&id].id.clone();
        assert_eq!(saved_rows(&mut projects, &session), rows);
        marked(&projects, &session, &rows, written, committed);
        let started = Instant::now();
        projects
            .action(&id, "stop", Some(&session), None, None)
            .unwrap();
        // Nothing left to analyse: stopping waits only for events in flight.
        assert!(started.elapsed() < LIMIT);
        assert_eq!(projects.journal.history[0].rows, rows);
    }

    #[test]
    fn a_save_just_before_pause_belongs_to_the_session() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, file) = recording(&base);
        let session = projects.journal.active[&id].id.clone();
        for _ in 0..20 {
            projects.service_round();
            std::thread::sleep(Duration::from_millis(10));
        }
        let written = Instant::now();
        crate::fixture::write_docx(&file, "paused after this save", "draft");
        projects
            .action(&id, "pause", Some(&session), None, None)
            .unwrap();
        let paused = &projects.journal.active[&id];
        assert_eq!(paused.state, Phase::Manual);
        assert_eq!(paused.rows.len(), 1);
        let rows = paused.rows.clone();
        marked(&projects, &session, &rows, written, Instant::now());
        assert!(!projects.items[0].view.tracking);
    }

    /// One window of the project is being recorded.
    fn window(
        projects: &mut Projects,
        id: &str,
    ) -> (
        std::sync::Arc<crate::media::gate::Gate>,
        std::sync::mpsc::Receiver<crate::media::service::Msg>,
    ) {
        use crate::media::service::{Link, Shared};
        let session = projects.journal.active[id].id.clone();
        let shared = std::sync::Arc::new(Shared::default());
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        projects.media = crate::media::hub::Hub::linked(Some(Link::test(shared.clone(), tx)));
        let clock = crate::media::clock::RunClock::start(0);
        let gate = std::sync::Arc::new(crate::media::gate::Gate::open(0, 9));
        assert!(shared.admit_for_test(id, &session, 0, gate.clone(), clock));
        (gate, rx)
    }

    #[test]
    fn idle_rounds_preserve_window_selection_for_start_and_resume() {
        use crate::media::service::{Link, Shared};
        for kind in ["stop", "pause"] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let (mut projects, id, _) = recording(&base);
            let session = projects.journal.active[&id].id.clone();
            let shared = std::sync::Arc::new(Shared::default());
            let (tx, _rx) = std::sync::mpsc::sync_channel(16);
            projects.media = crate::media::hub::Hub::linked(Some(Link::test(shared.clone(), tx)));
            let live = projects.media.epoch(&id);
            projects
                .action(&id, kind, Some(&session), None, None)
                .unwrap();
            // media_prepare checks this epoch on both sides of the OS picker.
            let before = projects.media.epoch(&id);
            assert_ne!(before, live, "a real stop invalidates earlier picks");
            for _ in 0..5 {
                projects.service_round();
            }
            let after = projects.media.epoch(&id);
            assert_eq!(before, after, "the system picker was open during {kind}");
            shared.stop_all();
            assert_ne!(projects.media.epoch(&id), before);
        }
    }

    #[test]
    fn a_lost_tracker_still_closes_windows_before_the_next_journal_tick() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, _) = recording(&base);
        let (gate, _messages) = window(&mut projects, &id);
        projects.items[0].stop(Some("storage"));
        projects.journal.last = Some((Instant::now(), crate::now_ms()));
        projects.service_round();
        assert!(!gate.is_open());
    }

    /// A stop closes the windows' gates before it waits for saves in
    /// flight: the writer is told to seal the run before the save settled
    /// during the wait is passed on.
    #[test]
    fn window_recording_stops_before_the_wait_for_saves() {
        use crate::media::service::Msg;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (mut projects, id, file) = recording(&base);
        let session = projects.journal.active[&id].id.clone();
        let (gate, rx) = window(&mut projects, &id);
        for _ in 0..20 {
            projects.service_round();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            rx.try_recv().is_err(),
            "a tracking project is never blocked"
        );
        crate::fixture::write_docx(&file, "saved just before the stop", "draft");
        projects
            .action(&id, "stop", Some(&session), None, None)
            .unwrap();
        assert!(!gate.is_open());
        let messages: Vec<Msg> = rx.try_iter().collect();
        assert!(
            matches!(messages.first(), Some(Msg::Finalize(p, _)) if *p == id),
            "the run is sealed first"
        );
        let saved: Vec<i64> = messages
            .iter()
            .filter_map(|m| match m {
                Msg::Saved(s) => Some(s.row),
                _ => None,
            })
            .collect();
        assert_eq!(
            saved, projects.journal.history[0].rows,
            "then the settled save"
        );
        // Blocking again is harmless and sends nothing new.
        projects
            .media
            .block(&id, crate::media::run::GapReason::Paused);
        projects.service_round();
        assert!(rx.try_iter().all(|m| !matches!(m, Msg::Finalize(..))));
        assert!(!projects.journal.error);
    }

    #[test]
    fn media_writes_need_the_running_session_and_its_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let (projects, id, _) = recording(&base);
        let session = projects.journal.active[&id].id.clone();
        let scope = projects.items[0].view.scope_revision;
        assert!(projects.media_check(&id, &session, Some(scope)).is_ok());
        assert_eq!(
            projects.media_check(&id, "other", Some(scope)).unwrap_err(),
            "session"
        );
        assert_eq!(
            projects
                .media_check(&id, &session, Some(scope + 1))
                .unwrap_err(),
            "stale"
        );
        assert_eq!(
            projects.media_check("nope", &session, None).unwrap_err(),
            "unknown_project"
        );
        let (_, rows) = projects.media_rows(&id, &session).unwrap();
        assert!(rows.is_empty());
        assert_eq!(projects.media_rows(&id, "other").unwrap_err(), "stale");
    }
}
