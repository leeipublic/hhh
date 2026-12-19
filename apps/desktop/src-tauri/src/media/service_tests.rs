//! The media thread with the scripted capture service and a temporary
//! store: no screen access.

use super::*;
use crate::media::capture::fake::Fake;
use crate::media::store::RunState;

const PROJECT: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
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
        let picked = self.fake.pick(&[]).unwrap();
        let (db, session) = (self.db(), session.to_owned());
        self.svc
            .call(move |m| m.register(picked, PROJECT.into(), session, 3, db))
            .unwrap()
            .token
    }

    fn start(&self, token: String, request: &str) -> Result<Started> {
        let start = Start {
            project: PROJECT.into(),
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
        let epoch = self.svc.link().unwrap().epoch(PROJECT);
        self.svc.call(move |m| m.start(start, epoch))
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
        let until = Instant::now() + Duration::from_secs(5);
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
    assert_eq!(status.tracks[0].alias, "창 1");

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
    let svc = &rig.svc;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            svc.call(move |_| {
                let _ = release.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
            .unwrap()
        });
        std::thread::sleep(Duration::from_millis(50));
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
    assert_eq!(sampled_frames(&[span(0, 30, 0)]).len(), 30);
    // An hour at 30 fps is thinned, and both spans keep their ends.
    let spans = [span(0, 54_000, 0), span(54_000, 108_000, 9_000_000)];
    let frames = sampled_frames(&spans);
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

#[cfg(not(all(target_os = "macos", feature = "screen-recording")))]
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
    assert_eq!(macos_supported(), recent, "{version}");
    assert_eq!(support.available, recent);
    assert_eq!(svc.running(), macos_supported());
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
    std::thread::sleep(Duration::from_millis(300));
    rig.svc.link().unwrap().block(PROJECT, GapReason::Paused);
    let status = rig.wait(|s| {
        s.render
            .as_ref()
            .is_some_and(|r| matches!(r.state, "ready" | "failed"))
    });
    let render = status.render.unwrap();
    assert_eq!((render.state, render.reason), ("ready", None));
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
