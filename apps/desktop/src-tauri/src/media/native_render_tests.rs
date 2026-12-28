//! Native render, verify, export and player checks on synthetic streams.
//! They need no screen permission: frames are drawn and encoded here.

use super::*;
use crate::media::edit::{self, Mark, Placement};
use crate::media::player::Player;
use crate::media::render::tests::{Collect, Memory};
use crate::media::render::{
    Input, JobKey, JobState, Jobs, Layout, RenderError, Run, Settings, TrackInput, plan, render,
    verify,
};
use std::cell::RefCell;

const RED: u32 = 0xD0_20_20;
const BLUE: u32 = 0x20_40_D0;
const NEUTRAL: u8 = 0x20;
const FPS: u32 = 30;
const STEP: Us = 1_000_000 / FPS as Us;

/// Encodes `seconds` of one colour with each frame's index drawn on top.
fn synth(
    id: u64,
    start: Us,
    seconds: u32,
    rgb: u32,
    (width, height): (u32, u32),
) -> (TrackInfo, Vec<EncodedSample>) {
    synth_noisy(id, start, seconds, rgb, (width, height), 0)
}

/// As `synth`, with per-pixel noise so pictures cost what real ones do.
fn synth_noisy(
    id: u64,
    start: Us,
    seconds: u32,
    rgb: u32,
    (width, height): (u32, u32),
    noise: u32,
) -> (TrackInfo, Vec<EncodedSample>) {
    let mut encoder = Encoder::new(width, height, FPS).unwrap();
    let mut samples = Vec::new();
    let frames = seconds * FPS;
    for i in 0..frames {
        let pts = start + i64::from(i) * STEP;
        encoder
            .solid(rgb, i, noise, pts, STEP, &mut |s| {
                samples.push(s);
                Ok(())
            })
            .unwrap();
    }
    let avcc = encoder
        .finish(&mut |s| {
            samples.push(s);
            Ok(())
        })
        .unwrap();
    assert_eq!(samples.len(), frames as usize);
    assert!(samples[0].key && samples.iter().filter(|s| s.key).count() >= (seconds / 2) as usize);
    let info = TrackInfo {
        id,
        span: Span::new(start, start + i64::from(frames) * STEP).unwrap(),
        width,
        height,
        avcc,
    };
    (info, samples)
}

fn planned(info: &TrackInfo, holes: Vec<Span>) -> TrackInput {
    TrackInput {
        id: info.id,
        span: info.span,
        width: info.width,
        height: info.height,
        holes,
        marks: (info.span.start..info.span.end)
            .step_by(1_000_000)
            .enumerate()
            .map(|(i, at)| Mark {
                at,
                change: 0.3,
                scene: i as u64 % 5,
            })
            .collect(),
    }
}

fn close(pixel: [u8; 4], rgb: u32) -> bool {
    let want = [rgb & 0xff, (rgb >> 8) & 0xff, (rgb >> 16) & 0xff];
    (0..3).all(|c| (i32::from(pixel[c]) - want[c] as i32).abs() <= 24)
}

/// Reads the 16-block number drawn by `Encoder::solid` inside `place`.
fn number(dec: &Decoder, place: &Placement, source_w: u32, source_h: u32) -> u32 {
    let (dx, dy) = (
        place.dst.w as f64 / source_w as f64,
        place.dst.h as f64 / source_h as f64,
    );
    let cell = (source_w / 16) as f64;
    let y = place.dst.y + ((source_h / 16) as f64 * dy) as u32;
    (0..16).fold(0, |n, bit| {
        let x = place.dst.x + ((bit as f64 + 0.5) * cell * dx) as u32;
        let p = dec.pixel(x, y).unwrap();
        (n << 1) | u32::from(p[1] > 128)
    })
}

struct Fixture {
    source: Memory,
    input: Input,
}

/// Two 60 s windows at 320×180: red from 0 s with a 20–30 s gap, blue
/// from 10 s.
fn fixture() -> Fixture {
    let size = (320, 180);
    let (red, mut red_samples) = synth(1, 0, 60, RED, size);
    let (blue, blue_samples) = synth(2, 10_000_000, 60, BLUE, size);
    // Capture reopens after a gap with a keyframe: the gap runs from 20 s
    // to the first keyframe from 30 s on.
    let resume = red_samples
        .iter()
        .find(|s| s.key && s.pts_us >= 30_000_000)
        .unwrap()
        .pts_us;
    let gap = Span::new(20_000_000, resume).unwrap();
    red_samples.retain(|s| !gap.contains(s.pts_us));
    let input = Input {
        revision: 1,
        tracks: vec![planned(&red, vec![gap]), planned(&blue, vec![])],
        ..Input::default()
    };
    Fixture {
        source: Memory {
            tracks: vec![(red, red_samples), (blue, blue_samples)],
            reads: RefCell::default(),
        },
        input,
    }
}

fn run(fx: &Fixture, settings: &Settings, which: usize) -> (Output, TrackInfo, Vec<EncodedSample>) {
    let plan = plan(&fx.input, settings).unwrap();
    let output = plan.outputs[which].1.clone();
    let mut engine = Native::new(&output).unwrap();
    let mut sink = Collect::default();
    render(
        &fx.source,
        &output,
        &mut engine,
        &mut sink,
        &AtomicBool::new(false),
        &mut |_, _| {},
    )
    .unwrap();
    (output, sink.done.unwrap(), sink.samples)
}

/// Decodes every frame and checks each cell against the plan.
fn check_frames(fx: &Fixture, output: &Output, result: &TrackInfo, samples: &[EncodedSample]) {
    let mut dec = Decoder::new(&result.avcc).unwrap();
    let colour = |track: u64| if track == 1 { RED } else { BLUE };
    let start = |track: u64| {
        fx.input
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap()
            .span
            .start
    };
    let mut checked = 0;
    for (f, sample) in samples.iter().enumerate() {
        dec.decode(sample, true).unwrap();
        assert!(dec.wait().unwrap(), "frame {f} decodes");
        if f % 9 != 0 {
            continue;
        }
        let shown = output.at(f as u32);
        for (cell, track, at) in &shown {
            let place = output
                .places
                .iter()
                .find(|(c, t, _)| c == cell && t == track)
                .unwrap()
                .2;
            let centre = dec
                .pixel(
                    place.dst.x + place.dst.w / 2,
                    place.dst.y + place.dst.h * 3 / 4,
                )
                .unwrap();
            let in_gap = *track == 1 && (20_000_000..30_000_000).contains(at);
            assert!(!in_gap, "the plan never shows a gap");
            assert!(
                close(centre, colour(*track)),
                "frame {f} cell {cell}: {centre:?}"
            );
            let expect = ((at - start(*track)) / STEP) as u32;
            assert_eq!(
                number(&dec, &place, 320, 180),
                expect,
                "frame {f} track {track} at {at}"
            );
            checked += 1;
        }
        // Cells without footage show the neutral background.
        for (cell, rect) in output.cells.iter().enumerate() {
            if shown.iter().all(|s| s.0 != cell) {
                let p = dec.pixel(rect.x + rect.w / 2, rect.y + rect.h / 2).unwrap();
                assert!(
                    p[..3].iter().all(|&c| c.abs_diff(NEUTRAL) <= 6),
                    "frame {f} empty cell {cell}: {p:?}"
                );
            }
        }
    }
    assert!(checked >= 15, "{checked} cells checked");
}

fn result_source(result: &TrackInfo, samples: &[EncodedSample]) -> Memory {
    Memory {
        tracks: vec![(result.clone(), samples.to_vec())],
        reads: RefCell::default(),
    }
}

#[test]
fn split_render_shows_each_window_at_its_planned_frame() {
    let fx = fixture();
    let mut settings = Settings::new(15_000_000, Layout::Split);
    settings.short_edge = 360;
    let (output, result, samples) = run(&fx, &settings, 0);
    assert_eq!((result.width, result.height), (640, 360));
    assert_eq!(samples.len(), 450);
    check_frames(&fx, &output, &result, &samples);
    let stored = result_source(&result, &samples);
    let verified = verify(&stored, result.id, &output, &mut NativeProbe::default()).unwrap();
    assert_eq!((verified.frames, verified.duration_us), (450, 15_000_000));

    // A job whose input changed while it rendered is not kept.
    let mut jobs = Jobs::default();
    let key = JobKey {
        work: 1,
        revision: 1,
        settings,
    };
    let (id, _) = jobs.request(key);
    for state in [
        JobState::Planning,
        JobState::Rendering {
            done: 450,
            total: 450,
        },
        JobState::Verifying,
    ] {
        jobs.set(id, state).unwrap();
    }
    assert!(!jobs.accept(id, 2, false));
}

#[test]
fn a_hidden_range_keeps_time_and_replaces_both_windows_with_the_background() {
    let fx = fixture();
    let mut settings = Settings::new(3_000_000, Layout::Split);
    settings.short_edge = 180;
    let mut output = plan(&fx.input, &settings).unwrap().outputs.remove(0).1;
    let hidden = Span::new(35_000_000, 52_000_000).unwrap();
    output.hidden.push(hidden);
    let mut engine = Native::new(&output).unwrap();
    let mut sink = Collect::default();
    render(
        &fx.source,
        &output,
        &mut engine,
        &mut sink,
        &AtomicBool::new(false),
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(sink.samples.len(), 90);
    let mut dec = Decoder::new(&sink.done.unwrap().avcc).unwrap();
    let mut masked = [false; 2];
    let mut visible = [false; 2];
    for (frame, sample) in sink.samples.iter().enumerate() {
        dec.decode(sample, true).unwrap();
        assert!(dec.wait().unwrap());
        for (cell, track, at) in output.at(frame as u32) {
            let rect = output.cells[cell];
            let pixel = dec.pixel(rect.x + rect.w / 2, rect.y + rect.h / 2).unwrap();
            if hidden.contains(at) {
                assert!(pixel[..3].iter().all(|&v| v < 64), "{pixel:?}");
                masked[cell] = true;
            } else if at < hidden.start || at > hidden.end + STEP {
                assert!(close(pixel, if track == 1 { RED } else { BLUE }));
                visible[cell] = true;
            }
        }
    }
    assert_eq!(masked, [true, true]);
    assert_eq!(visible, [true, true]);
}

#[test]
fn per_window_and_active_renders() {
    let mut fx = fixture();
    let mut settings = Settings::new(5_000_000, Layout::PerWindow);
    settings.short_edge = 180;
    for which in 0..2 {
        let (output, result, samples) = run(&fx, &settings, which);
        assert_eq!(samples.len(), 150);
        assert_eq!(output.cells.len(), 1);
        check_frames(&fx, &output, &result, &samples);
    }
    settings.layout = Layout::Active;
    fx.input.focus = Some(vec![
        (0, Some(1)),
        (40_000_000, Some(2)),
        (55_000_000, None),
    ]);
    let (output, result, samples) = run(&fx, &settings, 0);
    assert_eq!(samples.len(), 150);
    check_frames(&fx, &output, &result, &samples);
    let tracks: Vec<u64> = (0..150).map(|f| output.at(f)[0].1).collect();
    assert!(tracks.contains(&1) && tracks.contains(&2));
}

#[test]
fn a_resized_window_renders_each_segment_at_its_own_size() {
    // 10 s of a 16:9 window, then 10 s after it was resized to a square:
    // two segments with different setups.
    let (wide, wide_samples) = synth(1, 0, 10, RED, (320, 180));
    let (square, square_samples) = synth(1, 10_000_000, 10, BLUE, (180, 180));
    assert_eq!(render::avcc_size(&square.avcc), Some((180, 180)));
    let whole = TrackInfo {
        span: Span::new(0, 20_000_000).unwrap(),
        ..wide.clone()
    };
    let fx = Fixture {
        source: Memory {
            tracks: vec![(wide, wide_samples), (square, square_samples)],
            reads: RefCell::default(),
        },
        input: Input {
            revision: 1,
            tracks: vec![planned(&whole, vec![])],
            ..Input::default()
        },
    };
    let mut settings = Settings::new(5_000_000, Layout::PerWindow);
    settings.short_edge = 180;
    let (output, result, samples) = run(&fx, &settings, 0);
    let cell = output.cells[0];
    let square = edit::place(180, 180, cell, output.fit);
    let mut dec = Decoder::new(&result.avcc).unwrap();
    let mut late = 0;
    for (f, sample) in samples.iter().enumerate() {
        dec.decode(sample, true).unwrap();
        assert!(dec.wait().unwrap());
        let (_, _, at) = output.at(f as u32)[0];
        if at < 10_000_000 {
            let place = output.places[0].2;
            assert_eq!(
                number(&dec, &place, 320, 180),
                (at / STEP) as u32,
                "frame {f}"
            );
            continue;
        }
        late += 1;
        let centre = dec.pixel(cell.w / 2, cell.h * 3 / 4).unwrap();
        assert!(close(centre, BLUE), "frame {f}: {centre:?}");
        // Letterboxed as a square: the sides stay neutral.
        let side = dec.pixel(square.dst.x / 2, cell.h / 2).unwrap();
        assert!(
            side[..3].iter().all(|&c| c.abs_diff(NEUTRAL) <= 6),
            "frame {f}: {side:?}"
        );
        // The last frame shows the last sample, 299 of 300.
        let expect = ((at - 10_000_000) / STEP).min(299) as u32;
        assert_eq!(number(&dec, &square, 180, 180), expect, "frame {f}");
    }
    assert!(late > 30, "{late} frames after the resize");
}

#[test]
fn a_picture_that_fails_to_decode_fails_the_render() {
    let (info, mut samples) = synth(1, 0, 10, RED, (320, 180));
    // The last sample is damaged: the lane fails on the picture the last
    // frame draws, with no later decode to report it.
    samples.last_mut().unwrap().data = vec![0, 0, 0, 4, 0x41, 0xff, 0xff, 0xff];
    let fx = Fixture {
        input: Input {
            revision: 1,
            tracks: vec![planned(&info, vec![])],
            ..Input::default()
        },
        source: Memory {
            tracks: vec![(info, samples)],
            reads: RefCell::default(),
        },
    };
    let mut settings = Settings::new(5_000_000, Layout::PerWindow);
    settings.short_edge = 180;
    let output = plan(&fx.input, &settings).unwrap().outputs[0].1.clone();
    let mut sink = Collect::default();
    let result = render(
        &fx.source,
        &output,
        &mut Native::new(&output).unwrap(),
        &mut sink,
        &AtomicBool::new(false),
        &mut |_, _| {},
    );
    assert!(matches!(result, Err(RenderError::Failed(_))), "{result:?}");
    assert!(sink.aborted && sink.done.is_none());
}

#[test]
fn cancelled_render_keeps_nothing() {
    let fx = fixture();
    let mut settings = Settings::new(15_000_000, Layout::Split);
    settings.short_edge = 180;
    let output = plan(&fx.input, &settings).unwrap().outputs[0].1.clone();
    let cancel = AtomicBool::new(false);
    let mut sink = Collect::default();
    let result = render(
        &fx.source,
        &output,
        &mut Native::new(&output).unwrap(),
        &mut sink,
        &cancel,
        &mut |done, _| cancel.store(done == 50, Ordering::Release),
    );
    assert_eq!(result, Err(RenderError::Cancelled));
    assert!(sink.aborted && sink.samples.is_empty() && sink.done.is_none());
}

#[test]
fn export_writes_a_clean_mp4_and_never_overwrites() {
    let fx = fixture();
    let mut settings = Settings::new(15_000_000, Layout::Split);
    settings.short_edge = 360;
    let (_, result, samples) = run(&fx, &settings, 0);
    let stored = result_source(&result, &samples);
    let dir = tempfile::tempdir().unwrap();
    let never = AtomicBool::new(false);
    let first = export_mp4(&stored, result.id, dir.path(), "작업: 1/2", &never).unwrap();
    assert_eq!(first.file_name().unwrap(), "작업- 1-2.mp4");
    let info = inspect_mp4(&first).unwrap();
    assert_eq!(
        info,
        Mp4Info {
            frames: 450,
            duration_us: 15_000_000,
            width: 640,
            height: 360
        }
    );
    let boxes = render::mp4_boxes(&first).unwrap();
    assert!(
        boxes.iter().any(|b| b == "moov/trak/mdia/minf/stbl/stss"),
        "{boxes:?}"
    );
    assert!(render::private_boxes(&boxes).is_empty(), "{boxes:?}");

    let before = std::fs::read(&first).unwrap();
    let second = export_mp4(&stored, result.id, dir.path(), "작업: 1/2.mp4", &never).unwrap();
    assert_eq!(second.file_name().unwrap(), "작업- 1-2 (2).mp4");
    assert_eq!(
        std::fs::read(&first).unwrap(),
        before,
        "the first file is untouched"
    );

    let cancel = AtomicBool::new(true);
    assert_eq!(
        export_mp4(&stored, result.id, dir.path(), "x", &cancel),
        Err(ExportError::Cancelled)
    );
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["작업- 1-2 (2).mp4", "작업- 1-2.mp4"],
        "no temporary file is left"
    );
}

#[test]
fn the_player_surface_takes_a_seek() {
    let (info, samples) = synth(5, 0, 6, RED, (320, 180));
    let source = Memory {
        tracks: vec![(info, samples)],
        reads: RefCell::default(),
    };
    let mut player = Player::new(NativeSurface::headless().unwrap());
    let status = player.seek(&source, 5, 3_210_000, 1).unwrap().unwrap();
    assert_eq!(
        (status.track, status.at_us, status.playing),
        (5, 3_210_000, false)
    );
    assert!(!player.surface().failed());
    assert_eq!(player.seek(&source, 5, 0, 1).unwrap(), None, "stale");
    let status = player.play(true, 2).unwrap();
    assert!(status.playing);
    player.pump(&source).unwrap();
    assert!(!player.surface().failed());
    let status = player.play(false, 3).unwrap();
    assert!(!status.playing && status.at_us >= 3_210_000);
}

#[cfg(windows)]
fn footprint() -> u64 {
    crate::media::native_capture::footprint()
}

#[cfg(windows)]
fn cpu_seconds() -> f64 {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: valid current process pseudo-handle and initialized output slots.
    assert_ne!(
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut start,
                &mut end,
                &mut kernel,
                &mut user,
            )
        },
        0
    );
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    (ticks(kernel) + ticks(user)) as f64 / 10_000_000.0
}

#[cfg(target_os = "macos")]
fn footprint() -> u64 {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the buffer is a rusage_info_v2.
    let ok = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as i32,
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast(),
        )
    } == 0;
    // SAFETY: filled when `ok`.
    if ok {
        unsafe { info.assume_init() }.ri_phys_footprint
    } else {
        0
    }
}

#[cfg(target_os = "macos")]
fn cpu_seconds() -> f64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: the buffer is a rusage.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    // SAFETY: getrusage fills it.
    let u = unsafe { usage.assume_init() };
    let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
    t(u.ru_utime) + t(u.ru_stime)
}

/// Renders a 60 s split timelapse and prints time, CPU and peak memory.
fn measure(label: &str, input: &Input, source: &dyn SampleSource) {
    let settings = Settings::new(60_000_000, Layout::Split);
    let started = std::time::Instant::now();
    let output = plan(input, &settings).unwrap().outputs[0].1.clone();
    let planned_in = started.elapsed();
    let base = footprint();
    let peak = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(base));
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let watch = {
        let (peak, done) = (peak.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                peak.fetch_max(footprint(), Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        })
    };
    let cpu = cpu_seconds();
    let t = std::time::Instant::now();
    let mut sink = Collect::default();
    render(
        source,
        &output,
        &mut Native::new(&output).unwrap(),
        &mut sink,
        &AtomicBool::new(false),
        &mut |_, _| {},
    )
    .unwrap();
    let rendered = t.elapsed();
    let cpu = cpu_seconds() - cpu;
    done.store(true, Ordering::Release);
    watch.join().unwrap();
    let result = sink.done.clone().unwrap();
    let stored = result_source(&result, &sink.samples);
    let t = std::time::Instant::now();
    let verified = verify(&stored, result.id, &output, &mut NativeProbe::default()).unwrap();
    eprintln!(
        "{label}: plan {:.1} ms; render {:.2} s ({:.0} output fps), CPU {:.2} s; verify {:.0} ms; \
         {} frames, {:.1} MB out; peak footprint +{:.1} MB over {:.1} MB",
        planned_in.as_secs_f64() * 1e3,
        rendered.as_secs_f64(),
        f64::from(output.frames) / rendered.as_secs_f64(),
        cpu,
        t.elapsed().as_secs_f64() * 1e3,
        verified.frames,
        sink.samples.iter().map(|s| s.data.len()).sum::<usize>() as f64 / 1e6,
        (peak.load(Ordering::Relaxed).saturating_sub(base)) as f64 / 1e6,
        base as f64 / 1e6,
    );
    assert_eq!(verified.frames, 1800);
}

/// Run with `--ignored --nocapture`: a 60 s split timelapse from two
/// 10-minute 1080p tracks, every frame distinct.
#[test]
#[ignore = "measurement"]
fn measure_split_timelapse_from_two_ten_minute_1080p_tracks() {
    let size = (1920, 1080);
    let (a, a_samples) = synth(1, 0, 600, RED, size);
    let (b, b_samples) = synth(2, 0, 600, BLUE, size);
    let input = Input {
        revision: 1,
        tracks: vec![planned(&a, vec![]), planned(&b, vec![])],
        ..Input::default()
    };
    let source = Memory {
        tracks: vec![(a, a_samples), (b, b_samples)],
        reads: RefCell::default(),
    };
    measure("10 min ×2, 1080p", &input, &source);
}

/// Long tracks made of one group of pictures repeated every two seconds,
/// built on request so memory holds only one group per track.
struct Repeat(Vec<(TrackInfo, Vec<EncodedSample>)>);

impl SampleSource for Repeat {
    fn tracks(&self) -> Vec<TrackInfo> {
        self.0.iter().map(|(info, _)| info.clone()).collect()
    }
    fn runs(&self, track: u64, span: Span) -> Result<Vec<Run>, String> {
        const GROUP: Us = 2_000_000;
        let (info, group) = self
            .0
            .iter()
            .find(|(i, _)| i.id == track)
            .ok_or("no track")?;
        let end = span.end.min(info.span.end);
        let mut out = Vec::new();
        let mut base = span.start.max(0) / GROUP * GROUP;
        while base < end {
            out.extend(
                group
                    .iter()
                    .map(|s| EncodedSample {
                        pts_us: s.pts_us + base,
                        ..s.clone()
                    })
                    .filter(|s| s.pts_us < end),
            );
            base += GROUP;
        }
        Ok(vec![Run {
            avcc: info.avcc.clone(),
            samples: out,
        }])
    }
}

/// Run with `--ignored --nocapture`: two 2-hour 1080p tracks built from one
/// repeated two-second group of noisy pictures, so every sample costs a
/// real decode.
#[test]
#[ignore = "measurement"]
fn measure_split_timelapse_from_two_two_hour_1080p_tracks() {
    let size = (1920, 1080);
    let long = |id: u64, rgb: u32| {
        let (mut info, group) = synth_noisy(id, 0, 2, rgb, size, 48);
        assert!(group[0].key && group[1..].iter().all(|s| !s.key));
        info.span = Span::new(0, 7_200_000_000).unwrap();
        (info, group)
    };
    let (a, a_group) = long(1, RED);
    let (b, b_group) = long(2, BLUE);
    let input = Input {
        revision: 1,
        tracks: vec![planned(&a, vec![]), planned(&b, vec![])],
        ..Input::default()
    };
    let source = Repeat(vec![(a, a_group), (b, b_group)]);
    measure("2 h ×2, 1080p", &input, &source);
}

/// Run with `--ignored --nocapture`: peak memory of the render worker's
/// result path, and how long the media thread then spends storing it, for
/// a 300 s split timelapse of two noisy 10-minute 1080p tracks.
#[test]
#[ignore = "measurement"]
fn measure_worker_result_path() {
    use crate::media::{jobs, store::Store};
    let size = (1920, 1080);
    let long = |id: u64, rgb: u32| {
        let (mut info, group) = synth_noisy(id, 0, 2, rgb, size, 48);
        info.span = Span::new(0, 600_000_000).unwrap();
        (info, group)
    };
    let (a, a_group) = long(1, RED);
    let (b, b_group) = long(2, BLUE);
    let input = Input {
        revision: 1,
        tracks: vec![planned(&a, vec![]), planned(&b, vec![])],
        ..Input::default()
    };
    let source = Repeat(vec![(a, a_group), (b, b_group)]);
    let output = plan(&input, &Settings::new(300_000_000, Layout::Split))
        .unwrap()
        .outputs[0]
        .1
        .clone();
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open_as(dir.path(), [7; 32], &"a".repeat(64), "hhh.test").unwrap();
    store.set_probe(Box::new(|_| None));
    let job = store.create_job("work", b"measure", 1).unwrap();
    let base = footprint();
    let peak = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(base));
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let watch = {
        let (peak, done) = (peak.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                peak.fetch_max(footprint(), Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        })
    };
    let t = std::time::Instant::now();
    // The worker: render into the store, read back and verify.
    let reader = store.reader().unwrap();
    let finished = {
        let writer = reader.output_writer(job).unwrap();
        let mut sink = jobs::ResultSink::new(writer, Default::default());
        render(
            &source,
            &output,
            &mut Native::new(&output).unwrap(),
            &mut sink,
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap();
        sink.into_inner().unwrap().finish().unwrap()
    };
    let result = jobs::ResultSource::pending(reader, finished, Default::default()).unwrap();
    verify(&result, jobs::RESULT, &output, &mut NativeProbe::default()).unwrap();
    let finished = result.into_finished().unwrap();
    let worker = t.elapsed();
    // The media thread: commit the result.
    let t = std::time::Instant::now();
    let stored = store.commit_output(finished).unwrap();
    let media = t.elapsed();
    done.store(true, Ordering::Release);
    watch.join().unwrap();
    eprintln!(
        "worker result path: {} frames, {:.1} MB out; worker {:.2} s; media thread {:.0} ms; \
         peak footprint +{:.1} MB over {:.1} MB",
        output.frames,
        store.output_len(stored).unwrap() as f64 / 1e6,
        worker.as_secs_f64(),
        media.as_secs_f64() * 1e3,
        (peak.load(Ordering::Relaxed).saturating_sub(base)) as f64 / 1e6,
        base as f64 / 1e6,
    );
}

#[cfg(all(test, windows))]
#[path = "windows/player_tests.rs"]
mod player_tests;

#[cfg(windows)]
#[test]
fn failed_encoder_is_terminal_and_a_new_stream_exports() {
    let dir = tempfile::tempdir().unwrap();
    let never = AtomicBool::new(false);
    let mut failed = Encoder::new(320, 180, FPS).unwrap();
    let start = std::time::Instant::now();
    // Fail from inside native output delivery, with a real frame in flight.
    let mut rejected = false;
    for frame in 0..8 {
        let result = failed.solid(RED, frame, 0, i64::from(frame) * STEP, STEP, &mut |_| {
            rejected = true;
            Err("injected sink error".into())
        });
        if rejected {
            assert_eq!(result.unwrap_err(), "injected sink error");
            break;
        }
        result.unwrap();
    }
    assert!(rejected);
    assert!(failed.finish(&mut |_| Ok(())).is_err());
    drop(failed);
    let elapsed = start.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(10));
    let (info, frames) = synth(1, 0, 1, BLUE, (320, 180));
    let stored = result_source(&info, &frames);
    let mp4 = export_mp4(&stored, info.id, dir.path(), "retry", &never).unwrap();
    let observed = inspect_mp4(&mp4).unwrap();
    assert_eq!(observed.frames, u64::from(FPS));
    assert_eq!((observed.width, observed.height), (320, 180));
    eprintln!("encoder failure and drop {elapsed:?}, retry export {observed:?}");
}
