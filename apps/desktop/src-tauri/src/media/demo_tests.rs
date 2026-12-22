//! The first end-to-end demo on real windows, behind `HHH_SCREEN_TEST=1`.
//!
//! Two windows of one helper app are recorded in one run; a save lands
//! while both record; an unselected magenta window covers them for a few
//! seconds; one selected window closes. Then the run stops, the automatic
//! timelapse renders, both windows are compared at the save, the result
//! plays, is exported and is deleted. Only the picker click is skipped: the
//! windows are handed over with the test-only token, and everything after
//! runs through the service, store, renderer, player and export code the
//! app uses.

use super::capture::Picked;
use super::clock::{Span, Us};
use super::commands::{AutoTimelapse, Mode, Page};
use super::hub::{Hub, Saved};
use super::jobs::{self, Resolved, ResultSource, Shown, TrackSource};
use super::native_capture::Mac;
use super::native_capture::tests::{App, Win, token};
use super::native_render::{Decoder, NativeSurface, inspect_mp4};
use super::player::Player;
use super::render::SampleSource;
use super::run::GapReason;
use super::service::{
    CONSENT, DeleteRequest, PageRequest, RowInfo, Service, Setup, Start, native_renderer, parse_id,
};
use super::store::Store;
use super::timeline::MarkerSource;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROJECT: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SESSION: &str = "session-demo";
const KEY: [u8; 32] = [7; 32];
const SERVICE: &str = "hhh.test.project.v1";
const ROW: i64 = 41;
const SECONDS: u32 = 10;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn track_id(id: &str) -> i64 {
    parse_id(id, 't').unwrap().1
}

/// BGRA pixel classes. The unselected window is pure magenta; the two
/// selected ones are a strong red and a dark teal page with black text.
fn magenta(p: [u8; 4]) -> bool {
    let [b, g, r, _] = p.map(i32::from);
    r > 170 && b > 170 && r - g > 100 && b - g > 100
}

fn red(p: [u8; 4]) -> bool {
    let [b, g, r, _] = p.map(i32::from);
    r > 150 && b < 140 && r - b > 80 && r - g > 30
}

fn teal(p: [u8; 4]) -> bool {
    let [b, g, r, _] = p.map(i32::from);
    r < 100 && g.max(b) > 50 && g.max(b) - r > 30
}

/// Pixel counts over a 24×16 grid of the decoder's current picture.
#[derive(Debug, Default, Clone, Copy)]
struct Census {
    magenta: u32,
    red: u32,
    teal: u32,
    points: u32,
}

impl Census {
    fn of(dec: &Decoder, width: u32, height: u32) -> Self {
        let mut census = Self::default();
        for gy in 0..16 {
            for gx in 0..24 {
                let x = (gx * 2 + 1) * width / 48;
                let y = (gy * 2 + 1) * height / 32;
                let Some(p) = dec.pixel(x, y) else { continue };
                census.points += 1;
                census.magenta += u32::from(magenta(p));
                census.red += u32::from(red(p));
                census.teal += u32::from(teal(p));
            }
        }
        census
    }

    fn add(&mut self, other: Self) {
        self.magenta += other.magenta;
        self.red += other.red;
        self.teal += other.teal;
        self.points += other.points;
    }
}

/// Decodes every sample of a stored window track. Returns the census of
/// all frames and of the frames inside `during` (run axis), with counts.
fn scan_track(reader: &Store, id: i64, during: Span) -> (Census, Census, u32, u32) {
    let source = TrackSource::new(reader.reader().unwrap(), vec![(id as u64, 0)]).unwrap();
    let info = source.tracks().remove(0);
    let (mut all, mut inside, mut frames, mut frames_inside) =
        (Census::default(), Census::default(), 0, 0);
    for run in source.runs(id as u64, info.span).unwrap() {
        let (width, height) =
            super::render::avcc_size(&run.avcc).unwrap_or((info.width, info.height));
        let mut dec = Decoder::new(&run.avcc).unwrap();
        for sample in &run.samples {
            dec.decode(sample, true).unwrap();
            assert!(dec.wait().unwrap(), "every window frame decodes");
            let census = Census::of(&dec, width, height);
            all.add(census);
            frames += 1;
            if during.contains(sample.pts_us) {
                inside.add(census);
                frames_inside += 1;
            }
        }
    }
    (all, inside, frames, frames_inside)
}

/// The picture a window showed at `at` on its run axis, as a seek shows it.
fn picture_at(reader: &Store, id: i64, at: Us) -> Census {
    let source = TrackSource::new(reader.reader().unwrap(), vec![(id as u64, 0)]).unwrap();
    let info = source.tracks().remove(0);
    let runs = source
        .runs(
            id as u64,
            Span {
                start: at,
                end: at + 1,
            },
        )
        .unwrap();
    let run = runs.last().expect("footage at the save");
    let (width, height) = super::render::avcc_size(&run.avcc).unwrap_or((info.width, info.height));
    let mut dec = Decoder::new(&run.avcc).unwrap();
    for sample in &run.samples {
        dec.decode(sample, true).unwrap();
    }
    assert!(dec.wait().unwrap(), "a picture at the save");
    Census::of(&dec, width, height)
}

fn origin(reader: &Store, id: i64) -> i64 {
    match jobs::resolve(reader, &Shown::Track(id)).unwrap() {
        Resolved::Track { origin_ms, .. } => origin_ms,
        Resolved::Result { .. } => unreachable!(),
    }
}

struct Demo {
    svc: Service,
    db: PathBuf,
}

impl Demo {
    fn page(&self) -> Page {
        let db = self.db.clone();
        self.svc
            .call(move |m| {
                m.page(PageRequest {
                    project: PROJECT.into(),
                    session: SESSION.into(),
                    db,
                    rows: vec![RowInfo {
                        row: ROW,
                        source: MarkerSource::LocalSnapshot,
                        at: None,
                    }],
                    from: None,
                    to: None,
                    cursor: None,
                    limit: None,
                })
            })
            .unwrap()
    }

    fn status(&self) -> super::commands::MediaStatus {
        self.svc.call(|m| Ok(m.status(PROJECT))).unwrap()
    }

    fn wait<T>(&self, limit: Duration, what: impl Fn(&Self) -> Option<T>) -> Option<T> {
        let until = Instant::now() + limit;
        loop {
            if let Some(found) = what(self) {
                return Some(found);
            }
            if Instant::now() > until {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn register(&self, window: u32, alias: u32) -> String {
        let picked = Picked {
            token: token(window),
            alias,
        };
        let db = self.db.clone();
        let epoch = self.svc.link().unwrap().epoch(PROJECT);
        self.svc
            .call(move |m| m.register(picked, PROJECT.into(), SESSION.into(), 3, db, epoch))
            .unwrap()
            .token
    }
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
#[ignore = "captures real windows; set HHH_SCREEN_TEST=1 and run with --ignored"]
fn first_demo_end_to_end() {
    if std::env::var_os("HHH_SCREEN_TEST").is_none() {
        eprintln!("HHH_SCREEN_TEST is not set; skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let control = root.join("control");
    std::fs::create_dir(&control).unwrap();
    let svc = Service::launch(Setup {
        records: root.join("records"),
        open: Box::new(|dir, _, project| Store::open_as(dir, KEY, project, SERVICE)),
        capture: Some(Arc::new(Mac)),
        renderer: Some(native_renderer()),
        reason: None,
    })
    .unwrap();
    let demo = Demo {
        svc,
        db: root.join("history.sqlite"),
    };
    // The tracking thread's side: saves reach media through its hub.
    let mut hub = Hub::linked(demo.svc.link());

    // 1. Two windows of one app: a red page and a teal page.
    let app = App::spawn(
        60,
        &[
            Win {
                rect: [60, 120, 640, 400],
                rgb: [0.9, 0.0, 0.15],
                text: true,
            },
            Win {
                rect: [760, 120, 640, 400],
                rgb: [0.05, 0.0, 0.45],
                text: true,
            },
        ],
        &control,
    );
    let (red_window, teal_window) = (app.windows[0], app.windows[1]);
    std::thread::sleep(Duration::from_millis(500));

    // 2. One run, both windows, the automatic timelapse on.
    let first = demo.register(red_window, 1);
    let second = demo.register(teal_window, 2);
    let epoch = hub.epoch(PROJECT);
    let start = Start {
        project: PROJECT.into(),
        session: SESSION.into(),
        token: first,
        consent: CONSENT,
        mode: Mode::Smart,
        interval: None,
        masks: Vec::new(),
        auto: AutoTimelapse {
            enabled: true,
            seconds: SECONDS,
        },
        request: "demo-start".into(),
    };
    let red_started = demo.svc.call(move |m| m.start(start, epoch)).unwrap();
    let run = red_started.run.clone();
    let epoch = hub.epoch(PROJECT);
    let teal_started = {
        let run = run.clone();
        demo.svc
            .call(move |m| m.add(PROJECT, &run, &second, Vec::new(), "demo-add".into(), epoch))
            .unwrap()
    };
    let (red_track, teal_track) = (red_started.track.clone(), teal_started.track.clone());
    let recording = demo.wait(Duration::from_secs(5), |d| {
        let status = d.status();
        (status.tracks.len() == 2 && status.tracks.iter().all(|t| t.state == "recording"))
            .then_some(status)
    });
    assert!(recording.is_some(), "{:?}", demo.status());

    // 3. A save while both record, through the hub as the tracker sends it.
    std::thread::sleep(Duration::from_secs(2));
    let saved_ms = now_ms();
    hub.saved(Saved {
        project: PROJECT.into(),
        session: SESSION.into(),
        row: ROW,
        received: Some(Instant::now()),
        generation: Some(1),
        source: MarkerSource::LocalSnapshot,
    });
    std::thread::sleep(Duration::from_secs(1));

    // An unselected window of another app, pure magenta, over both.
    let magenta_from = now_ms();
    let cover = App::spawn(
        20,
        &[Win {
            rect: [300, 160, 900, 320],
            rgb: [1.0, 0.0, 1.0],
            text: false,
        }],
        &control.join("cover"),
    );
    std::thread::sleep(Duration::from_secs(3));
    drop(cover);
    let magenta_to = now_ms();
    std::thread::sleep(Duration::from_millis(500));

    // 4. Close the teal window; the red one goes on.
    let before_close = demo.status();
    let red_frames_at_close = before_close
        .tracks
        .iter()
        .find(|t| t.id == red_track)
        .unwrap()
        .frames;
    let closed_ms = now_ms();
    std::fs::write(control.join("close-1"), b"").unwrap();
    let closed = demo.wait(Duration::from_secs(5), |d| {
        let status = d.status();
        let teal = status.tracks.iter().find(|t| t.id == teal_track)?;
        (teal.state == "stopped").then(|| teal.clone())
    });
    let closed = closed.unwrap_or_else(|| panic!("the closed window ends: {:?}", demo.status()));
    let close_seen = now_ms() - closed_ms;
    assert_eq!(closed.reason, Some(GapReason::Target), "{closed:?}");
    std::thread::sleep(Duration::from_secs(4));
    let after_close = demo.status();
    let red_after = after_close
        .tracks
        .iter()
        .find(|t| t.id == red_track)
        .unwrap();
    assert_eq!(after_close.state, "recording");
    assert_eq!(red_after.state, "recording", "{red_after:?}");
    assert!(
        red_after.frames > red_frames_at_close,
        "the other window kept recording: {} then {}",
        red_frames_at_close,
        red_after.frames
    );
    let teal_after = after_close
        .tracks
        .iter()
        .find(|t| t.id == teal_track)
        .unwrap();
    assert_eq!(teal_after.frames, closed.frames, "nothing after the close");

    // 5. Stop the run as the stop button does.
    let stop_clock = Instant::now();
    let stopped = {
        let run = run.clone();
        demo.svc.call(move |m| m.stop(PROJECT, &run, None)).unwrap()
    };
    let stop_latency = stop_clock.elapsed();
    assert_eq!(stopped.state, "stopped");
    assert!(
        stop_latency < Duration::from_secs(2),
        "stop took {stop_latency:?}"
    );
    let off = demo.status();
    assert_eq!(off.state, "off", "{off:?}");
    assert!(off.tracks.is_empty());

    let render_clock = Instant::now();
    let page = demo.page();
    assert_eq!(page.renders.len(), 1, "the automatic timelapse was queued");
    assert_eq!(page.renders[0].layout, super::commands::Layout::Split);
    assert_eq!(page.renders[0].seconds, SECONDS);
    let ready = demo.wait(Duration::from_secs(60), |d| {
        let page = d.page();
        let render = page.renders.first()?;
        match render.state {
            "ready" => Some(Ok(page)),
            "failed" | "cancelled" => Some(Err(render.state)),
            _ => None,
        }
    });
    let render_time = render_clock.elapsed();
    let page = ready
        .expect("the timelapse is ready within 60 s")
        .expect("the timelapse renders");
    let render = &page.renders[0];
    let version = render
        .version
        .clone()
        .expect("a ready result names its version");
    assert!(!version.is_empty());
    let job = render.job.clone();

    // 6. The save: a marker with both windows at its moment.
    assert_eq!(page.markers.len(), 1, "{:?}", page.markers);
    let marker = &page.markers[0];
    assert_eq!(marker.row, ROW);
    assert!(
        (marker.at as i64 - saved_ms).abs() < 200,
        "the marker sits at the save: {} vs {saved_ms}",
        marker.at
    );
    let mut candidates = marker.candidates.clone();
    candidates.sort();
    let mut both = vec![red_track.clone(), teal_track.clone()];
    both.sort();
    assert_eq!(candidates, both, "the save names both windows");
    assert_eq!(page.tracks.len(), 2);
    for track in &page.tracks {
        assert!(
            track
                .spans
                .iter()
                .any(|s| s.start <= marker.at as i64 && (marker.at as i64) < s.end),
            "{} covers the save: {:?}",
            track.id,
            track.spans
        );
        // Nothing is kept after the stop.
        assert!(
            track
                .spans
                .iter()
                .all(|s| s.end <= stopped.stopped_at as i64 + 1),
            "{track:?} ends by {}",
            stopped.stopped_at
        );
    }
    let teal_page = page.tracks.iter().find(|t| t.id == teal_track).unwrap();
    let teal_end = teal_page.spans.iter().map(|s| s.end).max().unwrap();
    assert!(
        teal_end <= closed_ms + close_seen + 100 && teal_end >= closed_ms - 500,
        "the closed window's footage ends at its close: {teal_end} vs {closed_ms}"
    );
    let frames = render.frames.as_ref().unwrap();
    let shown: std::collections::BTreeSet<&str> = frames.iter().map(|f| f.track.as_str()).collect();
    assert!(
        shown.contains(red_track.as_str()) && shown.contains(teal_track.as_str()),
        "{shown:?}"
    );

    let (reader, output, name) = {
        let (job, version) = (job.clone(), version.clone());
        demo.svc.call(move |m| m.result(&job, &version)).unwrap()
    };
    let (red_id, teal_id) = (track_id(&red_track), track_id(&teal_track));
    let origin_ms = origin(&reader, red_id);
    assert_eq!(origin_ms, origin(&reader, teal_id), "one run, one axis");
    let at_save = (marker.at as i64 - origin_ms) * 1_000;
    // Compared side by side: each window's own picture at the save.
    let red_at_save = picture_at(&reader, red_id, at_save);
    let teal_at_save = picture_at(&reader, teal_id, at_save);
    assert!(
        red_at_save.red > red_at_save.points / 4 && red_at_save.teal == 0,
        "{red_at_save:?}"
    );
    assert!(
        teal_at_save.teal > teal_at_save.points / 4 && teal_at_save.red == 0,
        "{teal_at_save:?}"
    );
    // And the player seeks both there, as the comparison view does.
    let mut player = Player::new(NativeSurface::headless().unwrap());
    let mut seq = 1;
    for id in [red_id, teal_id] {
        let source = TrackSource::new(reader.reader().unwrap(), vec![(id as u64, 0)]).unwrap();
        let status = player
            .seek(&source, id as u64, at_save, seq)
            .unwrap()
            .unwrap();
        seq += 1;
        assert_eq!((status.track, status.at_us), (id as u64, at_save));
        assert!(!player.surface().failed());
    }

    // No frame of either window shows the unselected one.
    let during = Span::new(
        (magenta_from - origin_ms) * 1_000,
        (magenta_to - origin_ms) * 1_000,
    )
    .unwrap();
    let (red_all, red_during, red_count, red_count_during) = scan_track(&reader, red_id, during);
    let (teal_all, teal_during, teal_count, teal_count_during) =
        scan_track(&reader, teal_id, during);
    assert!(red_count_during > 0 && teal_count_during > 0);
    assert_eq!(
        red_all.magenta + teal_all.magenta,
        0,
        "{red_all:?} {teal_all:?}"
    );
    assert!(red_during.red > 0 && teal_during.teal > 0);

    // The result: decodes, shows both windows, never the magenta one.
    let result = ResultSource::stored(reader.reader().unwrap(), output).unwrap();
    let info = result.tracks().remove(0);
    let samples = result.samples(jobs::RESULT, info.span).unwrap();
    let mut dec = Decoder::new(&info.avcc).unwrap();
    let mut result_census = Census::default();
    for sample in &samples {
        dec.decode(sample, true).unwrap();
        assert!(dec.wait().unwrap());
        result_census.add(Census::of(&dec, info.width, info.height));
    }
    assert_eq!(result_census.magenta, 0, "{result_census:?}");
    assert!(
        result_census.red > 0 && result_census.teal > 0,
        "{result_census:?}"
    );
    // It plays.
    let status = player.seek(&result, jobs::RESULT, 0, seq).unwrap().unwrap();
    seq += 1;
    assert_eq!(status.at_us, 0);
    player.play(true, seq).unwrap();
    let played_from = Instant::now();
    while played_from.elapsed() < Duration::from_millis(1500) {
        player.pump(&result).unwrap();
        std::thread::sleep(Duration::from_millis(80));
    }
    let played = player.pump(&result).unwrap().unwrap();
    assert!(played.playing && played.at_us > 500_000, "{played:?}");
    assert!(!player.surface().failed());
    drop(player);

    // 7. Export through the app's export path, twice: never an overwrite.
    let out = tempfile::tempdir().unwrap();
    let export_clock = Instant::now();
    super::commands::export(reader.reader().unwrap(), output, out.path(), &name).unwrap();
    let export_time = export_clock.elapsed();
    let first_file = out.path().join(format!("{name}.mp4"));
    let exported = inspect_mp4(&first_file).unwrap();
    assert_eq!(exported.frames, samples.len() as u64);
    let expected = u64::from(SECONDS) * 30;
    assert!(
        exported.frames.abs_diff(expected) <= 1,
        "{} frames, {expected} expected",
        exported.frames
    );
    assert_eq!((exported.width, exported.height), (info.width, info.height));
    let bytes = std::fs::read(&first_file).unwrap();
    super::commands::export(reader.reader().unwrap(), output, out.path(), &name).unwrap();
    assert_eq!(
        files(out.path()),
        [format!("{name} (2).mp4"), format!("{name}.mp4")],
        "a second export takes a new name"
    );
    assert_eq!(std::fs::read(&first_file).unwrap(), bytes, "untouched");
    drop(reader);

    // 8. Delete the run: preview, then confirm what the preview named.
    let delete = |confirm: Option<String>| {
        let (db, run) = (demo.db.clone(), run.clone());
        demo.svc.call(move |m| {
            m.delete(DeleteRequest {
                project: PROJECT.into(),
                db,
                run: Some(run),
                track: None,
                render: None,
                confirm,
            })
        })
    };
    let (affected, done) = delete(None).unwrap();
    assert!(!done);
    assert_eq!((affected.tracks, affected.renders), (2, 1), "{affected:?}");
    assert!(demo.page().tracks.len() == 2, "a preview changes nothing");
    let (_, done) = delete(Some(affected.version.clone())).unwrap();
    assert!(done);
    let page = demo.page();
    assert!(page.tracks.is_empty(), "{:?}", page.tracks);
    assert!(page.renders.is_empty(), "{:?}", page.renders);
    assert!(
        first_file.is_file() && out.path().join(format!("{name} (2).mp4")).is_file(),
        "exports are the person's files and stay"
    );
    drop(app);

    // 9. Timings.
    eprintln!(
        "demo: red {red_count} frames ({red_count_during} under the cover), teal {teal_count} \
         ({teal_count_during}); close seen after {close_seen} ms; stop {:.1} ms; \
         render {:.2} s to ready; {} result frames {}x{}; export {:.1} ms ({} B); \
         {} result pixels checked; deleted {} B",
        stop_latency.as_secs_f64() * 1000.0,
        render_time.as_secs_f64(),
        exported.frames,
        exported.width,
        exported.height,
        export_time.as_secs_f64() * 1000.0,
        bytes.len(),
        result_census.points,
        affected.bytes,
    );
    demo.svc.shutdown();
}
