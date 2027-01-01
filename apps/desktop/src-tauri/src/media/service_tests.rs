//! The media thread with the scripted capture service and a temporary
//! store: no screen access.

use super::*;
use crate::media::capture::fake::Fake;
use crate::media::store::RunState;

const PROJECT: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
/// A second project, after [`PROJECT`] in map order.
const OTHER: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SESSION: &str = "session-1";
const KEY: [u8; 32] = [9; 32];
const SERVICE: &str = "hhh.test.project.v1";

struct Rig {
    _dir: tempfile::TempDir,
    root: PathBuf,
    fake: Arc<Fake>,
    svc: Service,
}

fn rig() -> Rig {
    rig_with(None)
}

fn rig_with(renderer: Option<Renderer>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    rig_at(dir, root, renderer)
}

fn rig_at(dir: tempfile::TempDir, root: PathBuf, renderer: Option<Renderer>) -> Rig {
    let fake = Arc::new(Fake::default());
    let svc = Service::launch(Setup {
        records: root.join("records"),
        open: Box::new(|dir, _, project| Store::open_as(dir, KEY, project, SERVICE)),
        capture: Some(fake.clone()),
        renderer,
        reason: None,
    })
    .unwrap();
    Rig {
        _dir: dir,
        root,
        fake,
        svc,
    }
}

impl Rig {
    fn db(&self) -> PathBuf {
        self.root.join("history.sqlite")
    }

    fn pick(&self, session: &str) -> String {
        self.pick_in(PROJECT, session)
    }

    fn pick_in(&self, project: &str, session: &str) -> String {
        let picked = self.fake.pick(&[]).unwrap();
        let epoch = self.svc.link().unwrap().epoch(project);
        let (db, project, session) = (self.db(), project.to_owned(), session.to_owned());
        self.svc
            .call(move |m| m.register(picked, project, session, 3, db, epoch))
            .unwrap()
            .token
    }

    fn start(&self, token: String, request: &str) -> Result<Started> {
        self.start_in(PROJECT, token, request)
    }

    fn start_in(&self, project: &str, token: String, request: &str) -> Result<Started> {
        let epoch = self.svc.link().unwrap().epoch(project);
        self.start_at(project, token, request, epoch)
    }

    /// A start checked by the tracking thread at `epoch`.
    fn start_at(&self, project: &str, token: String, request: &str, epoch: u64) -> Result<Started> {
        let start = Start {
            project: project.into(),
            session: SESSION.into(),
            token,
            consent: CONSENT,
            mode: Mode::Normal,
            interval: None,
            masks: Vec::new(),
            auto: AutoTimelapse {
                enabled: true,
                seconds: 15,
            },
            request: request.into(),
        };
        self.svc.call(move |m| m.start(start, epoch))
    }

    fn delete(
        &self,
        project: &str,
        track: &str,
        confirm: Option<String>,
    ) -> Result<(Affected, bool)> {
        self.delete_where(project, None, Some(track), confirm)
    }

    fn delete_where(
        &self,
        project: &str,
        run: Option<&str>,
        track: Option<&str>,
        confirm: Option<String>,
    ) -> Result<(Affected, bool)> {
        let request = DeleteRequest {
            project: project.into(),
            db: self.db(),
            run: run.map(str::to_owned),
            track: track.map(str::to_owned),
            render: None,
            confirm,
        };
        self.svc.call(move |m| m.delete(request))
    }

    fn gate(&self, project: &'static str, i: usize) -> Arc<Gate> {
        self.svc
            .call(move |m| Ok(m.runs[project].tracks[i].gate.clone()))
            .unwrap()
    }

    fn status(&self) -> MediaStatus {
        self.svc.call(|m| Ok(m.status(PROJECT))).unwrap()
    }

    fn page(&self, rows: Vec<RowInfo>) -> Page {
        let db = self.db();
        self.svc
            .call(move |m| {
                m.page(PageRequest {
                    project: PROJECT.into(),
                    session: SESSION.into(),
                    db,
                    rows,
                    from: None,
                    to: None,
                    cursor: None,
                    limit: None,
                })
            })
            .unwrap()
    }

    /// Frames every 10 ms from `from` ms, numbered so each differs.
    fn frames(&self, generation: u64, colour: u8, from: i64, count: i64) {
        let window = self.fake.window(generation);
        for n in 0..count {
            let at = from + n * 10;
            window
                .lock()
                .unwrap()
                .frame(at * 1_000, colour.wrapping_add(n as u8 * 7), at as u32);
        }
    }

    fn wait(&self, what: impl Fn(&MediaStatus) -> bool) -> MediaStatus {
        self.wait_for(Duration::from_secs(5), what)
    }

    fn wait_for(&self, timeout: Duration, what: impl Fn(&MediaStatus) -> bool) -> MediaStatus {
        let until = Instant::now() + timeout;
        loop {
            let status = self.status();
            if what(&status) || Instant::now() > until {
                return status;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn generation(started: &Started) -> u64 {
    started.generation
}

#[test]
fn recording_indicator_and_handoff_wait_for_a_real_frame() {
    let rig = rig();
    let (tx, rx) = mpsc::channel();
    rig.svc
        .on_recording(move |seconds| tx.send(seconds).unwrap())
        .unwrap();
    let started = rig.start(rig.pick(SESSION), "start").unwrap();
    let window = rig.fake.window(started.generation);
    assert_eq!(rig.status().tracks[0].state, "connecting");
    assert!(rx.try_recv().is_err());
    assert_eq!(window.lock().unwrap().first_frames, 0);
    rig.frames(started.generation, 50, 0, 30);
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Some(0));
    // Simulate a long-running recording without sleeping.
    rig.svc
        .call(|m| {
            m.runs.get_mut(PROJECT).unwrap().tracks[0].first_frame =
                Some(Instant::now() - Duration::from_secs(3601));
            m.publish();
            m.publish();
            Ok(())
        })
        .unwrap();
    assert_eq!(rx.try_recv().unwrap(), Some(3601));
    assert!(rx.try_recv().is_err());
    assert_eq!(window.lock().unwrap().first_frames, 1);
    rig.svc.stop_all();
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), None);
    rig.svc.shutdown();
}

#[test]
fn two_windows_a_save_stopping_one_then_all_and_an_auto_timelapse() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    // A retried request answers the same, without a second start.
    let again = rig.start("unused".into(), "r1").unwrap();
    assert_eq!(again.track, first.track);
    let token = rig.pick(SESSION);
    let run = first.run.clone();
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    let second = rig
        .svc
        .call(move |m| m.add(PROJECT, &run, &token, Vec::new(), "r2".into(), epoch))
        .unwrap();
    assert_ne!(first.track, second.track);
    rig.frames(generation(&first), 40, 0, 30);
    rig.frames(generation(&second), 200, 0, 30);
    // A save confirmed while both windows record.
    std::thread::sleep(Duration::from_millis(150));
    rig.svc.link().unwrap().saved(Saved {
        project: PROJECT.into(),
        session: SESSION.into(),
        row: 7,
        received: Some(Instant::now()),
        generation: Some(1),
        source: MarkerSource::LocalSnapshot,
    });
    std::thread::sleep(Duration::from_millis(250));
    let status = rig.wait(|s| s.tracks.iter().all(|t| t.state == "recording"));
    assert_eq!(status.state, "recording");
    assert_eq!(status.tracks.len(), 2);
    assert_eq!(status.tracks[0].name.alias, "Window 1");

    // Stopping one window leaves the other recording.
    let (run, track) = (first.run.clone(), first.track.clone());
    rig.svc
        .call(move |m| m.stop(PROJECT, &run, Some(&track)))
        .unwrap();
    rig.frames(generation(&first), 40, 400, 10);
    rig.frames(generation(&second), 200, 400, 30);
    std::thread::sleep(Duration::from_millis(400));
    let status = rig.wait(|s| s.tracks.iter().any(|t| t.state == "stopped"));
    assert_eq!(status.tracks[0].state, "stopped");
    assert_eq!(status.tracks[1].state, "recording");
    let stopped_frames = status.tracks[0].frames;

    // Stopping the session closes every gate at once, then seals the run.
    rig.svc.link().unwrap().block(PROJECT, GapReason::Paused);
    rig.frames(generation(&second), 200, 900, 5);
    let status = rig.wait(|s| s.state == "off" && s.render.is_some());
    assert_eq!(status.state, "off");
    assert!(status.tracks.is_empty());

    let page = rig.page(vec![RowInfo {
        row: 7,
        source: MarkerSource::LocalSnapshot,
        at: None,
    }]);
    assert_eq!(page.tracks.len(), 2);
    for track in &page.tracks {
        assert_eq!(track.spans.len(), 1, "{track:?}");
    }
    assert_eq!(page.markers.len(), 1);
    let mut candidates = page.markers[0].candidates.clone();
    candidates.sort();
    let mut both = vec![first.track.clone(), second.track.clone()];
    both.sort();
    assert_eq!(candidates, both, "the save names both windows");
    assert_eq!(page.markers[0].linked, None);

    // Nothing of the stopped window was written after its stop.
    let (one, two) = rig
        .svc
        .call(move |m| {
            let store = m.existing(PROJECT)?;
            let tracks = store.tracks_for_work(SESSION)?;
            let count = |id: i64| -> Result<u32> {
                Ok(store
                    .segments_in(
                        id,
                        Span {
                            start: 0,
                            end: Us::MAX,
                        },
                    )?
                    .iter()
                    .map(|s| s.samples)
                    .sum())
            };
            Ok((count(tracks[0].id)?, count(tracks[1].id)?))
        })
        .unwrap();
    assert_eq!(u64::from(one), stopped_frames);
    assert!(one <= 30 && two > 30, "{one} {two}");

    // The auto timelapse was queued for the split layout and planned; this
    // build has no render engine, so it ends there.
    assert_eq!(page.renders.len(), 1);
    assert_eq!(page.renders[0].layout, Layout::Split);
    assert_eq!(page.renders[0].seconds, 15);
    let status = rig.wait(|s| s.render.as_ref().is_some_and(|r| r.state == "failed"));
    let render = status.render.unwrap();
    assert_eq!(render.state, "failed");
    // Planning found the scenes; only the engine is missing here.
    assert_eq!(render.reason, Some("unsupported"));
    let job = parse_id(&page.renders[0].job, 'j').unwrap().1;
    let spans = rig
        .svc
        .call(move |m| m.existing(PROJECT)?.spans(job))
        .unwrap();
    assert!(!spans.is_empty(), "the plan's frames were kept");
    // Split: both windows appear, each in its own cell.
    let lanes: BTreeSet<(u32, i64)> = spans.iter().map(|s| (s.lane, s.track)).collect();
    assert_eq!(lanes.len(), 2, "{lanes:?}");

    // A per-window build answers every job, and the status lists each one
    // while it runs, not only the last.
    let (jobs, status) = rig
        .svc
        .call(|m| {
            let jobs = m.build(
                PROJECT,
                SESSION,
                None,
                BuildSettings {
                    seconds: 10,
                    layout: Layout::Single,
                    aspect: super::super::edit::Aspect::Wide,
                    tracks: None,
                    excluded: Vec::new(),
                    pins: Vec::new(),
                    base_ms: 0,
                    hidden: Vec::new(),
                    short_edge: None,
                },
            )?;
            Ok((jobs, m.status(PROJECT)))
        })
        .unwrap();
    assert_eq!(jobs.len(), 2, "{jobs:?}");
    assert_ne!(jobs[0], jobs[1]);
    let listed: Vec<&str> = status.renders.iter().map(|r| r.job.as_str()).collect();
    assert_eq!(listed, jobs, "both jobs are listed while they run");
    let status = rig.wait(|s| s.renders.is_empty());
    assert!(status.renders.is_empty());
    assert_eq!(rig.page(Vec::new()).renders.len(), 3);
}

#[test]
fn a_user_link_is_kept_with_its_revision() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 90, 0, 20);
    std::thread::sleep(Duration::from_millis(250));
    rig.svc.link().unwrap().block(PROJECT, GapReason::Paused);
    rig.wait(|s| s.state == "off");
    let link = |track: Option<String>, revision: u64| {
        let db = rig.db();
        rig.svc.call(move |m| {
            m.link(LinkRequest {
                project: PROJECT.into(),
                session: SESSION.into(),
                db,
                row: 3,
                source: MarkerSource::Rescan,
                track,
                revision,
            })
        })
    };
    let revision = link(Some(first.track.clone()), 0).unwrap();
    assert!(revision > 0);
    assert_eq!(link(None, 0).unwrap_err(), "stale");
    let rows = vec![RowInfo {
        row: 3,
        source: MarkerSource::Rescan,
        at: Some(1_000),
    }];
    let page = rig.page(rows);
    assert_eq!(
        page.markers[0].linked.as_deref(),
        Some(first.track.as_str())
    );
    // A rescan has no moment in the session: no candidates.
    assert!(page.markers[0].candidates.is_empty());
    let cleared = link(None, revision).unwrap();
    assert!(cleared > revision);
}

#[test]
fn active_window_pick_keeps_its_issuing_login_until_discard() {
    let rig = rig();
    let token = rig.pick(SESSION);
    rig.svc
        .call(move |m| {
            assert_eq!(m.active_owner(&token), Err("stale"));
            m.bind_owner(&token, "login-a".into())?;
            assert_eq!(m.bind_owner(&token, "login-b".into()), Err("stale"));
            assert_eq!(m.active_owner(&token)?, "login-a");
            m.discard(&token);
            assert_eq!(m.active_owner(&token), Err("stale"));
            Ok(())
        })
        .unwrap();
}

#[test]
fn tokens_sessions_consent_and_blocks_are_checked() {
    let rig = rig();
    let start = |token: &str, session: &str, consent: u32, epoch: u64, request: &str| {
        let start = Start {
            project: PROJECT.into(),
            session: session.into(),
            token: token.into(),
            consent,
            mode: Mode::Smart,
            interval: None,
            masks: Vec::new(),
            auto: AutoTimelapse::default(),
            request: request.into(),
        };
        rig.svc.call(move |m| m.start(start, epoch))
    };
    // Unknown token.
    assert_eq!(
        start("nope", SESSION, CONSENT, 0, "a").unwrap_err(),
        "expired"
    );
    assert_eq!(
        rig.svc.call(|m| m.peek("nope", PROJECT)).unwrap_err(),
        "expired"
    );
    // Consent of another revision.
    let token = rig.pick(SESSION);
    assert_eq!(start(&token, SESSION, 2, 0, "b").unwrap_err(), "consent");
    // A token picked for another session.
    assert_eq!(
        start(&token, "other", CONSENT, 0, "c").unwrap_err(),
        "session"
    );
    // Expired after 60 s.
    rig.svc
        .call(|m| {
            for pending in &mut m.tokens {
                pending.expires = Instant::now() - Duration::from_secs(1);
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(
        start(&token, SESSION, CONSENT, 0, "d").unwrap_err(),
        "expired"
    );
    // A stop between the session check and the start refuses the start.
    let token = rig.pick(SESSION);
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    rig.svc.link().unwrap().block(PROJECT, GapReason::Paused);
    assert_eq!(
        start(&token, SESSION, CONSENT, epoch, "e").unwrap_err(),
        "stale"
    );
    assert!(rig.status().tracks.is_empty());
    // A used token is gone.
    let token = rig.pick(SESSION);
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    start(&token, SESSION, CONSENT, epoch, "f").unwrap();
    rig.svc.link().unwrap().block(PROJECT, GapReason::Paused);
    rig.wait(|s| s.state == "off");
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    assert_eq!(
        start(&token, SESSION, CONSENT, epoch, "g").unwrap_err(),
        "expired"
    );
}

#[test]
fn the_emergency_stop_closes_every_gate_without_the_queue() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    let gate = rig
        .svc
        .call(|m| Ok(m.runs[PROJECT].tracks[0].gate.clone()))
        .unwrap();
    assert!(gate.is_open());
    // Holding the media thread busy does not delay the gate.
    let (hold, release) = mpsc::channel::<()>();
    let (entered, busy) = mpsc::channel();
    let svc = &rig.svc;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            svc.call(move |_| {
                entered.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
            .unwrap()
        });
        busy.recv_timeout(Duration::from_secs(5)).unwrap();
        svc.stop_all();
        assert!(!gate.is_open(), "closed while the writer is busy");
        hold.send(()).unwrap();
    });
    rig.frames(generation(&first), 40, 0, 5);
    let status = rig.wait(|s| s.state == "off");
    assert_eq!(status.state, "off");
}

#[test]
fn a_restart_recovers_footage_and_never_resumes_recording() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let media = store::media_dir(&root.join("records"), PROJECT).unwrap();
    let run = {
        let mut store = Store::open_as(&media, KEY, PROJECT, SERVICE).unwrap();
        let run = store.start_run(SESSION, &RunDetail::default()).unwrap();
        store.add_track(run, 5, 0, &TrackDetail::default()).unwrap();
        run
        // Dropped while recording, as if the app died.
    };
    let svc = Service::launch(Setup {
        records: root.join("records"),
        open: Box::new(|dir, _, project| Store::open_as(dir, KEY, project, SERVICE)),
        capture: Some(Arc::new(Fake::default())),
        renderer: None,
        reason: None,
    })
    .unwrap();
    let db = root.join("history.sqlite");
    let runs = svc
        .call(move |m| Ok(m.runs(PROJECT, SESSION, &db)))
        .unwrap();
    assert_eq!(runs, vec![id(PROJECT, 'r', run)]);
    let state = svc
        .call(|m| Ok(m.existing(PROJECT)?.runs_for(SESSION)?[0].state))
        .unwrap();
    assert_eq!(state, RunState::Interrupted);
    assert!(svc.statuses().is_empty(), "nothing records after a restart");
    svc.shutdown();
}

/// Terminate the exact child while its writer owns a live SQLite connection.
/// No service shutdown, drop or simulated crash hook runs in the child.
#[cfg(windows)]
#[test]
fn forced_exit_recovers_only_committed_samples_without_restarting_capture() {
    use std::{env, fs, process::Command};

    const CHILD: &str = "HHH_TEST_MEDIA_WRITER";
    if let Some(expected) = env::var_os(CHILD) {
        let cwd = env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(cwd, PathBuf::from(expected));
        // Always create a fresh project. Even the child never opens a
        // caller-supplied records directory.
        let dir = tempfile::tempdir_in(&cwd).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let rig = rig_at(dir, root, None);
        let started = rig.start(rig.pick(SESSION), "writer").unwrap();
        // One complete fake encoder group. Leave the next keyframe
        // buffered so an orderly shutdown would produce a second segment.
        rig.frames(generation(&started), 40, 10, 30);
        rig.frames(generation(&started), 60, 310, 30);
        let status = rig.wait(|s| s.tracks[0].frames == 60);
        assert_eq!(status.tracks[0].frames, 60);
        rig.svc
            .call(|m| {
                m.flush(PROJECT, 0, None);
                Ok(())
            })
            .unwrap();
        rig.frames(generation(&started), 80, 610, 1);
        let status = rig.wait(|s| s.tracks[0].frames == 61);
        assert_eq!(status.tracks[0].frames, 61);
        assert!(rig.gate(PROJECT, 0).is_open());
        fs::write(rig.root.join("ready"), []).unwrap();
        std::thread::sleep(Duration::from_secs(60));
        panic!("parent did not terminate its test writer");
    }

    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let mut child = Command::new(env::current_exe().unwrap())
        .current_dir(&base)
        .env(CHILD, &base)
        .args([
            "--exact",
            "media::service::tests::forced_exit_recovers_only_committed_samples_without_restarting_capture",
        ])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let ready = loop {
        if let Ok(mut entries) = fs::read_dir(&base)
            && let Some(root) = entries.find_map(|entry| {
                let root = entry.ok()?.path();
                root.join("ready").is_file().then_some(root)
            })
        {
            break Some(root);
        }
        if Instant::now() > deadline || !matches!(child.try_wait(), Ok(None)) {
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let killed = child.kill();
    let status = child.wait().unwrap();
    let root = ready.expect("test writer did not signal readiness");
    killed.unwrap();
    assert!(!status.success());

    assert_eq!(root.canonicalize().unwrap().parent(), Some(base.as_path()));
    let rig = rig_at(dir, root, None);
    let db = rig.db();
    let (report, runs, tracks, segment, samples) = rig
        .svc
        .call_timeout(Duration::from_secs(10), move |m| {
            if m.runs(PROJECT, SESSION, &db).len() != 1 {
                return Err("expected one interrupted session");
            }
            let store = m.existing(PROJECT)?;
            let tracks = store.tracks_for_work(SESSION)?;
            let [track] = tracks.as_slice() else {
                return Err("expected one track");
            };
            let segments = store.segments_in(
                track.id,
                Span {
                    start: 0,
                    end: Us::MAX,
                },
            )?;
            let [segment] = segments.as_slice() else {
                return Err("expected one committed segment");
            };
            let samples = store.read_samples(segment.id, segment.span)?.samples;
            Ok((
                store.recovered(),
                store.runs_for(SESSION)?,
                tracks,
                *segment,
                samples,
            ))
        })
        .unwrap();
    assert_eq!(report.interrupted, 1);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Interrupted);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].end_us, Some(segment.span.end));
    assert_eq!(samples.len(), 60);
    assert_eq!(samples[59].data, 600u32.to_le_bytes());
    assert_eq!(rig.status().state, "off");
    assert!(rig.svc.statuses().is_empty());
    assert!(rig.fake.windows.lock().unwrap().is_empty());
    rig.svc.shutdown();
}

#[test]
fn delete_previews_then_revokes_and_removes() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 10, 0, 20);
    std::thread::sleep(Duration::from_millis(300));
    let delete = |confirm: Option<String>| {
        let (db, track) = (rig.db(), first.track.clone());
        rig.svc.call(move |m| {
            m.delete(DeleteRequest {
                project: PROJECT.into(),
                db,
                run: None,
                track: Some(track),
                render: None,
                confirm,
            })
        })
    };
    let (affected, done) = delete(None).unwrap();
    assert!(!done);
    assert_eq!(affected.tracks, 1);
    assert_eq!(
        delete(Some("0".into())).unwrap_err(),
        "stale",
        "a confirmation must name the preview it saw"
    );
    let gate = rig
        .svc
        .call(|m| Ok(m.runs[PROJECT].tracks[0].gate.clone()))
        .unwrap();
    assert!(gate.is_open(), "a preview changes nothing");
    let (_, done) = delete(Some(affected.version.clone())).unwrap();
    assert!(done);
    assert_eq!(gate.snapshot().generation, super::super::gate::REVOKED);
    let page = rig.page(Vec::new());
    assert!(page.tracks.is_empty());
}

#[test]
fn deleting_a_track_never_touches_another_projects_window() {
    let rig = rig();
    let a = rig
        .start_in(PROJECT, rig.pick_in(PROJECT, SESSION), "a")
        .unwrap();
    let b = rig
        .start_in(OTHER, rig.pick_in(OTHER, SESSION), "b")
        .unwrap();
    // Each project's store numbers its tracks from 1.
    assert_eq!(
        parse_id(&a.track, 't').unwrap().1,
        parse_id(&b.track, 't').unwrap().1
    );
    rig.frames(generation(&a), 10, 0, 20);
    rig.frames(generation(&b), 90, 0, 20);
    std::thread::sleep(Duration::from_millis(300));
    let (gate_a, gate_b) = (rig.gate(PROJECT, 0), rig.gate(OTHER, 0));
    let (affected, _) = rig.delete(OTHER, &b.track, None).unwrap();
    let (_, done) = rig.delete(OTHER, &b.track, Some(affected.version)).unwrap();
    assert!(done);
    assert_eq!(gate_b.snapshot().generation, super::super::gate::REVOKED);
    assert!(
        gate_a.is_open(),
        "the same track number in another project goes on"
    );
    let status = rig.status();
    assert_eq!(status.tracks.len(), 1);
    assert_eq!(status.tracks[0].ended_at, None);
}

#[test]
fn a_recording_windows_next_segment_does_not_stale_its_delete_preview() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 10, 0, 30);
    std::thread::sleep(Duration::from_millis(300));
    let preview = |rig: &Rig| {
        rig.delete_where(PROJECT, Some(&first.run), None, None)
            .unwrap()
            .0
    };
    let before = preview(&rig);
    // The window flushes a segment while the person reads the preview.
    rig.svc
        .call(|m| {
            m.flush(PROJECT, 0, None);
            Ok(())
        })
        .unwrap();
    let after = preview(&rig);
    assert!(
        after.bytes > before.bytes,
        "{} {}",
        after.bytes,
        before.bytes
    );
    assert_eq!(after.version, before.version);
    // A new window in the run does change it.
    let token = rig.pick(SESSION);
    let (run, epoch) = (first.run.clone(), rig.svc.link().unwrap().epoch(PROJECT));
    rig.svc
        .call(move |m| m.add(PROJECT, &run, &token, Vec::new(), "r2".into(), epoch))
        .unwrap();
    let grown = preview(&rig);
    assert_eq!(grown.tracks, 2);
    assert_ne!(grown.version, before.version);
    assert_eq!(
        rig.delete_where(PROJECT, Some(&first.run), None, Some(before.version))
            .unwrap_err(),
        "stale"
    );
    let (_, done) = rig
        .delete_where(PROJECT, Some(&first.run), None, Some(grown.version))
        .unwrap();
    assert!(done);
}

#[test]
fn an_emergency_stop_refuses_a_start_checked_before_it() {
    let rig = rig();
    // Checked by the tracking thread, then queued behind other work.
    let token = rig.pick(SESSION);
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    // The project has no gate or open run yet; the stop still counts.
    rig.svc.stop_all();
    assert_eq!(
        rig.start_at(PROJECT, token, "late", epoch).unwrap_err(),
        "stale"
    );
    assert!(rig.status().tracks.is_empty());
    // A start checked after the stop goes ahead.
    rig.start(rig.pick(SESSION), "after").unwrap();
}

#[test]
fn an_unanswered_capture_start_is_named_and_leaves_the_service_working() {
    let rig = rig();
    rig.fake
        .refusals
        .lock()
        .unwrap()
        .push_back(CaptureError::Blocked);
    let token = rig.pick(SESSION);
    assert_eq!(rig.start(token, "held").unwrap_err(), "blocked");
    assert_eq!(rig.status().state, "off");
    // Another window can be chosen and recorded without restarting the app.
    let started = rig.start(rig.pick(SESSION), "next").unwrap();
    rig.frames(generation(&started), 10, 0, 5);
    rig.wait(|s| s.state == "recording");
}

#[test]
fn a_cancelled_tasks_late_note_does_not_end_the_next_one() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 10, 0, 5);
    rig.svc.link().unwrap().block(PROJECT, GapReason::Paused);
    rig.wait(|s| s.state == "off");
    rig.svc
        .call(|m| {
            let store = m.existing(PROJECT)?;
            let job = store.create_job(SESSION, b"{}", super::super::render::PLAN_VERSION)?;
            store.set_job(job, JobState::Queued, 0)?;
            // The job was cancelled and queued again: task 2 is current.
            m.rendering.insert(
                (PROJECT.into(), job),
                Running {
                    cancel: Arc::new(AtomicBool::new(false)),
                    state: "queued",
                    progress: 0.0,
                    task: 2,
                },
            );
            let note = |task: u64, kind: jobs::NoteKind| jobs::Note {
                project: PROJECT.into(),
                job,
                job_work: SESSION.into(),
                task,
                kind,
            };
            m.note(note(1, jobs::NoteKind::Failed("cancelled")));
            assert!(m.rendering.contains_key(&(PROJECT.into(), job)));
            let state = m.existing(PROJECT)?.job(job)?.unwrap().state;
            assert_eq!(state, JobState::Queued);
            m.note(note(2, jobs::NoteKind::State(JobState::Planning, 0)));
            assert_eq!(m.rendering[&(PROJECT.into(), job)].state, "planning");
            m.note(note(2, jobs::NoteKind::Failed("encoder")));
            assert!(!m.rendering.contains_key(&(PROJECT.into(), job)));
            Ok(())
        })
        .unwrap();
}

#[test]
fn exit_seals_runs_without_a_timelapse_and_leaves_no_job_queued() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 10, 0, 30);
    std::thread::sleep(Duration::from_millis(300));
    // A render the person queued earlier is still waiting.
    let queued = rig
        .svc
        .call(|m| {
            let store = m.existing(PROJECT)?;
            let job = store.create_job(SESSION, b"{}", super::super::render::PLAN_VERSION)?;
            store.set_job(job, JobState::Queued, 0)?;
            m.rendering.insert(
                (PROJECT.into(), job),
                Running {
                    cancel: Arc::new(AtomicBool::new(false)),
                    state: "queued",
                    progress: 0.0,
                    task: 0,
                },
            );
            Ok(job)
        })
        .unwrap();
    // As on Exit: gates first, then the sessions stop, then the writer.
    rig.svc.stop_for_exit();
    std::thread::sleep(Duration::from_millis(400));
    rig.svc.shutdown();
    let media = store::media_dir(&rig.root.join("records"), PROJECT).unwrap();
    let store = Store::open_as(&media, KEY, PROJECT, SERVICE).unwrap();
    let runs = store.runs_for(SESSION).unwrap();
    assert_eq!(runs[0].state, RunState::Stopped);
    let jobs: Vec<(i64, JobState)> = store
        .jobs_for(SESSION)
        .unwrap()
        .iter()
        .map(|j| (j.id, j.state))
        .collect();
    assert_eq!(
        jobs,
        vec![(queued, JobState::Cancelled)],
        "no auto timelapse"
    );
    let segments: u32 = store
        .tracks_for_work(SESSION)
        .unwrap()
        .iter()
        .map(|t| {
            store
                .segments_in(
                    t.id,
                    Span {
                        start: 0,
                        end: Us::MAX,
                    },
                )
                .unwrap()
                .iter()
                .map(|s| s.samples)
                .sum::<u32>()
        })
        .sum();
    assert!(segments > 0, "the last buffer was written");
}

#[test]
fn shutdown_is_not_lost_when_the_channel_is_full() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 10, 0, 20);
    std::thread::sleep(Duration::from_millis(300));
    let (hold, release) = mpsc::channel::<()>();
    let (entered, busy) = mpsc::channel();
    let svc = &rig.svc;
    let link = svc.link().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            svc.call(move |_| {
                entered.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
        });
        busy.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut queued = 0;
        while link.tx.try_send(Msg::Call(Box::new(|_| {}))).is_ok() {
            queued += 1;
        }
        assert!(queued > 0);
        let stopping = scope.spawn(|| {
            let at = Instant::now();
            svc.shutdown();
            (at.elapsed(), svc.statuses())
        });
        std::thread::sleep(Duration::from_millis(100));
        hold.send(()).unwrap();
        let (took, statuses) = stopping.join().unwrap();
        assert!(took < Duration::from_secs(3), "{took:?}");
        assert!(statuses.is_empty(), "sealed before shutdown returned");
    });
}

#[test]
fn a_delete_queued_before_quitting_still_runs() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 10, 0, 20);
    std::thread::sleep(Duration::from_millis(300));
    let (affected, _) = rig.delete(PROJECT, &first.track, None).unwrap();
    let (hold, release) = mpsc::channel::<()>();
    let (entered, busy) = mpsc::channel();
    let svc = &rig.svc;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            svc.call(move |_| {
                entered.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
        });
        busy.recv_timeout(Duration::from_secs(5)).unwrap();
        let deleting = scope.spawn(|| rig.delete(PROJECT, &first.track, Some(affected.version)));
        std::thread::sleep(Duration::from_millis(50));
        let stopping = scope.spawn(|| svc.shutdown());
        std::thread::sleep(Duration::from_millis(100));
        hold.send(()).unwrap();
        stopping.join().unwrap();
        let (_, done) = deleting.join().unwrap().unwrap();
        assert!(done, "the confirmed delete ran before the seal");
    });
    let media = store::media_dir(&rig.root.join("records"), PROJECT).unwrap();
    let store = Store::open_as(&media, KEY, PROJECT, SERVICE).unwrap();
    assert!(
        store.tracks_for_work(SESSION).unwrap().is_empty(),
        "nothing of the deleted window was written by the seal"
    );
}

#[test]
fn shutdown_does_not_wait_for_a_writer_that_is_gone() {
    let rig = rig();
    let _ = rig.svc.call::<()>(|_| panic!("the writer fails"));
    let at = Instant::now();
    while !lock(&rig.svc.thread)
        .as_ref()
        .is_some_and(|t| t.is_finished())
    {
        assert!(at.elapsed() < Duration::from_secs(2), "the writer exited");
        std::thread::sleep(Duration::from_millis(10));
    }
    let at = Instant::now();
    rig.svc.shutdown();
    assert!(at.elapsed() < Duration::from_secs(1), "{:?}", at.elapsed());
    assert!(lock(&rig.svc.thread).is_none());
}

#[test]
fn a_busy_media_thread_does_not_hold_up_optional_reads() {
    let rig = rig();
    let (hold, release) = mpsc::channel::<()>();
    let (entered, busy) = mpsc::channel();
    let svc = &rig.svc;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            svc.call(move |_| {
                entered.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
        });
        busy.recv_timeout(Duration::from_secs(5)).unwrap();
        let at = Instant::now();
        assert_eq!(
            svc.call_timeout(Duration::from_millis(100), |_| Ok(1))
                .unwrap_err(),
            "busy"
        );
        assert!(at.elapsed() < Duration::from_secs(1));
        hold.send(()).unwrap();
    });
    assert_eq!(
        rig.svc
            .call_timeout(Duration::from_secs(2), |_| Ok(2))
            .unwrap(),
        2
    );
}

#[test]
fn result_frames_are_bounded_and_keep_span_ends() {
    let span = |output_start: u32, output_end: u32, start: i64| store::EditSpan {
        output_start,
        output_end,
        lane: 0,
        track: 1,
        segment: None,
        source: Span {
            start,
            end: start + 1_000_000,
        },
    };
    // A short result keeps every frame.
    assert_eq!(sampled_frames(&[span(0, 30, 0)], PAGE_FRAMES).len(), 30);
    // An hour at 30 fps is thinned, and both spans keep their ends.
    let spans = [span(0, 54_000, 0), span(54_000, 108_000, 9_000_000)];
    let frames = sampled_frames(&spans, PAGE_FRAMES);
    assert!(frames.len() <= PAGE_FRAMES as usize + spans.len());
    for s in &spans {
        assert!(
            frames
                .iter()
                .any(|f| f.0 == s.output_start && f.1 == s.source.start)
        );
        assert!(frames.iter().any(|f| f.0 == s.output_end - 1));
    }
    assert!(frames.windows(2).all(|w| w[0].0 < w[1].0));
}

#[test]
fn result_frames_stay_bounded_with_many_short_spans() {
    // An hour at 30 fps whose length is not a whole number of frames: the
    // plan breaks into spans of about three frames.
    let span = |lane: u32, i: u32| store::EditSpan {
        output_start: i * 3,
        output_end: i * 3 + 3,
        lane,
        track: i64::from(lane) + 1,
        segment: None,
        source: Span {
            start: i64::from(i) * 200_001,
            end: i64::from(i) * 200_001 + 200_000,
        },
    };
    let spans: Vec<_> = (0..36_001).map(|i| span(0, i)).collect();
    let frames = sampled_frames(&spans, PAGE_FRAMES);
    assert!(frames.len() <= PAGE_FRAMES as usize + 1, "{}", frames.len());
    assert!(frames.len() >= PAGE_FRAMES as usize / 2, "{}", frames.len());
    assert_eq!(frames[0].0, 0);
    assert_eq!(frames.last().unwrap().0, 36_001 * 3 - 1, "the final frame");
    assert!(frames.windows(2).all(|w| w[0].0 < w[1].0));
    // Four cells of the split layout share one page too.
    let split: Vec<_> = (0..36_001)
        .flat_map(|i| (0..4).map(move |lane| span(lane, i)))
        .collect();
    assert!(sampled_frames(&split, PAGE_FRAMES).len() <= PAGE_FRAMES as usize + 1);
}

#[test]
fn result_frames_stay_bounded_over_many_renders_on_one_page() {
    let span = |i: u32| store::EditSpan {
        output_start: i * 3,
        output_end: i * 3 + 3,
        lane: 0,
        track: 1,
        segment: None,
        source: Span {
            start: i64::from(i) * 200_001,
            end: i64::from(i) * 200_001 + 200_000,
        },
    };
    let spans: Vec<_> = (0..36_001).map(span).collect();
    assert_eq!(render_budget(0), PAGE_FRAMES);
    assert_eq!(render_budget(4), PAGE_FRAMES);
    for ready in [1, 5, 40, 20_000] {
        let budget = render_budget(ready);
        assert!(budget >= 1);
        let each = sampled_frames(&spans, budget).len();
        assert!(each as u64 <= budget + 1, "{ready}: {each}");
        // Every render still shows something, and the page stays bounded.
        assert!(each >= 1);
        let page = ready as u64 * each as u64;
        assert!(
            page <= PAGE_RENDER_FRAMES + 2 * ready as u64,
            "{ready}: {page}"
        );
    }
}

#[test]
fn rfc3339_times_parse_to_utc_ms() {
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        rfc3339_ms("2026-12-19T09:30:12.345+09:00"),
        Some(1_797_640_212_345)
    );
    assert_eq!(
        rfc3339_ms("2026-12-19T00:30:12.3456789Z"),
        Some(1_797_640_212_345)
    );
    assert_eq!(rfc3339_ms("2026-12-19"), None);
    assert_eq!(rfc3339_ms("2026-13-19T00:00:00Z"), None);
}

#[test]
fn media_ids_carry_their_project_and_kind() {
    let track = id(PROJECT, 't', 12);
    assert_eq!(parse_id(&track, 't').unwrap(), (PROJECT.to_owned(), 12));
    assert!(parse_id(&track, 'r').is_err());
    assert!(parse_id("x:t1", 't').is_err());
    assert!(parse_id("/etc:t1", 't').is_err());
}

#[cfg(not(all(any(windows, target_os = "macos"), feature = "screen-recording")))]
#[test]
fn a_build_without_window_recording_starts_no_thread() {
    let dir = tempfile::tempdir().unwrap();
    let svc = launch(&dir.path().join("records")).unwrap();
    assert!(!svc.running());
    assert!(svc.link().is_none());
    assert!(!svc.support().available);
    assert!(!dir.path().join("media").exists());
}

/// On macOS 15.2 and later a screen-recording build offers recording and
/// runs the media thread; earlier systems get the inert answer.
#[cfg(all(target_os = "macos", feature = "screen-recording"))]
#[test]
fn a_screen_recording_build_offers_recording_from_macos_15_2() {
    let dir = tempfile::tempdir().unwrap();
    let svc = launch(&dir.path().join("records")).unwrap();
    let support = svc.support();
    assert!(support.built);
    let version = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .unwrap();
    let version = String::from_utf8_lossy(&version.stdout);
    let mut parts = version.trim().split('.').map(|p| p.parse::<u32>().unwrap());
    let recent = (parts.next().unwrap(), parts.next().unwrap_or(0)) >= (15, 2);
    assert_eq!(platform_supported(), recent, "{version}");
    assert_eq!(support.available, recent);
    assert_eq!(svc.running(), platform_supported());
    if !support.available {
        assert_eq!(support.reason, Some("unsupported"));
    }
    // Nothing is created before a project records.
    assert!(!dir.path().join("media").exists());
    svc.shutdown();
}

/// An engine that draws nothing and gives each frame 256 KiB, so even a
/// short result spans several store chunks.
use super::super::render::SampleSource;

struct Blank;

impl super::super::render::Engine for Blank {
    fn open_lane(&mut self, _: usize, _: &[u8]) -> std::result::Result<(), String> {
        Ok(())
    }
    fn decode(&mut self, _: usize, _: &EncodedSample, _: bool) -> std::result::Result<(), String> {
        Ok(())
    }
    fn frame(
        &mut self,
        pts_us: Us,
        duration_us: Us,
        _: &[super::super::render::Layer],
        out: &mut dyn FnMut(EncodedSample) -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        out(EncodedSample {
            pts_us,
            duration_us,
            key: pts_us == 0,
            data: vec![7; 256 << 10],
        })
    }
    fn finish(
        &mut self,
        _: &mut dyn FnMut(EncodedSample) -> std::result::Result<(), String>,
    ) -> std::result::Result<Vec<u8>, String> {
        Ok(vec![0xAC])
    }
}

struct Shown;

impl super::super::render::Probe for Shown {
    fn open(&mut self, _: &[u8]) -> std::result::Result<(), String> {
        Ok(())
    }
    fn decode(&mut self, _: &EncodedSample, show: bool) -> std::result::Result<bool, String> {
        Ok(show)
    }
}

/// The worker seals the result into the store as it renders; the media
/// thread only commits it. The result is readable and no temporary or
/// uncommitted file stays.
#[test]
fn a_rendered_timelapse_is_written_by_the_worker_and_committed() {
    let rig = rig_with(Some(Renderer {
        engine: |_| Ok(Box::new(Blank)),
        probe: || Box::new(Shown),
    }));
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 40, 0, 30);
    // The fake delivers 290 ms of future frames in one burst. Closing admission
    // before that interval elapses intentionally cuts off its tail.
    std::thread::sleep(Duration::from_millis(300));
    // Also wait for the asynchronous writer under load.
    let ready = |s: &MediaStatus| s.tracks.iter().any(|t| t.frames >= 4);
    assert!(ready(&rig.wait_for(Duration::from_secs(20), ready)));
    rig.svc.link().unwrap().block(PROJECT, GapReason::Paused);
    let status = rig.wait_for(Duration::from_secs(30), |s| {
        s.render
            .as_ref()
            .is_some_and(|r| matches!(r.state, "ready" | "failed"))
    });
    let render = status.render.unwrap();
    assert_eq!((render.state, render.reason), ("ready", None));
    let page = rig.page(vec![]);
    assert!(page.markers.is_empty());
    assert!(
        page.renders
            .iter()
            .any(|r| r.job == render.job && r.version.is_some())
    );
    assert!(
        rig.svc
            .call(|m| m.renders(PROJECT, "another-work"))
            .unwrap()
            .is_empty()
    );
    let job = parse_id(&render.job, 'j').unwrap().1;
    let (len, blobs, dir) = rig
        .svc
        .call(move |m| {
            let store = m.existing(PROJECT)?;
            let output = store.job(job)?.ok_or("job")?.output.ok_or("output")?;
            let source =
                jobs::ResultSource::stored(store.reader()?, output).map_err(|_| "damaged")?;
            let planned = store.spans(job)?.iter().map(|s| s.output_end).max();
            let frames = source
                .runs(
                    jobs::RESULT,
                    Span {
                        start: 0,
                        end: Us::MAX,
                    },
                )
                .map_err(|_| "damaged")?[0]
                .samples
                .len();
            let segments: i64 = store
                .db
                .query_row("SELECT COUNT(*) FROM media_segment", [], |r| r.get(0))
                .map_err(store::db)?;
            assert_eq!(Some(frames as u32), planned);
            Ok((frames, segments as usize + 1, store.dir.clone()))
        })
        .unwrap();
    assert!(len >= 4, "{len} frames");
    let count = |ext: &str| {
        std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == ext)
            })
            .count()
    };
    assert_eq!(count("blob"), blobs);
    assert_eq!(count("part"), 0);
}

#[cfg(all(windows, feature = "screen-recording"))]
#[test]
fn windows_support_matches_the_native_probe_without_opening_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let records = dir.path().join("records");
    let svc = launch(&records).unwrap();
    assert_eq!(svc.support().available, platform_supported());
    assert_eq!(svc.running(), svc.support().available);
    assert!(!records.exists());
    svc.shutdown();
}

#[test]
fn emergency_stop_invalidates_a_pick_even_if_the_session_check_runs_later() {
    let rig = rig();
    let token = rig.pick(SESSION);
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    let picked = rig.fake.pick(&[]).unwrap();
    let db = rig.db();
    rig.svc.stop_all();
    assert_eq!(
        rig.svc
            .call(move |m| m.register(picked, PROJECT.into(), SESSION.into(), 3, db, epoch))
            .err(),
        Some("stale")
    );
    let copy = token.clone();
    assert_eq!(
        rig.svc.call(move |m| m.peek(&copy, PROJECT)).err(),
        Some("stale")
    );
    assert_eq!(rig.start(token, "late").err(), Some("stale"));
    assert!(rig.status().tracks.is_empty());
}

#[test]
#[ignore = "isolated 100k marker page measurement"]
fn first_page_of_a_hundred_thousand_markers() {
    let rig = rig();
    rig.start(rig.pick(SESSION), "r").unwrap();
    rig.svc.call(|m|{
        let store=m.existing(PROJECT)?;
        store.upsert_marker(MarkerWrite {
            work: SESSION, row: 1, run: None, observed_us: None,
            committed_at_ms: 1, source: MarkerSource::LocalSnapshot, basis: "manual",
        })?;
        store.db.execute_batch("WITH RECURSIVE rows(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM rows WHERE n<100000)
            INSERT INTO work_marker(work,row,committed_at,source,basis)
            SELECT work,n,n,source,basis FROM work_marker CROSS JOIN rows WHERE row=1;").unwrap();
        Ok(())
    }).unwrap();
    let mut times = Vec::new();
    for _ in 0..20 {
        let rows = (1..=100_000)
            .rev()
            .map(|row| RowInfo {
                row,
                source: MarkerSource::LocalSnapshot,
                at: Some(row),
            })
            .collect();
        let start = Instant::now();
        let page = rig.page(rows);
        times.push(start.elapsed().as_millis());
        assert_eq!(page.markers.len(), PAGE_LIMIT);
        assert_eq!(page.markers[0].row, 1);
        assert_eq!(page.next, Some(PAGE_LIMIT.to_string()));
    }
    times.sort_unstable();
    eprintln!("marker page p95={}ms, samples={times:?}", times[18]);
}

#[test]
fn stopping_during_signal_loss_seals_the_trailing_gap() {
    let rig = rig();
    let first = rig.start(rig.pick(SESSION), "r1").unwrap();
    rig.frames(generation(&first), 40, 0, 5);
    rig.wait(|s| s.tracks.first().is_some_and(|t| t.frames > 0));
    rig.svc
        .call(|m| {
            let handle = m.runs[PROJECT].tracks[0].handle.as_ref().unwrap();
            handle.stream().event(capture::kind::SIGNAL_LOST, 0, 0);
            Ok(())
        })
        .unwrap();
    assert_eq!(rig.status().tracks[0].state, "gap");
    std::thread::sleep(Duration::from_millis(40));
    rig.svc
        .call(move |m| m.stop(PROJECT, &first.run, None))
        .unwrap();
    let page = rig.page(vec![]);
    let gap = page.tracks[0].gaps.last().unwrap();
    assert_eq!(gap.reason, GapReason::Signal);
    assert!(gap.start < gap.end);
}

#[test]
fn a_slightly_early_still_after_a_timer_flush_keeps_the_whole_next_segment() {
    check_still_rotation(true);
}

#[test]
fn smart_rotation_uses_the_next_keyframe_without_a_black_interval() {
    check_still_rotation(false);
}

fn check_still_rotation(timer: bool) {
    let rig = rig();
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    let token = rig.pick(SESSION);
    let start = Start {
        project: PROJECT.into(),
        session: SESSION.into(),
        token,
        consent: CONSENT,
        mode: Mode::Smart,
        interval: None,
        masks: vec![],
        auto: AutoTimelapse {
            enabled: false,
            seconds: 10,
        },
        request: "early-still".into(),
    };
    let track = rig
        .svc
        .call(move |m| m.start(start, epoch))
        .unwrap()
        .generation;
    // Model a delayed delivery. Both timestamps precede the writer's wall clock.
    let first = rig
        .svc
        .call(|m| Ok(m.runs[PROJECT].clock.now_us()))
        .unwrap();
    let spacing = if timer { 249_500 } else { 500_000 };
    std::thread::sleep(Duration::from_millis(if timer { 270 } else { 530 }));
    rig.svc
        .call(move |m| {
            m.event(Event::Segment {
                track,
                format: capture::Format {
                    avcc: vec![1],
                    width: 640,
                    height: 360,
                    hardware: false,
                },
            });
            let frame = |pts_us| Event::Sample {
                track,
                change: 1.0,
                sample: EncodedSample {
                    pts_us,
                    duration_us: 250_000,
                    key: true,
                    data: vec![1],
                },
            };
            m.event(frame(first));
            if timer {
                m.flush(PROJECT, 0, None);
            } else {
                // An active window produces another keyframe just before the timer.
                let writer = &mut m.runs.get_mut(PROJECT).unwrap().tracks[0];
                writer.buffer.as_mut().unwrap().opened -= Duration::from_secs(9);
            }
            m.event(frame(first + spacing));
            m.event(frame(first + spacing + 250_000));
            m.flush(PROJECT, 0, None);
            let id = m.runs[PROJECT].tracks[0].id;
            let store = m.existing(PROJECT)?;
            let segments = store.segments_in(
                id,
                Span {
                    start: 0,
                    end: Us::MAX,
                },
            )?;
            assert_eq!(segments.len(), 2, "gaps: {:?}", store.gaps_for_track(id)?);
            assert!(segments[0].span.end <= segments[1].span.start);
            assert_eq!(segments[1].span.start, first + spacing);
            if !timer {
                assert_eq!(segments[0].span.end, segments[1].span.start);
            }
            assert_eq!(
                store
                    .read_samples(segments[1].id, segments[1].span)?
                    .samples
                    .len(),
                2
            );
            assert!(store.gaps_for_track(id)?.is_empty());
            Ok(())
        })
        .unwrap();
}

#[test]
fn product_names_are_local_to_the_chosen_tracks_even_after_stop() {
    let rig = rig();
    let named = |label: &str| {
        let mut choice = rig.fake.pick(&[]).unwrap();
        choice.app = Some(label.into());
        let (db, epoch) = (rig.db(), rig.svc.link().unwrap().epoch(PROJECT));
        rig.svc
            .call(move |m| m.register(choice, PROJECT.into(), SESSION.into(), 3, db, epoch))
            .unwrap()
    };
    let pick = named("  Codex  ");
    assert_eq!(pick.name.app_display_name.as_deref(), Some("Codex"));
    assert_eq!(pick.name.app_index, None);
    let first = rig.start(pick.token, "a").unwrap();
    for label in ["그림판", "Codex", "https://secret.example/doc"] {
        let next = named(label);
        let run = first.run.clone();
        let epoch = rig.svc.link().unwrap().epoch(PROJECT);
        rig.svc
            .call(move |m| m.add(PROJECT, &run, &next.token, Vec::new(), label.into(), epoch))
            .unwrap();
    }
    let status = rig.status();
    assert_eq!(status.tracks.len(), 4);
    assert_eq!(status.tracks[0].name.app_index, Some(1));
    assert_eq!(
        status.tracks[1].name.app_display_name.as_deref(),
        Some("그림판")
    );
    assert_eq!(status.tracks[2].name.app_index, Some(2));
    assert_eq!(status.tracks[3].name.app_display_name, None);
    let json = serde_json::to_value(&status.tracks).unwrap();
    assert_eq!(json[0]["appDisplayName"], "Codex");
    assert_eq!(json[3]["ordinal"], 4);
    assert!(!json.to_string().contains("secret"));
    rig.svc
        .call(move |m| m.stop(PROJECT, &first.run, Some(&first.track)))
        .unwrap();
    assert_eq!(named("Codex").name.app_index, Some(3));
    let page = rig.page(vec![]);
    assert!(page.markers.is_empty());
    assert_eq!(page.tracks[2].name.app_index, Some(2));
    rig.svc
        .call(|m| {
            m.names.clear();
            Ok(())
        })
        .unwrap();
    let reopened = rig.page(vec![]);
    assert!(
        reopened
            .tracks
            .iter()
            .all(|t| t.name.app_display_name.is_none())
    );
    assert_eq!(reopened.tracks[2].name.ordinal, 3);
}

#[test]
fn unsafe_or_missing_products_do_not_become_window_labels() {
    for bad in [
        "",
        " ",
        "app\u{202e}name",
        "a\nb",
        "visit.example",
        "a@example.test",
        "/Users/me/image.psd",
        "C:\\private",
        "Window 1",
        "창 2",
        &"가".repeat(81),
    ] {
        assert!(display_name(bad.into()).is_none());
    }
}

#[test]
fn numbered_products_and_duplicate_windows_stay_distinct() {
    let mut names = SessionNames {
        project: PROJECT.into(),
        session: SESSION.into(),
        tracks: BTreeMap::new(),
    };
    for (id, product) in ["Studio", "Studio 1", "Studio", "Studio 2"]
        .into_iter()
        .enumerate()
    {
        names.add(id as i64, Some(product.into()));
    }
    let listed = names
        .tracks
        .values()
        .map(|n| {
            format!(
                "{} {}",
                n.app_display_name.as_ref().unwrap(),
                n.app_index.unwrap()
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(listed, ["Studio 1", "Studio 1 1", "Studio 2", "Studio 2 1"]);
}

fn start_window(rig: &Rig, video: bool) -> Started {
    let token = rig.pick("");
    let start = Start {
        project: PROJECT.into(),
        session: SESSION.into(),
        token,
        consent: CONSENT,
        mode: Mode::Normal,
        interval: None,
        masks: vec![],
        auto: AutoTimelapse::default(),
        request: "image".into(),
    };
    let epoch = rig.svc.link().unwrap().epoch(PROJECT);
    rig.svc
        .call(move |m| {
            let prep = Preparation {
                owner: "owner".into(),
                request: start.request.clone(),
                options: crate::runtime::RecordingOptions {
                    apps: false,
                    other: false,
                    files: false,
                    images: true,
                    video,
                    mode: "normal".into(),
                    seconds: 2,
                },
            };
            m.prepare(&start.token, prep.clone())?;
            assert_eq!(m.prepared(&start.token, PROJECT).err(), Some("stale"));
            let mut other = prep.clone();
            other.owner = "other".into();
            assert_eq!(m.arm(&start.token, PROJECT, "", 3, other), Err("stale"));
            m.arm(&start.token, PROJECT, "", 3, prep.clone())?;
            assert_eq!(m.arm(&start.token, PROJECT, "", 3, prep), Err("stale"));
            m.start_outputs(start, epoch, true, video)
        })
        .unwrap()
}

#[test]
fn window_images_save_without_a_file_or_video_and_survive_restart() {
    let rig = rig();
    let started = start_window(&rig, false);
    let window = rig.fake.window(started.generation);
    window.lock().unwrap().frame(0, 10, 0);
    let baseline = rig.wait(|s| s.tracks[0].state == "recording");
    assert!(baseline.images && !baseline.video && !baseline.auto_timelapse.enabled);
    assert_eq!(baseline.image_count, 0);
    assert_eq!(window.lock().unwrap().first_frames, 1);
    window.lock().unwrap().frame(250_000, 100, 0);
    window.lock().unwrap().frame(16_000_000, 100, 0);
    let changed = rig.wait(|s| s.image_count == 1);
    assert_eq!(changed.image_count, 1);
    assert_eq!(changed.tracks[0].frames, 0);
    rig.svc
        .call(move |m| m.stop(PROJECT, &started.run, None))
        .unwrap();
    assert!(rig.page(vec![]).tracks.is_empty());
    assert!(rig.status().renders.is_empty());
    rig.svc.shutdown();
    let dir = store::media_dir(&rig.root.join("records"), PROJECT).unwrap();
    let mut store = Store::open_as(&dir, KEY, PROJECT, SERVICE).unwrap();
    for table in [
        "media_segment",
        "media_run",
        "media_track",
        "media_output",
        "edit_job",
    ] {
        assert_eq!(
            store
                .db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    assert!(store.images(Some("other")).unwrap().is_empty());
    let images = store.images(Some(SESSION)).unwrap();
    assert_eq!(images.len(), 1);
    let png = store.image(&images[0].id, None).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    assert_eq!(store.used_bytes().unwrap(), images[0].bytes);
    store.delete_image(&images[0].id, Some(SESSION)).unwrap();
    drop(store);
    let store = Store::open_as(&dir, KEY, PROJECT, SERVICE).unwrap();
    assert!(store.images(None).unwrap().is_empty());
}

#[test]
fn window_images_and_video_share_one_track() {
    let rig = rig();
    let started = start_window(&rig, true);
    let window = rig.fake.window(started.generation);
    for (at, c) in [(0, 10), (250_000, 100), (16_000_000, 100)] {
        window.lock().unwrap().frame(at, c, 0);
    }
    let status = rig.wait(|s| s.image_count == 1 && s.tracks[0].frames > 0);
    assert!(status.video && status.images);
    assert_eq!(status.tracks.len(), 1);
    assert_eq!(status.image_count, 1);
    assert!(status.tracks[0].frames > 0);
    rig.svc.stop_all();
    rig.svc.shutdown();
}

#[test]
fn window_images_emergency_stop_invalidates_a_prepared_window() {
    let rig = rig();
    let token = rig.pick("");
    rig.svc.stop_all();
    assert_eq!(rig.svc.call(move |m| m.peek(&token, PROJECT)), Err("stale"));
    assert!(rig.status().tracks.is_empty());
}

#[test]
fn window_images_low_space_stops_only_the_image_output() {
    let rig = rig();
    let started = start_window(&rig, true);
    rig.svc
        .call(|m| {
            m.existing(PROJECT)?.set_probe(Box::new(|_| Some(1)));
            Ok(())
        })
        .unwrap();
    let window = rig.fake.window(started.generation);
    for (at, c) in [(0, 10), (250_000, 100), (16_000_000, 100)] {
        window.lock().unwrap().frame(at, c, 0);
    }
    let status = rig.wait(|s| s.image_error.is_some());
    assert_eq!(status.image_error, Some(GapReason::Space));
    assert!(status.video && !status.images);
    assert_eq!(status.image_count, 0);
    assert!(rig.gate(PROJECT, 0).is_open());
    rig.svc
        .call(|m| {
            m.existing(PROJECT)?.set_probe(Box::new(|_| None));
            Ok(())
        })
        .unwrap();
    window.lock().unwrap().frame(17_000_000, 130, 1);
    let later = rig.wait(|s| s.tracks[0].frames > status.tracks[0].frames);
    assert!(later.tracks[0].frames > status.tracks[0].frames);
    rig.svc.shutdown();
}

#[test]
fn window_images_can_stop_either_output_without_restarting_the_other() {
    use crate::media::commands::Output;
    for stop in [Output::Images, Output::Video] {
        let rig = rig();
        let started = start_window(&rig, true);
        let window = rig.fake.window(started.generation);
        window.lock().unwrap().frame(0, 10, 0);
        let status = rig.wait(|s| s.tracks[0].frames > 0);
        assert!(status.images && status.video);
        rig.svc
            .call(move |m| m.stop_output(PROJECT, &started.run, &started.track, stop))
            .unwrap();
        window.lock().unwrap().frame(250_000, 100, 0);
        window.lock().unwrap().frame(16_000_000, 100, 0);
        let video = matches!(stop, Output::Images);
        let after = rig.wait(|s| {
            if video {
                s.tracks[0].frames > status.tracks[0].frames
            } else {
                s.image_count == 1
            }
        });
        assert_eq!(after.video, video);
        assert_eq!(after.images, !video);
        assert_eq!(after.image_count, u64::from(!video));
        assert!(after.add_images && after.add_video);
        assert_eq!(after.tracks[0].frames > status.tracks[0].frames, video);
        assert_eq!(window.lock().unwrap().first_frames, 1);
        assert!(rig.gate(PROJECT, 0).is_open());
        rig.svc.shutdown();
    }
}
