//! Window capture as both OSes provide it: one approved window per stream,
//! masked and sampled natively, handed to storage as H.264 samples or PNGs.
//!
//! The OS layer owns pixels and the encoder. It calls a [`Stream`] for every
//! decision: the arrival check against the track's gate, the output size and
//! mask rectangles, the sampler's verdict on a masked thumbnail, and finally
//! the encoded samples, which are checked against the gate again and handed
//! to a bounded channel. Only masked candidate pixels and thumbnails may
//! cross the native boundary for PNG selection.

#[path = "image_selector.rs"]
mod image_selector;
use image_selector::{Picture, Selector};

use super::clock::{RunClock, SourceClock, Span, Us};
use super::gate::Gate;
use super::run::GapReason;
use super::sampler::{Decision, Kept, Mode, Sampler, flag};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex};

/// Encoded output stays within these bounds without upscaling.
pub const MAX_LONG: u32 = 1920;
pub const MAX_SHORT: u32 = 1080;
/// Masks per window; more is refused rather than partly applied.
pub const MAX_MASKS: usize = 16;
/// A frame this much older than its arrival is dropped as late.
pub const LATE_US: Us = 1_000_000;
/// Spacing of forced keyframes while storage cannot take samples.
pub const RESYNC_US: Us = 250_000;
/// A picked window must be started within this time, or picked again.
pub const PICK_TTL_SECS: u64 = 60;
/// How far, in pixels, the window content may sit off the frame edges and
/// still count as filling it (`full` in macos/capture.m). The frame is
/// scaled onto the output as a whole, so content can move that much against
/// the mask rectangles, which therefore grow by it on every side.
pub const FIT_SLACK: u32 = 2;

/// An opaque, one-time reference to a window the user picked. The native
/// layer keeps the window itself; Rust never sees its title or id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Token(pub u64);

#[derive(PartialEq, Eq)]
pub struct Picked {
    pub token: Token,
    /// Optional OS product label, never a window title or executable path.
    pub app: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    /// The user closed the picker.
    Cancelled,
    /// Another pick is showing.
    Busy,
    /// This OS cannot confirm which window was picked.
    Unsupported,
    /// The pick was a window hhh refuses (its own, a display, several).
    Refused,
    /// The token was used, unknown or older than [`PICK_TTL_SECS`].
    Expired,
    /// Screen capture permission is missing or was withdrawn.
    Permission,
    /// A mask or mode is out of range.
    Invalid,
    /// The OS capture service does not answer. Other work goes on; the
    /// service usually answers again only after a restart.
    Blocked,
    /// Any other OS failure, with its code.
    Failed(i64),
}

/// A region hidden before anything reads the frame, as a fraction of the
/// window's content in `[0, 1]`, origin top left.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Mask {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Mask {
    fn is_valid(&self) -> bool {
        let fits = |start: f32, len: f32| {
            start.is_finite() && len.is_finite() && start >= 0.0 && len > 0.0 && start + len <= 1.0
        };
        fits(self.x, self.width) && fits(self.y, self.height)
    }

    /// Pixel rectangle `[x0, y0, x1, y1)` in a `width`×`height` frame,
    /// rounded outward to even pixels so 4:2:0 chroma is covered too.
    pub fn pixels(&self, width: u32, height: u32) -> [u32; 4] {
        let down =
            |v: f32, size: u32| ((f64::from(v) * f64::from(size)).floor() as u32 & !1).min(size);
        let up = |v: f32, size: u32| {
            let px = (f64::from(v) * f64::from(size)).ceil() as u32;
            (px + (px & 1)).min(size)
        };
        [
            down(self.x, width),
            down(self.y, height),
            up(self.x + self.width, width),
            up(self.y + self.height, height),
        ]
    }
}

/// The encoded size for a window's content: original aspect, no upscaling,
/// long edge at most 1920, short edge at most 1080, both even.
pub fn output_size(width: u32, height: u32) -> Option<(u32, u32)> {
    if width < 2 || height < 2 {
        return None;
    }
    let (long, short) = if width >= height {
        (MAX_LONG, MAX_SHORT)
    } else {
        (MAX_SHORT, MAX_LONG)
    };
    let scale = (f64::from(long) / f64::from(width))
        .min(f64::from(short) / f64::from(height))
        .min(1.0);
    let even = |v: u32| ((f64::from(v) * scale).floor() as u32 & !1).max(2);
    Some((even(width), even(height)))
}

/// Output size and mask rectangles for one content size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub rects: Vec<[u32; 4]>,
}

pub struct StreamConfig {
    pub track: u64,
    pub mode: Mode,
    pub masks: Vec<Mask>,
    pub gate: Arc<Gate>,
    pub generation: u64,
    pub clock: RunClock,
}

/// The one sample type shared by capture, storage, rendering and playback.
pub use super::store::EncodedSample;

/// The decoder setup shared by one segment's samples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Format {
    /// The `avcC` record (SPS and PPS).
    pub avcc: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Whether the encoder runs on dedicated hardware.
    pub hardware: bool,
}

/// What a stream hands to storage, in order. Every segment opens with
/// [`Event::Segment`] and its first sample is a keyframe.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// First valid masked baseline in an images-only stream.
    ImageReady {
        track: u64,
    },
    Image {
        track: u64,
        generation: u64,
        pts: Us,
        png: Vec<u8>,
    },
    Segment {
        track: u64,
        format: Format,
    },
    Sample {
        track: u64,
        sample: EncodedSample,
        /// Change against the last kept picture, 0–1, for the timelapse index.
        change: f32,
    },
    Gap {
        track: u64,
        span: Span,
        reason: GapReason,
    },
    /// The OS ended the stream; `None` when the user stopped it there.
    Stopped {
        track: u64,
        at: Us,
        reason: Option<GapReason>,
    },
}

/// Why frames or samples were dropped, counted per stream.
#[derive(Debug, Default)]
pub struct Drops {
    /// A newer frame replaced one still waiting to be processed.
    pub stale: AtomicU64,
    /// The gate refused it (stopped, revoked, before the start).
    pub gate: AtomicU64,
    /// Out of order, before the clock anchor, or older than [`LATE_US`].
    pub late: AtomicU64,
    /// The storage channel was full; a new segment follows.
    pub full: AtomicU64,
    /// A non-key sample after a break, which could not be decoded.
    pub gop: AtomicU64,
    /// The encoder dropped or failed a frame.
    pub encoder: AtomicU64,
    /// Scaled for the previous size while the source adjusted to a new one.
    pub resize: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub stale: u64,
    pub gate: u64,
    pub late: u64,
    pub full: u64,
    pub gop: u64,
    pub encoder: u64,
    pub resize: u64,
    pub kept: u64,
    pub sent: u64,
}

/// Native stream events, numbered as the OS layer passes them.
pub mod kind {
    /// Output size or encoder changed: the segment ends.
    pub const BOUNDARY: u32 = 1;
    /// The window went blank or suspended (minimised, another space).
    pub const SIGNAL_LOST: u32 = 2;
    /// The OS stopped the stream; the code is the OS error.
    pub const STOPPED: u32 = 3;
    /// The encoder failed; the code is the OS status.
    pub const ENCODER: u32 = 4;
    /// A newer frame replaced one waiting to be processed.
    pub const STALE: u32 = 5;
    /// A frame still sized for the previous window size.
    pub const RESIZE: u32 = 6;
    /// The encoder's rate control dropped a frame.
    pub const DROPPED: u32 = 7;
    /// Image input failed independently of the video path.
    pub const IMAGE_RESET: u32 = 8;
    /// A newer real frame bypassed thumbnail measurement. Silence cannot
    /// confirm a picture observed before it.
    pub const IMAGE_UNMEASURED: u32 = 9;
}

/// OS stream-stop codes turned into a track's reason. ScreenCaptureKit
/// codes: user declined −3801, no capture source (window closed) −3815,
/// user stopped −3817, system stopped −3821. VideoToolbox (−12900…−12999)
/// and Core Video (−6600…−6699) codes mean the encoder failed.
pub fn stop_reason(code: i64) -> Option<GapReason> {
    match code {
        -3801 => Some(GapReason::Permission),
        -3815 => Some(GapReason::Target),
        -3817 => None,
        -3821 => Some(GapReason::Paused),
        -12999..=-12900 | -6699..=-6600 => Some(GapReason::Encoder),
        _ => Some(GapReason::Signal),
    }
}

struct State {
    images: Selector,
    image_ready: bool,
    image_disabled: bool,
    video_disabled: bool,
    sampler: Sampler,
    format: Option<Format>,
    /// Whether the current format's segment was opened in the channel.
    open: bool,
    /// Storage missed samples from here on; reported once a keyframe resumes.
    broken: Option<(Us, GapReason)>,
    /// The earliest frame that may be forced to a keyframe while broken.
    retry: Option<Us>,
    /// Change scores of kept frames waiting for the encoder, in order.
    scores: VecDeque<Kept>,
    ended: bool,
}

/// The shared state of one window stream; the OS layer calls into it.
pub struct Stream {
    track: u64,
    mode: Mode,
    gate: Arc<Gate>,
    generation: u64,
    clock: RunClock,
    source: SourceClock,
    masks: Vec<Mask>,
    sink: SyncSender<Event>,
    last: AtomicI64,
    pub drops: Arc<Drops>,
    kept: AtomicU64,
    sent: AtomicU64,
    state: Arc<Mutex<State>>,
}

impl Stream {
    /// `source` converts the OS frame clock, anchored when observation began.
    pub fn new(
        config: StreamConfig,
        source: SourceClock,
        sink: SyncSender<Event>,
    ) -> Result<Self, CaptureError> {
        if !config.mode.is_valid()
            || config.masks.len() > MAX_MASKS
            || !config.masks.iter().all(Mask::is_valid)
        {
            return Err(CaptureError::Invalid);
        }
        Ok(Self {
            track: config.track,
            mode: config.mode,
            gate: config.gate,
            generation: config.generation,
            clock: config.clock,
            source,
            masks: config.masks,
            sink,
            last: AtomicI64::new(Us::MIN),
            drops: Arc::new(Drops::default()),
            kept: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            state: Arc::new(Mutex::new(State {
                images: Selector::default(),
                image_ready: false,
                image_disabled: false,
                video_disabled: false,
                sampler: Sampler::new(config.mode),
                format: None,
                open: false,
                broken: None,
                retry: None,
                scores: VecDeque::new(),
                ended: false,
            })),
        })
    }

    pub fn track(&self) -> u64 {
        self.track
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic elsewhere must not stop capture from shutting down.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Called as a frame arrives, before the OS layer keeps it. Returns the
    /// frame's time on the run axis, or `None` to drop it now.
    pub fn arrive(&self, tick: i64) -> Option<Us> {
        let Some(pts) = self.source.run_us(tick) else {
            self.drops.late.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let now = self.clock.now_us();
        if !self.gate.admits(self.generation, pts, now) {
            self.drops.gate.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        if now - pts > LATE_US || self.last.fetch_max(pts, Ordering::AcqRel) >= pts {
            self.drops.late.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        Some(pts)
    }

    /// The output size and mask rectangles for a content size in pixels.
    /// Each rectangle has [`FIT_SLACK`] to spare on every side.
    pub fn layout(&self, width: u32, height: u32) -> Option<Layout> {
        let (width, height) = output_size(width, height)?;
        let rects = self
            .masks
            .iter()
            .map(|m| {
                let [x0, y0, x1, y1] = m.pixels(width, height);
                [
                    x0.saturating_sub(FIT_SLACK),
                    y0.saturating_sub(FIT_SLACK),
                    (x1 + FIT_SLACK).min(width),
                    (y1 + FIT_SLACK).min(height),
                ]
            })
            .collect();
        Some(Layout {
            width,
            height,
            rects,
        })
    }

    /// Called only on measured frames, after masking. Ask the native
    /// backend for pixels only when replacing the latest candidate.
    pub(super) fn inspect_image(&self, pts: Us, thumb: &[u8]) -> bool {
        if !self.mode.images() {
            return false;
        }
        let mut state = self.state();
        if state.image_disabled
            || state.ended
            || !self.gate.is_open()
            || !self.gate.keeps(self.generation, pts)
        {
            state.images.reset();
            return false;
        }
        if thumb.len() != super::sampler::THUMB_LEN {
            state.images.reset();
            return false;
        }
        if self.mode == Mode::Images || state.video_disabled {
            if state.broken.take().is_some() {
                state.image_ready = false;
            }
            if !state.image_ready {
                state.image_ready = self
                    .sink
                    .try_send(Event::ImageReady { track: self.track })
                    .is_ok();
            }
        }
        #[cfg(windows)]
        state.images.allow_idle_sample(pts, self.clock.now_us());
        let backlogged = state.images.backlogged();
        if state.images.observe(pts, thumb) {
            if backlogged {
                self.drops.stale.fetch_add(1, Ordering::Relaxed);
            }
            return true;
        }
        self.publish_image(&mut state, pts);
        false
    }

    pub(super) fn image_pixels(
        &self,
        pts: Us,
        bgra: &[u8],
        width: usize,
        height: usize,
        pitch: usize,
    ) {
        let mut state = self.state();
        if state.ended || !self.gate.is_open() || !self.gate.keeps(self.generation, pts) {
            state.images.reset();
            return;
        }
        let Some(picture) = Picture::copy(pts, bgra, width, height, pitch) else {
            state.images.reset();
            return;
        };
        state.images.attach(picture);
        self.publish_image(&mut state, pts);
    }

    pub(super) fn image_idle(&self) -> bool {
        let mut state = self.state();
        self.publish_image(&mut state, self.clock.now_us());
        if state.ended || state.image_disabled || !self.gate.is_open() {
            return false;
        }
        // A stationary WGC window can go silent indefinitely. Its masked
        // reference is still needed to detect the first edit after a pause.
        // Actual signal loss, resizing and permission changes reset it.
        #[cfg(windows)]
        if state.images.has_reference() {
            return true;
        }
        state.images.waiting() || state.images.in_flight()
    }

    /// A resize, lost signal, stop or invalid frame can invalidate an
    /// encoded candidate even after it entered the storage queue.
    pub(super) fn image_pending(&self, pts: Us) -> bool {
        self.gate.is_open()
            && self.gate.keeps(self.generation, pts)
            && self.state().images.pending(pts)
    }

    pub(super) fn disable_video(&self) {
        let mut state = self.state();
        state.video_disabled = true;
        state.image_ready = false;
        state.scores.clear();
    }

    pub(super) fn disable_images(&self) {
        let mut state = self.state();
        state.image_disabled = true;
        state.images.reset();
    }

    /// Serialize only the final commit with source resets, after encoding,
    /// encryption, quota and the SQLite insert have completed off the lock.
    pub(super) fn commit_pending(
        &self,
        pts: Us,
        commit: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let state = self.state();
        if state.ended
            || !state.images.pending(pts)
            || !self.gate.is_open()
            || !self.gate.keeps(self.generation, pts)
        {
            return Err("stale");
        }
        commit()
    }

    pub(super) fn image_committed(&self, pts: Us) {
        self.state().images.committed(pts);
    }

    /// At most one pending encode/transaction and one replaceable candidate
    /// per stream. Do not hold the capture lock while compressing a picture.
    fn publish_image(&self, state: &mut State, now: Us) {
        if state.ended || !self.gate.is_open() {
            return;
        }
        let Some(picture) = state.images.ready(now) else {
            return;
        };
        let pts = picture.pts;
        let (track, generation) = (self.track, self.generation);
        let gate = self.gate.clone();
        let sink = self.sink.clone();
        let shared = self.state.clone();
        let drops = self.drops.clone();
        let worker = std::thread::Builder::new()
            .name("window-image".into())
            .spawn(move || {
                if !gate.is_open() || !gate.keeps(generation, pts) {
                    return;
                }
                let result = picture.encode();
                let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                if !state.images.pending(pts)
                    || state.ended
                    || !gate.is_open()
                    || !gate.keeps(generation, pts)
                {
                    return;
                }
                match result {
                    Ok(png) => {
                        if sink
                            .try_send(Event::Image {
                                track,
                                generation,
                                pts,
                                png,
                            })
                            .is_ok()
                        {
                            return;
                        }
                        drops.full.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => {
                        drops.encoder.fetch_add(1, Ordering::Relaxed);
                    }
                }
                state.images.failed();
            });
        if worker.is_err() {
            self.drops.encoder.fetch_add(1, Ordering::Relaxed);
            state.images.failed();
        }
    }

    /// The sampler's verdict on a masked thumbnail.
    pub fn decide(&self, pts: Us, thumb: &[u8]) -> u32 {
        let mut state = self.state();
        if state.ended {
            return 0;
        }
        if state.video_disabled {
            return flag::DROP_HELD;
        }
        // A thumbnail of the wrong size counts as a change for video only.
        let decision = state.sampler.frame(pts, thumb);
        self.note(&mut state, decision)
    }

    /// No newer frame arrived in time (`stop == false`), or the stream is
    /// ending (`stop == true`): keep the held candidate.
    pub fn confirm(&self, stop: bool) -> u32 {
        let mut state = self.state();
        if state.video_disabled {
            return flag::DROP_HELD;
        }
        let decision = if stop {
            state.images.reset();
            state.sampler.boundary()
        } else {
            state.sampler.confirm()
        };
        self.note(&mut state, decision)
    }

    fn note(&self, state: &mut State, decision: Decision) -> u32 {
        let mut flags = decision.flags;
        for kept in decision.kept.into_iter().flatten() {
            self.kept.fetch_add(1, Ordering::Relaxed);
            // Bounded: an encoder that stops answering must not grow this.
            if state.scores.len() >= 64 {
                state.scores.pop_front();
            }
            state.scores.push_back(kept);
        }
        // A broken segment resumes at a keyframe. While storage stays full,
        // keyframes are asked for at most every RESYNC_US, since forcing
        // every frame to be one would only add to the load.
        if state.broken.is_some()
            && let Some(kept) = decision.kept[0]
            && state.retry.is_none_or(|at| kept.pts >= at)
        {
            flags |= flag::KEY;
            state.retry = Some(kept.pts + RESYNC_US);
        }
        flags
    }

    /// Native events: segment boundaries, lost signal, OS stops.
    pub fn event(&self, kind: u32, tick: i64, code: i64) {
        let at = if tick > 0 {
            self.source
                .run_us(tick)
                .unwrap_or_else(|| self.clock.now_us())
        } else {
            self.clock.now_us()
        };
        if self.mode.images()
            && matches!(
                kind,
                kind::RESIZE
                    | kind::SIGNAL_LOST
                    | kind::BOUNDARY
                    | kind::STOPPED
                    | kind::IMAGE_RESET
            )
        {
            let mut state = self.state();
            state.images.reset();
            if kind == kind::SIGNAL_LOST {
                state.image_ready = false;
            }
        }
        match kind {
            kind::IMAGE_UNMEASURED => self.state().images.unmeasured(),
            kind::STALE => {
                self.drops.stale.fetch_add(1, Ordering::Relaxed);
            }
            kind::RESIZE => {
                self.drops.resize.fetch_add(1, Ordering::Relaxed);
            }
            kind::DROPPED => {
                self.drops.encoder.fetch_add(1, Ordering::Relaxed);
            }
            // The OS layer flushes the held frame and the encoder first
            // (`confirm(true)`), so these only start the next segment afresh.
            kind::BOUNDARY | kind::SIGNAL_LOST => {
                let mut state = self.state();
                state.open = false;
                state.sampler.boundary();
                if kind == kind::SIGNAL_LOST {
                    state.broken.get_or_insert((at, GapReason::Signal));
                }
            }
            // One frame failed to encode: resume at the next keyframe.
            kind::ENCODER => {
                self.drops.encoder.fetch_add(1, Ordering::Relaxed);
                let mut state = self.state();
                state.open = false;
                state.broken.get_or_insert((at, GapReason::Encoder));
            }
            kind::STOPPED => {
                let mut state = self.state();
                if !std::mem::replace(&mut state.ended, true) {
                    let stopped = Event::Stopped {
                        track: self.track,
                        at,
                        reason: stop_reason(code),
                    };
                    // The only word that the window closed or permission
                    // went, and nothing calls again after it: never drop it.
                    // Nothing else is sent once `ended` is set, so it still
                    // arrives after every earlier event.
                    if let Err(TrySendError::Full(stopped)) = self.sink.try_send(stopped) {
                        let sink = self.sink.clone();
                        std::thread::spawn(move || sink.send(stopped));
                    }
                }
            }
            _ => {}
        }
    }

    /// A new encoder output format; the next sample opens a segment.
    pub fn format(&self, format: Format) {
        let mut state = self.state();
        if state.format.as_ref() != Some(&format) {
            state.format = Some(format);
            state.open = false;
        }
    }

    /// An encoded sample. It is checked against the gate once more, so an
    /// emergency stop is never queued behind samples, and handed over
    /// without blocking. A full channel breaks the segment rather than
    /// dropping frames from the middle of a group of pictures.
    pub fn sample(&self, pts: Us, key: bool, data: Vec<u8>) {
        let mut state = self.state();
        if state.video_disabled {
            return;
        }
        let change = loop {
            match state.scores.front() {
                Some(kept) if kept.pts < pts => {
                    state.scores.pop_front();
                }
                Some(kept) if kept.pts == pts => {
                    break state.scores.pop_front().map_or(0.0, |k| k.change);
                }
                _ => break 0.0,
            }
        };
        if state.ended || !self.gate.keeps(self.generation, pts) {
            self.drops.gate.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let Some(format) = state.format.clone() else {
            self.drops.encoder.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let waiting = !state.open || state.broken.is_some();
        if waiting && !key {
            self.drops.gop.fetch_add(1, Ordering::Relaxed);
            state.broken.get_or_insert((pts, GapReason::Encoder));
            return;
        }
        let mut events = Vec::with_capacity(3);
        if waiting {
            if let Some((from, reason)) = state.broken
                && let Some(span) = Span::new(from, pts)
            {
                events.push(Event::Gap {
                    track: self.track,
                    span,
                    reason,
                });
            }
            events.push(Event::Segment {
                track: self.track,
                format,
            });
        }
        events.push(Event::Sample {
            track: self.track,
            sample: EncodedSample {
                pts_us: pts,
                // Only the capture interval: a still or an idle window stays
                // on screen until the next sample, which storage reads report
                // as the duration (store `read_samples`).
                duration_us: state.sampler.mode().frame_interval_us(),
                key,
                data,
            },
            change,
        });
        for event in events {
            let gap = matches!(event, Event::Gap { .. });
            let segment = matches!(event, Event::Segment { .. });
            let sample = matches!(event, Event::Sample { .. });
            match self.sink.try_send(event) {
                // The gap, if any, went before the segment.
                Ok(()) if segment => {
                    state.broken = None;
                    state.retry = None;
                    state.open = true;
                }
                Ok(()) if sample => {
                    self.sent.fetch_add(1, Ordering::Relaxed);
                }
                // Reported up to here; a later failure reports from here.
                Ok(()) if gap => {
                    if let Some((from, _)) = &mut state.broken {
                        *from = pts;
                    }
                }
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    self.drops.full.fetch_add(1, Ordering::Relaxed);
                    state.broken.get_or_insert((pts, GapReason::Space));
                    state.open = false;
                    return;
                }
                Err(TrySendError::Disconnected(_)) => {
                    // Storage is gone; nothing more can be kept.
                    state.ended = true;
                    return;
                }
            }
        }
    }

    // Report a live interruption before its closing timestamp is known.
    // Only the complete interval goes into the persistent timeline.
    pub(super) fn interruption(&self) -> Option<GapReason> {
        self.pending_gap().map(|(_, reason)| reason)
    }

    pub(super) fn pending_gap(&self) -> Option<(Us, GapReason)> {
        self.state().broken
    }

    pub fn stats(&self) -> Stats {
        let load = |v: &AtomicU64| v.load(Ordering::Relaxed);
        Stats {
            stale: load(&self.drops.stale),
            gate: load(&self.drops.gate),
            late: load(&self.drops.late),
            full: load(&self.drops.full),
            gop: load(&self.drops.gop),
            encoder: load(&self.drops.encoder),
            resize: load(&self.drops.resize),
            kept: load(&self.kept),
            sent: load(&self.sent),
        }
    }
}

pub enum StreamAction {
    FirstFrame,
    Stop,
}

/// A running window stream. Dropping it stops the stream; the gate is the
/// immediate stop, this only releases the OS resources.
pub struct Handle {
    stream: Arc<Stream>,
    control: Box<dyn FnMut(StreamAction) + Send>,
}

impl Handle {
    pub fn new(stream: Arc<Stream>, control: Box<dyn FnMut(StreamAction) + Send>) -> Self {
        Self { stream, control }
    }

    pub(super) fn first_frame(&mut self) {
        (self.control)(StreamAction::FirstFrame);
    }

    pub fn track(&self) -> u64 {
        self.stream.track
    }

    pub fn stats(&self) -> Stats {
        self.stream.stats()
    }

    pub(crate) fn stream(&self) -> &Arc<Stream> {
        &self.stream
    }

    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        (self.control)(StreamAction::Stop);
    }
}

/// The OS capture service: a picker for one window at a time and one stream
/// per picked window.
pub trait Capture {
    /// Shows the system picker for a single window, refusing the windows of
    /// the apps in `excluded` (bundle or package ids) and of hhh itself.
    fn pick(&self, excluded: &[&str]) -> Result<Picked, CaptureError>;

    /// Release a picker result. Already discarded or consumed tokens are harmless.
    fn discard(&self, token: Token);

    /// Starts the picked window's stream, consuming the token.
    fn start(
        &self,
        token: Token,
        config: StreamConfig,
        sink: SyncSender<Event>,
    ) -> Result<Handle, CaptureError>;

    fn stop(&self, handle: Handle) {
        handle.stop();
    }
}

/// A scripted capture service for tests: fake windows draw coloured,
/// numbered frames on a fake device clock and go through the same [`Stream`]
/// calls as the OS layers. Built for tests only, so no build can pick it.
#[cfg(test)]
pub mod fake {
    use super::*;
    use crate::media::edit::{THUMB_H, THUMB_W};
    use crate::media::sampler::THUMB_LEN;
    use std::sync::atomic::AtomicBool;

    /// Device ticks per second of the fake clock.
    pub const TPS: i64 = 1_000_000;
    /// The fake device clock's reading when a stream starts.
    pub const ANCHOR: i64 = 7_000_000_000;

    /// What one fake window does with its frames, as the native layer would.
    pub struct Window {
        stream: Arc<Stream>,
        size: (u32, u32),
        held: Option<(Us, u32)>,
        since_key: u32,
        stopped: Arc<AtomicBool>,
        /// Frame numbers handed to the fake encoder, in order.
        pub encoded: Vec<u32>,
        pub first_frames: usize,
    }

    impl Window {
        /// Draws frame `number` in `colour`, `offset_us` after the stream
        /// started on the device clock, and runs it through the stream.
        pub fn frame(&mut self, offset_us: i64, colour: u8, number: u32) {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let Some(pts) = self.stream.arrive(ANCHOR + offset_us * TPS / 1_000_000) else {
                return;
            };
            let Some(layout) = self.stream.layout(self.size.0, self.size.1) else {
                return;
            };
            let thumb = draw(colour, number, &layout);
            if self.stream.inspect_image(pts, &thumb) {
                self.stream
                    .image_pixels(pts, &thumb, THUMB_W, THUMB_H, THUMB_W * 4);
            }
            let flags = self.stream.decide(pts, &thumb);
            self.apply(flags, pts, number);
        }

        /// The stream's frame timer fired with no newer frame.
        pub fn idle(&mut self) {
            let flags = self.stream.confirm(false);
            self.apply(flags, 0, 0);
        }

        fn apply(&mut self, flags: u32, pts: Us, number: u32) {
            let key = flags & flag::KEY != 0;
            if flags & flag::DROP_HELD != 0 {
                self.held = None;
            }
            if flags & flag::EMIT_HELD != 0
                && let Some((at, held)) = self.held.take()
            {
                self.encode(at, held, key);
            }
            if flags & flag::ADOPT != 0 {
                self.encode(pts, number, key);
            }
            if flags & flag::HOLD != 0 {
                self.held = Some((pts, number));
            }
        }

        /// A fake encoder with a 60-frame group of pictures.
        fn encode(&mut self, pts: Us, number: u32, key: bool) {
            if self.encoded.is_empty() {
                self.stream.format(Format {
                    avcc: vec![1, 0x64, 0, 0x28],
                    width: self.size.0,
                    height: self.size.1,
                    hardware: false,
                });
            }
            let key = key || self.since_key == 0 || self.since_key >= 60;
            self.since_key = if key { 1 } else { self.since_key + 1 };
            self.encoded.push(number);
            self.stream.sample(pts, key, number.to_le_bytes().to_vec());
        }

        fn finish(&mut self) {
            let flags = self.stream.confirm(true);
            self.apply(flags, 0, 0);
        }
    }

    /// A thumbnail in one colour with the frame number as a bar of tiles,
    /// masked the way the OS layer masks the full frame.
    fn draw(colour: u8, number: u32, layout: &Layout) -> Vec<u8> {
        let mut thumb = vec![colour; THUMB_LEN];
        for bit in 0..16 {
            if number >> bit & 1 == 1 {
                for y in 80..90 {
                    let at = (y * THUMB_W + bit * 10) * 4;
                    thumb[at..at + 40].fill(255 - colour);
                }
            }
        }
        let (w, h) = (layout.width as usize, layout.height as usize);
        for [x0, y0, x1, y1] in &layout.rects {
            for y in (*y0 as usize * THUMB_H / h)..(*y1 as usize * THUMB_H).div_ceil(h) {
                let row = y * THUMB_W * 4;
                let x0 = *x0 as usize * THUMB_W / w;
                let x1 = (*x1 as usize * THUMB_W).div_ceil(w);
                thumb[row + x0 * 4..row + x1 * 4].fill(0);
            }
        }
        thumb
    }

    #[derive(Default)]
    pub struct Fake {
        /// Results the picker returns, in order.
        pub picks: Mutex<VecDeque<Result<(), CaptureError>>>,
        /// Failures the next starts return, in order.
        pub refusals: Mutex<VecDeque<CaptureError>>,
        issued: Mutex<Vec<Token>>,
        next: AtomicU64,
        /// Windows started, by track.
        pub windows: Mutex<Vec<(u64, Arc<Mutex<Window>>)>>,
    }

    impl Fake {
        pub fn window(&self, track: u64) -> Arc<Mutex<Window>> {
            let windows = self.windows.lock().unwrap();
            let (_, window) = windows.iter().find(|(t, _)| *t == track).unwrap();
            window.clone()
        }
    }

    impl Capture for Fake {
        fn discard(&self, token: Token) {
            self.issued.lock().unwrap().retain(|&t| t != token);
        }

        fn pick(&self, _excluded: &[&str]) -> Result<Picked, CaptureError> {
            self.picks.lock().unwrap().pop_front().unwrap_or(Ok(()))?;
            let alias = self.next.fetch_add(1, Ordering::Relaxed) as u32 + 1;
            let token = Token(0x5eed_0000 + u64::from(alias));
            self.issued.lock().unwrap().push(token);
            Ok(Picked { token, app: None })
        }

        fn start(
            &self,
            token: Token,
            config: StreamConfig,
            sink: SyncSender<Event>,
        ) -> Result<Handle, CaptureError> {
            let mut issued = self.issued.lock().unwrap();
            let at = issued
                .iter()
                .position(|t| *t == token)
                .ok_or(CaptureError::Expired)?;
            issued.remove(at);
            drop(issued);
            if let Some(error) = self.refusals.lock().unwrap().pop_front() {
                return Err(error);
            }
            let track = config.track;
            let source = SourceClock::new(config.clock.now_us(), ANCHOR, TPS).unwrap();
            let stream = Arc::new(Stream::new(config, source, sink)?);
            let stopped = Arc::new(AtomicBool::new(false));
            let window = Arc::new(Mutex::new(Window {
                stream: stream.clone(),
                size: (2560, 1600),
                held: None,
                since_key: 0,
                stopped: stopped.clone(),
                encoded: Vec::new(),
                first_frames: 0,
            }));
            self.windows.lock().unwrap().push((track, window.clone()));
            let control = Box::new(move |action| {
                if matches!(action, StreamAction::FirstFrame) {
                    window.lock().unwrap().first_frames += 1;
                    return;
                }
                let mut window = window.lock().unwrap();
                window.finish();
                stopped.store(true, Ordering::Release);
            });
            Ok(Handle::new(stream, control))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Fake, TPS};
    use super::*;
    use crate::media::run::Run;
    use std::sync::mpsc::{Receiver, sync_channel};

    fn config(
        track: u64,
        gate: Arc<Gate>,
        generation: u64,
        clock: RunClock,
        mode: Mode,
    ) -> StreamConfig {
        StreamConfig {
            track,
            mode,
            masks: vec![Mask {
                x: 0.0,
                y: 0.0,
                width: 0.25,
                height: 0.1,
            }],
            gate,
            generation,
            clock,
        }
    }

    /// The run time of the fake device clock's anchor.
    fn clock_anchor(handle: &Handle) -> Us {
        handle.stream.source.run_us(fake::ANCHOR).unwrap()
    }

    fn drain(rx: &Receiver<Event>) -> Vec<Event> {
        rx.try_iter().collect()
    }

    fn samples(events: &[Event], track: u64) -> Vec<(Us, bool)> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Sample {
                    track: t, sample, ..
                } if *t == track => Some((sample.pts_us, sample.key)),
                _ => None,
            })
            .collect()
    }

    #[cfg(windows)]
    #[test]
    fn wgc_quiet_window_keeps_image_reference_until_a_real_interruption() {
        for mode in [Mode::Images, Mode::ImagesInterval(10)] {
            let fake = Fake::default();
            let (tx, _rx) = sync_channel(16);
            let handle = fake
                .start(
                    fake.pick(&[]).unwrap().token,
                    config(1, Arc::new(Gate::open(0, 1)), 1, RunClock::start(0), mode),
                    tx,
                )
                .unwrap();
            let stream = handle.stream();
            let window = fake.window(1);
            window.lock().unwrap().frame(0, 10, 0);
            assert!(stream.image_idle());
            stream.event(kind::SIGNAL_LOST, fake::ANCHOR + 8_000_000, 0);
            assert!(!stream.image_idle());
            window.lock().unwrap().frame(9_000_000, 10, 1);
            assert!(stream.image_idle());
            stream.disable_images();
            assert!(!stream.image_idle());
        }
    }

    #[test]
    fn discarded_picker_cannot_start_and_a_gap_requires_another_baseline() {
        let fake = Fake::default();
        let (tx, rx) = sync_channel(8);
        let make = || {
            config(
                1,
                Arc::new(Gate::open(0, 1)),
                1,
                RunClock::start(0),
                Mode::Images,
            )
        };
        let token = fake.pick(&[]).unwrap().token;
        fake.discard(token);
        fake.discard(token);
        assert!(matches!(
            fake.start(token, make(), tx.clone()),
            Err(CaptureError::Expired)
        ));
        let token = fake.pick(&[]).unwrap().token;
        let handle = fake.start(token, make(), tx).unwrap();
        fake.discard(token);
        let window = fake.window(1);
        let mut w = window.lock().unwrap();
        w.frame(0, 10, 0);
        w.frame(250_000, 10, 1);
        assert_eq!(drain(&rx), [Event::ImageReady { track: 1 }]);
        handle
            .stream()
            .event(kind::SIGNAL_LOST, fake::ANCHOR + 500_000, 0);
        assert_eq!(handle.stream().interruption(), Some(GapReason::Signal));
        w.frame(5_000_000, 10, 1);
        w.frame(10_000_000, 10, 1);
        assert_eq!(handle.stream().interruption(), None);
        assert_eq!(drain(&rx), [Event::ImageReady { track: 1 }]);
    }

    #[test]
    fn one_stream_can_select_an_image_before_the_second_interval_sample() {
        let fake = Fake::default();
        let (tx, rx) = sync_channel(16);
        let gate = Arc::new(Gate::open(0, 31));
        let mode = Mode::ImagesInterval(10);
        assert_eq!(mode.frame_interval_us(), 250_000);
        assert!(!Mode::ImagesInterval(4).is_valid());
        let handle = fake
            .start(
                fake.pick(&[]).unwrap().token,
                config(1, gate, 31, RunClock::start(0), mode),
                tx,
            )
            .unwrap();
        let anchor = clock_anchor(&handle);
        let w = fake.window(1);
        let mut win = w.lock().unwrap();
        win.frame(0, 10, 0);
        win.frame(250_000, 10, 1);
        win.frame(3_250_000, 10, 1);
        assert_eq!(win.encoded, [0]);
        assert!(matches!(rx.try_recv(), Ok(Event::Segment { .. })));
        let Event::Sample { sample, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(sample.duration_us, 10_000_000);
        let Event::Image {
            track,
            generation,
            pts,
            png,
        } = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
        else {
            panic!()
        };
        assert_eq!((track, generation, pts), (1, 31, anchor + 250_000));
        assert!(png.starts_with(b"\x89PNG"));
        assert!(handle.stream().image_pending(pts));
        handle.stream().image_committed(pts);
        assert!(!handle.stream().image_pending(pts));
        win.frame(10_000_000, 10, 1);
        assert_eq!(win.encoded, [0, 1]);
        drop(win);
        handle.stop();
        assert_eq!(samples(&drain(&rx), 1), [(anchor + 10_000_000, true)]);
    }

    #[test]
    fn images_only_never_encode_video_and_discard_unconfirmed_candidates() {
        for revoke in [false, true] {
            let fake = Fake::default();
            let (tx, rx) = sync_channel(16);
            let gate = Arc::new(Gate::open(0, 7));
            let handle = fake
                .start(
                    fake.pick(&[]).unwrap().token,
                    config(1, gate.clone(), 7, RunClock::start(0), Mode::Images),
                    tx,
                )
                .unwrap();
            let w = fake.window(1);
            {
                let mut win = w.lock().unwrap();
                win.frame(0, 10, 0);
                win.frame(250_000, 10, 1);
                if revoke {
                    gate.revoke(500_000);
                    win.frame(3_250_000, 10, 1);
                }
            }
            handle.stop();
            assert!(w.lock().unwrap().encoded.is_empty());
            assert_eq!(drain(&rx), [Event::ImageReady { track: 1 }]);
        }
    }

    #[test]
    fn output_size_keeps_aspect_without_upscaling() {
        assert_eq!(output_size(3840, 2160), Some((1920, 1080)));
        assert_eq!(output_size(2560, 1600), Some((1728, 1080)));
        assert_eq!(output_size(1080, 1920), Some((1080, 1920)));
        assert_eq!(output_size(2160, 3840), Some((1080, 1920)));
        assert_eq!(output_size(641, 463), Some((640, 462)));
        assert_eq!(output_size(5000, 500), Some((1920, 192)));
        assert_eq!(output_size(1, 900), None);
    }

    #[test]
    fn masks_round_outward_to_even_pixels() {
        let mask = Mask {
            x: 0.1,
            y: 0.33,
            width: 0.2,
            height: 0.01,
        };
        // 0.1×1001 = 100.1 → 100; 0.3×1001 = 300.3 → 301 → 302.
        assert_eq!(mask.pixels(1001, 101), [100, 32, 302, 36]);
        let all = Mask {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        assert_eq!(all.pixels(640, 462), [0, 0, 640, 462]);
        assert!(
            !Mask {
                x: 0.9,
                y: 0.0,
                width: 0.2,
                height: 0.5
            }
            .is_valid()
        );
        assert!(
            !Mask {
                x: f32::NAN,
                y: 0.0,
                width: 0.2,
                height: 0.5
            }
            .is_valid()
        );
    }

    #[test]
    fn mask_rects_cover_content_shifted_by_the_fit_slack() {
        let (tx, _rx) = sync_channel(1);
        let stream = Stream::new(
            config(
                1,
                Arc::new(Gate::open(0, 1)),
                1,
                RunClock::start(0),
                Mode::Normal,
            ),
            SourceClock::new(0, 0, TPS).unwrap(),
            tx,
        )
        .unwrap();
        // 0.25×640 = 160 is already even: without slack a picture moved by
        // up to two pixels would show past the mask.
        let layout = stream.layout(640, 360).unwrap();
        let [_, _, _, bottom] = stream.masks[0].pixels(640, 360);
        assert_eq!(layout.rects, vec![[0, 0, 162, bottom + 2]]);
        // Never past the frame.
        assert_eq!(stream.layout(2, 2).unwrap().rects, vec![[0, 0, 2, 2]]);
        let slack = FIT_SLACK;
        assert_eq!(slack % 2, 0, "rectangles stay even for 4:2:0 chroma");
    }

    #[test]
    fn stop_codes_map_to_track_reasons() {
        assert_eq!(stop_reason(-3815), Some(GapReason::Target));
        assert_eq!(stop_reason(-3801), Some(GapReason::Permission));
        assert_eq!(stop_reason(-3817), None);
        assert_eq!(stop_reason(-12903), Some(GapReason::Encoder));
        assert_eq!(stop_reason(-1), Some(GapReason::Signal));
    }

    #[test]
    fn tokens_are_used_once_and_bad_settings_are_refused() {
        let fake = Fake::default();
        let clock = RunClock::start(0);
        let gate = Arc::new(Gate::open(0, 7));
        let (tx, _rx) = sync_channel(8);
        let picked = fake.pick(&[]).unwrap();
        assert_eq!(picked.token, Token(0x5eed_0001));
        let mut bad = config(1, gate.clone(), 7, clock, Mode::Interval(3));
        assert_eq!(
            fake.start(picked.token, bad, tx.clone()).err(),
            Some(CaptureError::Invalid)
        );
        bad = config(1, gate.clone(), 7, clock, Mode::Smart);
        bad.masks = vec![bad.masks[0]; MAX_MASKS + 1];
        let picked = fake.pick(&[]).unwrap();
        assert_eq!(
            fake.start(picked.token, bad, tx.clone()).err(),
            Some(CaptureError::Invalid)
        );
        let picked = fake.pick(&[]).unwrap();
        let handle = fake.start(
            picked.token,
            config(1, gate.clone(), 7, clock, Mode::Smart),
            tx.clone(),
        );
        assert!(handle.is_ok());
        assert_eq!(
            fake.start(picked.token, config(2, gate, 7, clock, Mode::Smart), tx)
                .err(),
            Some(CaptureError::Expired)
        );
        fake.picks
            .lock()
            .unwrap()
            .push_back(Err(CaptureError::Cancelled));
        assert_eq!(fake.pick(&[]).err(), Some(CaptureError::Cancelled));
    }

    #[test]
    fn two_windows_record_independently_and_stopping_one_keeps_the_other() {
        let fake = Arc::new(Fake::default());
        let clock = RunClock::start(1_700_000_000_000);
        let mut run = Run::default();
        let (tx, rx) = sync_channel(4096);
        let mut handles = Vec::new();
        for _ in 0..2 {
            let track = run.add(clock.now_us()).unwrap();
            let picked = fake.pick(&[]).unwrap();
            let config = config(
                track.id,
                track.gate.clone(),
                track.generation,
                clock,
                Mode::Normal,
            );
            handles.push(fake.start(picked.token, config, tx.clone()).unwrap());
        }
        let (first, second) = (handles[0].track(), handles[1].track());
        // Each window runs on its own thread with its own colour.
        let threads: Vec<_> = [(first, 40u8), (second, 200u8)]
            .into_iter()
            .map(|(track, colour)| {
                let window = fake.window(track);
                std::thread::spawn(move || {
                    for n in 0..90 {
                        window.lock().unwrap().frame(n * 33_333, colour, n as u32);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let both: Vec<_> = rx.try_iter().collect();
        // Each window opened its own segment on a keyframe; the fake GOP
        // restarts every 60 frames.
        for track in [first, second] {
            let kept = samples(&both, track);
            assert_eq!(kept.len(), 90);
            assert!(kept[0].1);
            assert_eq!(kept.iter().filter(|(_, key)| *key).count(), 2);
        }
        let segments = both
            .iter()
            .filter(|e| matches!(e, Event::Segment { .. }))
            .count();
        assert_eq!(segments, 2);
        // Stats are per window.
        assert_eq!(handles[0].stats().sent, 90);
        // Stop the first window just after its last frame so far.
        let stop = samples(&both, first)
            .iter()
            .map(|(pts, _)| pts + 1)
            .max()
            .unwrap();
        run.stop_track(first, stop);
        handles.remove(0).stop();
        for n in 90..180 {
            fake.window(first)
                .lock()
                .unwrap()
                .frame(n * 33_333, 40, n as u32);
            fake.window(second)
                .lock()
                .unwrap()
                .frame(n * 33_333, 200, n as u32);
        }
        let events = drain(&rx);
        let one = samples(&events, first);
        let two = samples(&events, second);
        assert_eq!(one.len(), 0, "nothing after the stop");
        assert_eq!(two.len(), 90, "the other window keeps recording");
        assert_eq!(handles[0].stats().sent, 180);
        assert_eq!(fake.window(first).lock().unwrap().encoded.len(), 90);
    }

    #[test]
    fn late_and_out_of_order_frames_are_dropped() {
        let fake = Fake::default();
        let clock = RunClock::start(0);
        let gate = Arc::new(Gate::open(0, 3));
        let (tx, rx) = sync_channel(64);
        let picked = fake.pick(&[]).unwrap();
        let handle = fake
            .start(picked.token, config(1, gate, 3, clock, Mode::Normal), tx)
            .unwrap();
        let window = fake.window(1);
        let mut window = window.lock().unwrap();
        window.frame(100_000, 9, 1);
        window.frame(50_000, 9, 2); // out of order
        window.frame(100_000, 9, 3); // repeated time
        window.frame(-10, 9, 4); // before the anchor
        std::thread::sleep(std::time::Duration::from_millis(1_150));
        window.frame(120_000, 9, 5); // over a second old on arrival
        window.frame(1_200_000, 9, 6);
        assert_eq!(handle.stats().late, 4);
        assert_eq!(window.encoded, vec![1, 6]);
        assert_eq!(samples(&drain(&rx), 1).len(), 2);
    }

    #[test]
    fn emergency_stop_is_not_queued_behind_a_full_channel() {
        let fake = Fake::default();
        let clock = RunClock::start(0);
        let mut run = Run::default();
        let track = run.add(0).unwrap();
        let (id, gate, generation) = (track.id, track.gate.clone(), track.generation);
        let (tx, rx) = sync_channel(3);
        let picked = fake.pick(&[]).unwrap();
        let handle = fake
            .start(
                picked.token,
                config(id, gate.clone(), generation, clock, Mode::Normal),
                tx,
            )
            .unwrap();
        let window = fake.window(id);
        for n in 0..40 {
            window.lock().unwrap().frame(n * 33_333, 10, n as u32);
        }
        // Storage stalled: the channel is full and frames keep coming.
        let stats = handle.stats();
        assert!(stats.full > 0 && stats.gop > 0, "{stats:?}");
        // The stop is one atomic store, whatever the queues hold.
        let stop = 39 * 33_333 + clock_anchor(&handle);
        run.stop_track(id, stop);
        let before = handle.stats();
        // Storage drains; nothing at or after the stop may follow, even with
        // room in the channel again.
        drain(&rx);
        for n in 40..200 {
            window.lock().unwrap().frame(n * 33_333, 10, n as u32);
        }
        // A sample encoded before the stop but handed over after it.
        handle.stream.sample(stop, true, vec![1]);
        let after = drain(&rx);
        assert!(samples(&after, id).is_empty(), "{after:?}");
        assert_eq!(handle.stats().gate, before.gate + 161);
        // Before the stop, the hand-off still keeps; a revoke drops even that.
        handle.stream.sample(stop - 1, true, vec![1]);
        assert_eq!(samples(&drain(&rx), id).len(), 1);
        run.revoke_track(id, stop);
        handle.stream.sample(stop - 2, true, vec![1]);
        assert!(drain(&rx).is_empty());
        assert!(!gate.keeps(generation, stop - 1));
    }

    #[test]
    fn a_full_channel_breaks_the_segment_and_resumes_on_a_keyframe() {
        let fake = Fake::default();
        let clock = RunClock::start(0);
        let gate = Arc::new(Gate::open(0, 5));
        let (tx, rx) = sync_channel(4);
        let picked = fake.pick(&[]).unwrap();
        let handle = fake
            .start(picked.token, config(1, gate, 5, clock, Mode::Normal), tx)
            .unwrap();
        let window = fake.window(1);
        let mut events = Vec::new();
        for n in 0..30 {
            window.lock().unwrap().frame(n * 33_333, 10, n as u32);
            // Storage reads only every tenth frame.
            if n % 10 == 9 {
                events.extend(drain(&rx));
            }
        }
        events.extend(drain(&rx));
        // Within a segment the samples are contiguous: every break is
        // reported as a gap and followed by a segment and a keyframe.
        let mut expect_key = false;
        let mut gaps = 0;
        for event in &events {
            match event {
                Event::Gap { reason, span, .. } => {
                    assert_eq!(*reason, GapReason::Space);
                    assert!(span.len() > 0);
                    gaps += 1;
                }
                Event::Segment { .. } => expect_key = true,
                Event::Sample { sample, .. } => {
                    if expect_key {
                        assert!(sample.key);
                    }
                    expect_key = false;
                }
                Event::Stopped { .. } | Event::ImageReady { .. } | Event::Image { .. } => {}
            }
        }
        assert!(gaps >= 2, "{events:?}");
        let stats = handle.stats();
        assert!(stats.full >= 2 && stats.sent >= 6, "{stats:?}");
    }

    #[test]
    fn smart_mode_through_the_service_keeps_changes_only() {
        let fake = Fake::default();
        let clock = RunClock::start(0);
        let gate = Arc::new(Gate::open(0, 9));
        let (tx, rx) = sync_channel(64);
        let picked = fake.pick(&[]).unwrap();
        let handle = fake
            .start(picked.token, config(1, gate, 9, clock, Mode::Smart), tx)
            .unwrap();
        let window = fake.window(1);
        {
            let mut window = window.lock().unwrap();
            // Same picture and number for 5 s, then a new colour held 2 s;
            // the last change gets no newer frame and is confirmed by timer.
            for n in 0..20 {
                window.frame(n * 250_000, 30, 1);
            }
            for n in 20..28 {
                window.frame(n * 250_000, 220, 1);
            }
            window.frame(28 * 250_000, 120, 1);
            window.idle();
        }
        let events = drain(&rx);
        let kept = samples(&events, 1);
        assert_eq!(
            kept.iter().map(|(pts, _)| *pts).collect::<Vec<_>>(),
            vec![kept[0].0, kept[0].0 + 5_000_000, kept[0].0 + 7_000_000,]
        );
        assert!(kept.iter().all(|(_, key)| *key));
        let change = events.iter().find_map(|e| match e {
            Event::Sample { sample, change, .. } if sample.pts_us == kept[1].0 => Some(*change),
            _ => None,
        });
        assert!(change.unwrap() > 0.5);
        drop(handle);
        assert_eq!(window.lock().unwrap().encoded.len(), 3);
        let _ = TPS;
    }

    #[test]
    fn os_stops_and_lost_signal_become_gaps_and_reasons() {
        let fake = Fake::default();
        let clock = RunClock::start(0);
        let gate = Arc::new(Gate::open(0, 2));
        let (tx, rx) = sync_channel(64);
        let picked = fake.pick(&[]).unwrap();
        let handle = fake
            .start(picked.token, config(1, gate, 2, clock, Mode::Normal), tx)
            .unwrap();
        let window = fake.window(1);
        let stream = handle.stream.clone();
        window.lock().unwrap().frame(0, 1, 0);
        window.lock().unwrap().frame(33_333, 1, 1);
        stream.event(kind::SIGNAL_LOST, fake::ANCHOR + 50_000, 0);
        assert_eq!(stream.interruption(), Some(GapReason::Signal));
        window.lock().unwrap().frame(900_000, 1, 2);
        assert_eq!(stream.interruption(), None);
        stream.event(kind::STOPPED, 0, -3815);
        window.lock().unwrap().frame(950_000, 1, 3);
        let events = drain(&rx);
        let gap = events.iter().find_map(|e| match e {
            Event::Gap { span, reason, .. } => Some((*span, *reason)),
            _ => None,
        });
        let (span, reason) = gap.unwrap();
        assert_eq!(reason, GapReason::Signal);
        assert_eq!(span.len(), 850_000);
        assert!(matches!(
            events.last(),
            Some(Event::Stopped {
                reason: Some(GapReason::Target),
                ..
            })
        ));
        let kept = samples(&events, 1);
        assert_eq!(kept.len(), 3);
        assert!(kept[2].1, "the frame after the gap opens a segment");
    }

    #[test]
    fn an_os_stop_reaches_storage_even_through_a_full_channel() {
        let fake = Fake::default();
        let clock = RunClock::start(0);
        let gate = Arc::new(Gate::open(0, 3));
        let (tx, rx) = sync_channel(2);
        let picked = fake.pick(&[]).unwrap();
        let handle = fake
            .start(picked.token, config(1, gate, 3, clock, Mode::Normal), tx)
            .unwrap();
        let window = fake.window(1);
        for n in 0..10 {
            window.lock().unwrap().frame(n * 33_333, 10, n as u32);
        }
        assert!(handle.stats().full > 0, "storage stalled");
        // The window closes while storage is still stalled.
        handle.stream.event(kind::STOPPED, 0, -3815);
        let mut events = Vec::new();
        while let Ok(event) = rx.recv_timeout(std::time::Duration::from_secs(5)) {
            let last = matches!(event, Event::Stopped { .. });
            events.push(event);
            if last {
                break;
            }
        }
        assert!(
            matches!(
                events.last(),
                Some(Event::Stopped {
                    reason: Some(GapReason::Target),
                    ..
                })
            ),
            "{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Stopped { .. }))
                .count(),
            1
        );
    }
}
