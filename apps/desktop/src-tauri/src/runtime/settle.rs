//! A save that is still being analysed when a recording span ends belongs to
//! that span. Finish it before the tracker is parked, or it would only reach
//! the history as a later baseline and the session would list no saves.
use super::*;
use std::time::Instant;

/// One save waits QUIET (750 ms) and VERIFY (250 ms) before analysis. Stay
/// below the window's three-second freshness check.
const LIMIT: Duration = Duration::from_millis(2000);
/// File events already on the way need a moment to reach the tracker.
const GRACE: Duration = Duration::from_millis(400);

impl Projects {
    /// Link a committed save to the project's running work session. Only a
    /// live snapshot joins it; a recheck has no moment in the session.
    pub(super) fn link_row(&mut self, index: usize, saved: hhh_core::watch::Saved) {
        let p = &self.items[index];
        let row = saved.row;
        self.sessions.link(&p.view.id, row);
        if let Some(s) = self.journal.active.get_mut(&p.view.id)
            && s.state == crate::journal::Phase::Running
            && !s.rows.contains(&row)
            && saved.source == "local_snapshot"
        {
            s.rows.push(row);
            match self
                .sessions
                .storage()
                .and_then(|store| store.save_work(&s.id, s))
            {
                // The marker follows the stored row and never affects it.
                Ok(()) => self.media.saved(crate::media::hub::Saved {
                    project: p.view.id.clone(),
                    session: s.id.clone(),
                    row,
                    received: saved.received,
                    generation: saved.generation,
                    source: crate::media::timeline::MarkerSource::LocalSnapshot,
                }),
                Err(_) => self.journal.error = true,
            }
        }
    }

    /// Commit the saves still in progress before the user stops or pauses.
    /// Bounded, so a slow or stuck file cannot hold the command.
    pub(super) fn settle(&mut self, id: &str) {
        let started = Instant::now();
        while started.elapsed() < LIMIT {
            let Some(index) = self
                .items
                .iter()
                .position(|p| p.view.id == id && p.view.tracking && p.tracker.is_some())
            else {
                return;
            };
            match self.items[index].tick() {
                // The same failure in service_round stops the project.
                Err(error) => {
                    self.items[index].stop(Some(error));
                    return;
                }
                Ok(Some(saved)) => {
                    self.link_row(index, saved);
                    continue;
                }
                Ok(None) => {}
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
        projects.link_row(0, rescan);
        assert!(projects.journal.active[&id].rows.is_empty());
        assert!(projects.media.saves().is_empty());
        assert!(!projects.journal.error);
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
}
