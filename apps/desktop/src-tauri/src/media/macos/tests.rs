//! The native path on synthetic frames (no screen permission needed), a
//! memory measurement, and a live ScreenCaptureKit check behind
//! `HHH_SCREEN_TEST=1`.

use super::*;
use crate::media::capture::{EncodedSample, Mask, Stats};
use crate::media::clock::{RunClock, Us};
use crate::media::gate::Gate;
use crate::media::run::{GapReason, Run};
use crate::media::sampler::Mode;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

#[test]
fn picker_exclusions_are_unique_and_use_only_valid_window_ids() {
    // SAFETY: the native check uses synthetic values and opens no picker.
    assert_eq!(unsafe { hhh_media_test_picker_exclusions() }, 1);
}

#[test]
fn picker_allows_the_services_simultaneous_window_limit() {
    let limit = crate::media::service::MAX_WINDOWS;
    // SAFETY: the test reads back and restores the picker cap without opening it.
    assert_eq!(unsafe { hhh_media_test_picker_limit(limit) }, limit);
}

unsafe extern "C" {
    fn hhh_media_test_picker_limit(limit: usize) -> usize;
    fn hhh_media_test_picker_exclusions() -> i32;
    fn hhh_media_pipe_open(config: *const RawConfig, sink: *const Sink) -> *mut c_void;
    fn hhh_media_pipe_feed(pipe: *mut c_void, w: u32, h: u32, level: u8, tick: i64) -> i32;
    fn hhh_media_pipe_idle(pipe: *mut c_void);
    fn hhh_media_pipe_fail_mask(pipe: *mut c_void);
    fn hhh_media_pipe_video_starts(pipe: *mut c_void) -> u32;
    fn hhh_media_pipe_close(pipe: *mut c_void);
    fn hhh_media_decode(
        avcc: *const u8,
        avcc_len: usize,
        width: u32,
        height: u32,
        data: *const *const u8,
        lens: *const usize,
        count: usize,
        x: u32,
        y: u32,
        probe: *mut u8,
    ) -> i64;
    fn hhh_media_test_token(window: u32, token: *mut u64) -> i32;
}

/// Host clock ticks per second and the tick at a run instant.
fn host() -> (i64, i64) {
    let mut base = [0u32; 2];
    // SAFETY: reads the kernel clock into local memory.
    let tick = unsafe {
        mach_timebase_info(&mut base);
        mach_absolute_time()
    };
    (
        1_000_000_000 * i64::from(base[1]) / i64::from(base[0]),
        tick as i64,
    )
}

/// The native processing path fed with synthetic frames.
struct Pipe {
    raw: *mut c_void,
    stream: Arc<Stream>,
    gate: Arc<Gate>,
    anchor: i64,
    per_second: i64,
}

impl Pipe {
    fn open(mode: Mode, masks: Vec<Mask>) -> (Self, Receiver<Event>) {
        let clock = RunClock::start(0);
        let (tx, rx) = sync_channel(4096);
        let (per_second, anchor) = host();
        let source = SourceClock::new(clock.now_us(), anchor, per_second).unwrap();
        let gate = Arc::new(Gate::open(0, 1));
        let config = StreamConfig {
            track: 1,
            mode,
            masks,
            gate: gate.clone(),
            generation: 1,
            clock,
        };
        let stream = Arc::new(Stream::new(config, source, tx).unwrap());
        let raw_config = super::config(&stream);
        let callbacks = super::sink(&stream);
        // SAFETY: the pipe copies both and releases the sink on close.
        let raw = unsafe { hhh_media_pipe_open(&raw_config, &callbacks) };
        let pipe = Self {
            raw,
            stream,
            gate,
            anchor,
            per_second,
        };
        (pipe, rx)
    }

    /// A solid frame of luma `level`, `offset` µs after the anchor.
    fn feed(&self, offset: Us, w: u32, h: u32, level: u8) -> bool {
        let tick = self.anchor + offset * self.per_second / 1_000_000;
        // SAFETY: raw is open until close.
        unsafe { hhh_media_pipe_feed(self.raw, w, h, level, tick) == 1 }
    }

    fn idle(&self) {
        // SAFETY: raw is open until close.
        unsafe { hhh_media_pipe_idle(self.raw) }
    }

    fn close(self) -> Stats {
        // SAFETY: closes once; the sink's reference is released inside.
        unsafe { hhh_media_pipe_close(self.raw) };
        assert_eq!(
            Arc::strong_count(&self.stream),
            1,
            "the native side released it"
        );
        self.stream.stats()
    }
}

struct Decoded {
    frames: i64,
    probe: Vec<u8>,
}

fn decode(format: &Format, samples: &[&EncodedSample], x: u32, y: u32) -> Decoded {
    let data: Vec<*const u8> = samples.iter().map(|s| s.data.as_ptr()).collect();
    let lens: Vec<usize> = samples.iter().map(|s| s.data.len()).collect();
    let mut probe = vec![0u8; samples.len()];
    // SAFETY: every pointer and length describes a live buffer.
    let frames = unsafe {
        hhh_media_decode(
            format.avcc.as_ptr(),
            format.avcc.len(),
            format.width,
            format.height,
            data.as_ptr(),
            lens.as_ptr(),
            samples.len(),
            x,
            y,
            probe.as_mut_ptr(),
        )
    };
    Decoded { frames, probe }
}

/// Splits events into segments: each format with its samples.
fn segments(events: &[Event]) -> Vec<(Format, Vec<&EncodedSample>)> {
    let mut out: Vec<(Format, Vec<&EncodedSample>)> = Vec::new();
    for event in events {
        match event {
            Event::Segment { format, .. } => out.push((format.clone(), Vec::new())),
            Event::Sample { sample, .. } => out.last_mut().expect("a segment first").1.push(sample),
            _ => {}
        }
    }
    out
}

fn avcc_ok(sample: &EncodedSample) -> bool {
    // Length-prefixed NAL units that exactly fill the sample.
    let mut at = 0;
    while at + 4 <= sample.data.len() {
        let len = u32::from_be_bytes(sample.data[at..at + 4].try_into().unwrap()) as usize;
        at += 4 + len;
    }
    at == sample.data.len()
}

fn quarter_mask() -> Vec<Mask> {
    vec![Mask {
        x: 0.0,
        y: 0.0,
        width: 0.25,
        height: 0.25,
    }]
}

#[test]
fn images_use_masked_pixels_without_any_video_compression_session() {
    let (pipe, rx) = Pipe::open(Mode::Images, quarter_mask());
    assert!(pipe.feed(0, 1280, 720, 40));
    assert_eq!(rx.try_recv(), Ok(Event::ImageReady { track: 1 }));
    assert!(pipe.feed(250_000, 1280, 720, 200));
    assert!(rx.try_recv().is_err());
    assert!(pipe.feed(15_250_000, 1280, 720, 200));
    let Event::Image {
        track,
        generation,
        pts,
        png,
    } = rx.recv_timeout(Duration::from_secs(3)).unwrap()
    else {
        panic!("expected image")
    };
    assert_eq!((track, generation), (1, 1));
    assert!(
        (250_000..500_000).contains(&pts),
        "must use the changed frame time"
    );
    pipe.stream.image_committed(pts);
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!(
        (info.width, info.height, info.color_type),
        (768, 432, png::ColorType::Rgba)
    );
    assert!(pixels[..3].iter().all(|&v| v < 5));
    assert_eq!(pixels[3], 255);
    assert!(pixels[500 * 4..500 * 4 + 3].iter().all(|&v| v > 170));
    // SAFETY: the feed calls above drained the queue, and the pipe is open.
    assert_eq!(unsafe { hhh_media_pipe_video_starts(pipe.raw) }, 0);
    let stats = pipe.close();
    assert_eq!((stats.kept, stats.sent), (0, 0));
    assert!(rx.try_recv().is_err());
}

#[test]
fn images_do_not_survive_failed_mask_resize_or_stop() {
    for failure in ["mask", "resize", "stop"] {
        let (pipe, rx) = Pipe::open(Mode::Images, quarter_mask());
        assert!(pipe.feed(0, 1280, 720, 40));
        assert!(pipe.feed(250_000, 1280, 720, 200));
        if failure == "mask" {
            // SAFETY: only this synthetic pipe is modified.
            unsafe { hhh_media_pipe_fail_mask(pipe.raw) };
            assert!(pipe.feed(16_000_000, 1280, 720, 200));
        } else if failure == "resize" {
            assert!(pipe.feed(16_000_000, 640, 360, 200));
        }
        pipe.close();
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [Event::ImageReady { track: 1 }]
        );
    }
}

#[test]
fn normal_video_round_trips_through_videotoolbox() {
    let (pipe, rx) = Pipe::open(Mode::Normal, quarter_mask());
    for n in 0..90 {
        assert!(pipe.feed(n * 33_333, 1280, 720, 60 + n as u8));
    }
    let stats = pipe.close();
    let events: Vec<_> = rx.try_iter().collect();
    let segments = segments(&events);
    assert_eq!(segments.len(), 1);
    let (format, samples) = &segments[0];
    assert_eq!((format.width, format.height), (1280, 720));
    assert_eq!(format.avcc[0], 1, "avcC version");
    assert_eq!(samples.len(), 90);
    assert!(samples[0].key);
    assert!(samples.iter().all(|s| avcc_ok(s)));
    assert!(samples.windows(2).all(|w| w[0].pts_us < w[1].pts_us));
    // The key interval is two seconds: three seconds of video, two keys.
    let keys = samples.iter().filter(|s| s.key).count();
    assert!((2..=3).contains(&keys), "{keys} keys");
    assert_eq!(
        (stats.kept, stats.sent, stats.encoder),
        (90, 90, 0),
        "{stats:?}"
    );
    // Every sample decodes; the mask is black (video-range luma 16) and the
    // rest keeps its level.
    let masked = decode(format, samples, 20, 20);
    assert_eq!(masked.frames, 90);
    assert!(
        masked.probe.iter().all(|&y| y.abs_diff(16) <= 3),
        "{:?}",
        masked.probe
    );
    let open = decode(format, samples, 900, 500);
    assert!(
        open.probe
            .iter()
            .enumerate()
            .all(|(n, &y)| y.abs_diff(60 + n as u8) <= 6),
        "{:?}",
        open.probe
    );
    let bytes: usize = samples.iter().map(|s| s.data.len()).sum();
    eprintln!(
        "normal 1280x720: hardware={} {} keys, {:.1} KiB/s",
        format.hardware,
        keys,
        bytes as f64 / 3.0 / 1024.0
    );
}

#[test]
fn smart_and_interval_stills_are_independent_keyframes() {
    let (pipe, rx) = Pipe::open(Mode::Smart, quarter_mask());
    // Ten unchanged seconds, then a new picture with no newer frame.
    for n in 0..40 {
        pipe.feed(n * 250_000, 1920, 1080, 50);
    }
    pipe.feed(40 * 250_000, 1920, 1080, 200);
    pipe.idle();
    let stats = pipe.close();
    let events: Vec<_> = rx.try_iter().collect();
    let split = segments(&events);
    let (format, samples) = &split[0];
    assert_eq!(samples.len(), 2, "{stats:?}");
    assert!(samples.iter().all(|s| s.key));
    for sample in samples {
        // Each still decodes on its own.
        assert_eq!(decode(format, &[sample], 1000, 900).frames, 1);
    }
    let second = decode(format, &[samples[1]], 1000, 900);
    assert!(second.probe[0].abs_diff(200) <= 6, "{:?}", second.probe);
    eprintln!(
        "smart 1920x1080 stills: {:?} bytes",
        samples.iter().map(|s| s.data.len()).collect::<Vec<_>>()
    );

    let (pipe, rx) = Pipe::open(Mode::Interval(1), Vec::new());
    for n in 0..20 {
        pipe.feed(n * 250_000, 1280, 800, 100);
    }
    pipe.close();
    let events: Vec<_> = rx.try_iter().collect();
    let (format, samples) = &segments(&events)[0];
    assert_eq!(samples.len(), 5);
    assert!(samples.iter().all(|s| s.key));
    assert_eq!(decode(format, samples, 10, 10).frames, 5);
}

#[test]
fn a_new_size_closes_the_segment_and_never_upscales() {
    let (pipe, rx) = Pipe::open(Mode::Normal, quarter_mask());
    for n in 0..10 {
        pipe.feed(n * 33_333, 3840, 2160, 90);
    }
    for n in 10..20 {
        pipe.feed(n * 33_333, 800, 600, 90);
    }
    let stats = pipe.close();
    let events: Vec<_> = rx.try_iter().collect();
    let segments = segments(&events);
    let sizes: Vec<_> = segments
        .iter()
        .map(|(f, s)| (f.width, f.height, s.len(), s[0].key))
        .collect();
    assert_eq!(sizes, vec![(1920, 1080, 10, true), (800, 600, 10, true)]);
    // Each segment's avcC says its own size, which render and playback use.
    for (format, _) in &segments {
        assert_eq!(
            crate::media::render::avcc_size(&format.avcc),
            Some((format.width, format.height))
        );
    }
    // The mask follows the new size.
    let (format, samples) = &segments[1];
    let masked = decode(format, samples, 150, 100);
    assert!(masked.probe.iter().all(|&y| y.abs_diff(16) <= 3));
    assert_eq!(stats.resize, 0);
}

#[test]
fn a_frame_whose_mask_fails_is_never_read() {
    let (pipe, rx) = Pipe::open(Mode::Normal, quarter_mask());
    for n in 0..5 {
        assert!(pipe.feed(n * 33_333, 640, 360, 200));
    }
    // SAFETY: raw is open until close.
    unsafe { hhh_media_pipe_fail_mask(pipe.raw) };
    for n in 5..10 {
        pipe.feed(n * 33_333, 640, 360, 200);
    }
    let stats = pipe.close();
    // The later frames never reached the sampler or the encoder; each
    // counts as an encoder drop, which breaks the segment (so samples still
    // in the encoder may be dropped too, never kept unmasked).
    assert_eq!((stats.kept, stats.encoder), (5, 5), "{stats:?}");
    assert!((1..=5).contains(&stats.sent), "{stats:?}");
    let events: Vec<_> = rx.try_iter().collect();
    for (format, samples) in &segments(&events) {
        let masked = decode(format, samples, 20, 20);
        assert!(masked.probe.iter().all(|&y| y.abs_diff(16) <= 3));
    }
}

#[test]
fn stopped_gates_refuse_frames_before_any_native_work() {
    let (pipe, rx) = Pipe::open(Mode::Normal, Vec::new());
    assert!(pipe.feed(0, 640, 480, 10));
    pipe.gate.close(0);
    assert!(!pipe.feed(33_333, 640, 480, 10));
    let stats = pipe.close();
    assert_eq!(stats.gate, 1);
    // Only the frame from before the stop.
    assert_eq!(
        rx.try_iter()
            .filter(|e| matches!(e, Event::Sample { .. }))
            .count(),
        1
    );
}

/// Process CPU time (user and system, every thread) in microseconds.
fn cpu_us() -> i64 {
    // SAFETY: getrusage fills a local struct.
    let usage = unsafe {
        let mut usage = std::mem::zeroed::<libc::rusage>();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let us = |t: libc::timeval| t.tv_sec * 1_000_000 + i64::from(t.tv_usec);
    us(usage.ru_utime) + us(usage.ru_stime)
}

/// Per-window memory and time of the processing path on output-sized and
/// on 4K source frames. Run alone: other tests would share the process.
#[test]
#[ignore = "measurement; run alone with --ignored --nocapture"]
fn memory_and_time_per_window() {
    let run = |w: u32, h: u32, frames: i64| {
        let before = footprint();
        let cpu = cpu_us();
        let (pipe, rx) = Pipe::open(Mode::Normal, quarter_mask());
        let started = Instant::now();
        let mut peak = 0;
        for n in 0..frames {
            pipe.feed(n * 33_333, w, h, (n % 200) as u8);
            if n % 10 == 0 {
                peak = peak.max(footprint());
                rx.try_iter().for_each(drop);
            }
        }
        let wall = started.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        pipe.close();
        let cpu = (cpu_us() - cpu) as f64 / 1000.0 / frames as f64;
        rx.try_iter().for_each(drop);
        let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
        (
            mib(peak.saturating_sub(before)),
            mib(footprint().saturating_sub(before)),
            wall,
            cpu,
        )
    };
    // Load the frameworks and the encoder once before measuring.
    run(640, 360, 30);
    for (w, h) in [(1920, 1080), (3840, 2160), (1920, 1080)] {
        let (peak, after, wall, cpu) = run(w, h, 300);
        eprintln!(
            "{w}x{h} source: +{peak:.1} MiB peak, +{after:.1} MiB after close, \
             {wall:.2} ms wall and {cpu:.2} ms CPU per frame"
        );
    }
}

/// A window owned by a helper process: a page of text whose colour and
/// counter change every 250 ms, optionally resized halfway.
struct Helper {
    child: std::process::Child,
    window: u32,
}

impl Helper {
    fn spawn(seconds: u32, red: f32, resize: bool) -> Self {
        use std::io::{BufRead, BufReader};
        let script = format!(
            "ObjC.import('Cocoa');
             var app = $.NSApplication.sharedApplication;
             app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
             var w = $.NSWindow.alloc.initWithContentRectStyleMaskBackingDefer(
               $.NSMakeRect(60, 60, 640, 400), $.NSWindowStyleMaskTitled, $.NSBackingStoreBuffered, false);
             var text = $.NSTextView.alloc.initWithFrame($.NSMakeRect(0, 0, 640, 400));
             w.contentView = text;
             w.orderFrontRegardless;
             console.log(w.windowNumber);
             var line = 'The quick brown fox jumps over the lazy dog 0123456789 ';
             var page = '';
             for (var k = 0; k < 40; k++) page += k + ' ' + line + line + '\\n';
             for (var i = 0; i < {steps}; i++) {{
               text.backgroundColor = $.NSColor.colorWithSRGBRedGreenBlueAlpha({red}, (i % 4) / 4, 0.5, 1);
               text.string = 'frame ' + i + '\\n' + page;
               if ({resize} && i == {half}) w.setFrameDisplay($.NSMakeRect(60, 60, 800, 360), true);
               w.display;
               $.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(0.25));
             }}",
            steps = seconds * 4,
            half = seconds * 2,
        );
        let mut child = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", &script])
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // JXA's console.log writes to stderr.
        let mut line = String::new();
        BufReader::new(child.stderr.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let window = line.trim().parse().unwrap();
        Self { child, window }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One helper window: where it opens and its colour. A text window shows a
/// page of text whose green and counter change every 250 ms; a solid one
/// keeps its colour.
pub(crate) struct Win {
    pub(crate) rect: [u32; 4],
    pub(crate) rgb: [f32; 3],
    pub(crate) text: bool,
}

/// Several windows owned by one helper process. Window `k` closes, while
/// the others go on, once a file named `close-k` appears in `control`.
pub(crate) struct App {
    child: std::process::Child,
    pub(crate) windows: Vec<u32>,
}

impl App {
    pub(crate) fn spawn(seconds: u32, wins: &[Win], control: &std::path::Path) -> Self {
        use std::io::{BufRead, BufReader};
        let specs: Vec<String> = wins
            .iter()
            .map(|w| {
                format!(
                    "{{x:{},y:{},w:{},h:{},r:{},g:{},b:{},text:{}}}",
                    w.rect[0],
                    w.rect[1],
                    w.rect[2],
                    w.rect[3],
                    w.rgb[0],
                    w.rgb[1],
                    w.rgb[2],
                    w.text
                )
            })
            .collect();
        let script = format!(
            "ObjC.import('Cocoa');
             var app = $.NSApplication.sharedApplication;
             app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
             var fm = $.NSFileManager.defaultManager;
             var specs = [{specs}];
             var control = {control:?};
             var line = 'The quick brown fox jumps over the lazy dog 0123456789 ';
             var page = '';
             for (var k = 0; k < 40; k++) page += k + ' ' + line + line + '\\n';
             var wins = [];
             for (var k = 0; k < specs.length; k++) {{
               var s = specs[k];
               var w = $.NSWindow.alloc.initWithContentRectStyleMaskBackingDefer(
                 $.NSMakeRect(s.x, s.y, s.w, s.h),
                 s.text ? $.NSWindowStyleMaskTitled : $.NSWindowStyleMaskBorderless,
                 $.NSBackingStoreBuffered, false);
               var view = $.NSTextView.alloc.initWithFrame($.NSMakeRect(0, 0, s.w, s.h));
               w.contentView = view;
               w.orderFrontRegardless;
               wins.push({{w: w, view: view, s: s, open: true}});
               console.log(w.windowNumber);
             }}
             for (var i = 0; i < {steps}; i++) {{
               for (var k = 0; k < wins.length; k++) {{
                 var x = wins[k];
                 if (!x.open) continue;
                 if (fm.fileExistsAtPath(control + '/close-' + k)) {{
                   // Released on close: the window server drops it.
                   x.w.close;
                   x.w = null;
                   x.view = null;
                   x.open = false;
                   continue;
                 }}
                 var g = x.s.text ? (i % 4) / 4 : x.s.g;
                 x.view.backgroundColor = $.NSColor.colorWithSRGBRedGreenBlueAlpha(x.s.r, g, x.s.b, 1);
                 if (x.s.text) x.view.string = 'frame ' + i + '\\n' + page;
                 x.w.display;
               }}
               $.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(0.25));
             }}",
            specs = specs.join(","),
            control = control.to_str().unwrap(),
            steps = seconds * 4,
        );
        let mut child = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", &script])
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // JXA's console.log writes to stderr, one window number a line.
        let mut reader = BufReader::new(child.stderr.take().unwrap());
        let windows = wins
            .iter()
            .map(|_| {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                line.trim()
                    .parse()
                    .unwrap_or_else(|_| panic!("helper said {line:?}"))
            })
            .collect();
        Self { child, windows }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn token(window: u32) -> Token {
    let mut token = 0;
    // SAFETY: writes one u64.
    let status = unsafe { hhh_media_test_token(window, &mut token) };
    assert_eq!(status, 0, "screen-capture permission for this terminal?");
    Token(token)
}

#[test]
#[ignore = "captures real windows; set HHH_SCREEN_TEST=1 and run with --ignored"]
fn live_windows_record_independently() {
    if std::env::var_os("HHH_SCREEN_TEST").is_none() {
        eprintln!("HHH_SCREEN_TEST is not set; skipped");
        return;
    }
    let clock = RunClock::start(0);
    let mut run = Run::default();
    let (tx, rx) = sync_channel(4096);
    // Storage stand-in: receives as it would, noting how late each sample is.
    let receiver = std::thread::spawn(move || {
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(14);
        while Instant::now() < deadline {
            if let Ok(event) = rx.recv_timeout(Duration::from_millis(100)) {
                let done = matches!(event, Event::Stopped { track: 2, .. });
                events.push((clock.now_us(), event));
                if done {
                    break;
                }
            }
        }
        events
    });
    let first = Helper::spawn(4, 0.9, false);
    let second = Helper::spawn(8, 0.1, true);
    let before = footprint();
    let mut handles = Vec::new();
    for (helper, mode) in [(&first, Mode::Normal), (&second, Mode::Smart)] {
        let track = run.add(clock.now_us()).unwrap();
        let config = StreamConfig {
            track: track.id,
            mode,
            masks: quarter_mask(),
            gate: track.gate.clone(),
            generation: track.generation,
            clock,
        };
        handles.push(Mac.start(token(helper.window), config, tx.clone()).unwrap());
    }
    // Tokens are single use.
    let t = token(first.window);
    let spare = |track| StreamConfig {
        track,
        mode: Mode::Smart,
        masks: Vec::new(),
        gate: Arc::new(Gate::open(0, track)),
        generation: track,
        clock,
    };
    drop(Mac.start(t, spare(9), tx.clone()).unwrap());
    assert_eq!(
        Mac.start(t, spare(10), tx.clone()).err(),
        Some(CaptureError::Expired)
    );
    drop(tx);

    std::thread::sleep(Duration::from_millis(1500));
    let during = footprint();
    std::thread::sleep(Duration::from_millis(500));
    let stop = clock.now_us();
    run.stop_track(1, stop);
    let stopped = Arc::downgrade(handles[0].stream());
    handles.remove(0).stop();
    // The second window closes at 8 s, which ends its stream: window gone.
    let events = receiver.join().unwrap();
    assert!(
        stopped.upgrade().is_none(),
        "a stopped stream releases its state"
    );
    let of = |track: u64| -> Vec<(Us, Us, bool)> {
        events
            .iter()
            .filter_map(|(at, e)| match e {
                Event::Sample {
                    track: t, sample, ..
                } if *t == track => Some((sample.pts_us, at - sample.pts_us, sample.key)),
                _ => None,
            })
            .collect()
    };
    let one = of(1);
    let two = of(2);
    assert!(one.len() > 10, "{} normal frames", one.len());
    assert!(one[0].2);
    assert!(one.iter().all(|(pts, ..)| *pts < stop));
    assert!(one.windows(2).all(|w| w[0].0 < w[1].0));
    assert!(
        two.iter().any(|(pts, ..)| *pts > stop),
        "the second window continued"
    );
    assert!(two.iter().all(|(.., key)| *key));
    assert!(events.iter().any(|(_, e)| matches!(
        e,
        Event::Stopped {
            track: 2,
            reason: Some(GapReason::Target),
            ..
        }
    )));
    let first_events: Vec<Event> = events
        .iter()
        .map(|(_, e)| e)
        .filter(|e| {
            matches!(
                e,
                Event::Segment { track: 1, .. } | Event::Sample { track: 1, .. }
            )
        })
        .cloned()
        .collect();
    let split = segments(&first_events);
    let (format, samples) = &split[0];
    let masked = decode(format, samples, 4, 4);
    assert_eq!(masked.frames as usize, samples.len());
    assert!(
        masked.probe.iter().all(|&y| y.abs_diff(16) <= 3),
        "{:?}",
        masked.probe
    );
    // The second window was resized at 4 s: a new segment at the new size.
    let second_sizes: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|(_, e)| match e {
            Event::Segment { track: 2, format } => Some((format.width, format.height)),
            _ => None,
        })
        .collect();
    assert_eq!(second_sizes.len(), 2, "{second_sizes:?}");
    assert_ne!(second_sizes[0], second_sizes[1]);
    let mut lag: Vec<Us> = one.iter().map(|(_, lag, _)| *lag).collect();
    lag.sort_unstable();
    let sizes: Vec<usize> = events
        .iter()
        .filter_map(|(_, e)| match e {
            Event::Sample {
                track: 2, sample, ..
            } => Some(sample.data.len()),
            _ => None,
        })
        .collect();
    eprintln!(
        "live: {} normal, {} smart samples ({} B mean still), {}x{} hw={}, smart sizes {:?}, \
         display-to-storage lag p50 {:.1} ms p95 {:.1} ms max {:.1} ms, \
         footprint +{:.1} MiB with two windows",
        one.len(),
        two.len(),
        sizes.iter().sum::<usize>() / sizes.len().max(1),
        format.width,
        format.height,
        format.hardware,
        second_sizes,
        lag[lag.len() / 2] as f64 / 1000.0,
        lag[lag.len() * 95 / 100] as f64 / 1000.0,
        lag[lag.len() - 1] as f64 / 1000.0,
        during.saturating_sub(before) as f64 / (1024.0 * 1024.0),
    );
    drop(handles);
}
