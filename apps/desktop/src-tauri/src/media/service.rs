//! The media subsystem: one named thread that owns every project's media
//! store, the window streams and their writers.
//!
//! The tracking thread never waits on it. What both sides need at once
//! lives in [`Shared`]: each project's window gates, which a stop closes
//! synchronously before any slower work, and the status map the state poll
//! reads. Everything else reaches the thread through a bounded channel, in
//! the request/reply style of the tracking host. Capture callbacks hand
//! encoded samples to a second bounded channel the thread drains; render,
//! export and playback read through their own store connections on worker
//! threads.

use super::capture::{self, Capture, CaptureError, Event, Handle, StreamConfig, Token};
use super::clock::{RunClock, Span, Us};
use super::commands::{
    Affected, AutoTimelapse, Gap, Layout, Marker, MediaStatus, Mode, PAGE_LIMIT, Page, Picked,
    Range, Render, RenderStatus, Started, Stopped, Support, Track, TrackStatus, WindowName,
};
use super::gate::Gate;
use super::hub::Saved;
use super::jobs::{self, BuildSettings, Renderer};
use super::run::{GapReason, next_generation, subtract};
use super::sampler;
use super::store::{
    self, EncodedSample, JobState, LinkBasis, MarkerWrite, RunDetail, RunState, SegmentIndex,
    SegmentWrite, Store, TrackDetail,
};
use super::timeline::{self, MarkerSource, TrackRange};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, &'static str>;

/// Opens a project's store: `(media dir, history database, project id)`.
/// The app reads the project's existing key; tests pass a fixed one.
pub type Opener = Box<dyn Fn(&Path, &Path, &str) -> Result<Store> + Send>;
type Indicator = Box<dyn FnMut(Option<u64>, bool, bool) + Send>;
pub type Capturer = Arc<dyn Capture + Send + Sync>;

/// The consent revision the screen shows. A start with another is refused.
pub const CONSENT: u32 = 1;
/// Windows one run may record at once.
pub const MAX_WINDOWS: usize = 4;
/// A buffered segment is closed at its next keyframe after this long.
const SEGMENT: Duration = Duration::from_secs(10);
/// A buffer this large closes at once, whatever its age.
const SEGMENT_BYTES: usize = 64 << 20;
/// Encoded samples waiting for the writer, for every window together.
const EVENTS: usize = 512;
/// Late samples a stop still waits for before the run is sealed.
const DRAIN: Duration = Duration::from_millis(250);
/// Requests remembered to answer a retry with the first answer.
const REQUESTS: usize = 64;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// ---- shared with the tracking thread, the tray and the state poll ----

#[derive(Default)]
struct Registry {
    /// Raised by every block, so a start checked before it is refused.
    epochs: BTreeMap<String, u64>,
    /// Raised by every emergency stop, for every project at once, so a
    /// start checked before it is refused even if its run was not open yet.
    stops: u64,
    /// Open gates with the clock of their run, closed at "now" on a block.
    gates: BTreeMap<String, Vec<(Arc<Gate>, RunClock)>>,
    /// Projects with a run the writer still has open.
    open: BTreeSet<String>,
    /// The latest work session with media, by project: saves it confirms,
    /// even just after a stop, are passed on as markers.
    sessions: BTreeMap<String, String>,
}

#[derive(Default)]
pub struct Shared {
    registry: Mutex<Registry>,
    statuses: Mutex<BTreeMap<String, MediaStatus>>,
    /// The app is quitting: runs are sealed without starting a timelapse.
    exiting: AtomicBool,
    /// Set by [`Service::shutdown`]; the writer checks it every turn, so a
    /// full channel cannot lose it.
    quit: Mutex<Option<mpsc::Sender<()>>>,
}

impl Registry {
    /// Both counts only grow, so their sum is unchanged only while
    /// neither changed.
    fn epoch(&self, project: &str) -> u64 {
        self.epochs.get(project).copied().unwrap_or(0) + self.stops
    }
}

impl Shared {
    /// The project's block count together with the emergency stops.
    pub fn epoch(&self, project: &str) -> u64 {
        lock(&self.registry).epoch(project)
    }

    /// Closes every gate of a project at once. Returns whether a run was
    /// open, so its writer should seal it.
    pub fn block(&self, project: &str) -> bool {
        let mut registry = lock(&self.registry);
        *registry.epochs.entry(project.to_owned()).or_default() += 1;
        for (gate, clock) in registry.gates.remove(project).unwrap_or_default() {
            gate.close(clock.now_us());
        }
        registry.open.remove(project)
    }

    /// The emergency stop: every gate of every project, with no queue in
    /// between. Returns the projects whose runs need sealing.
    pub fn stop_all(&self) -> Vec<String> {
        let mut registry = lock(&self.registry);
        let projects: Vec<String> = registry
            .gates
            .keys()
            .chain(registry.open.iter())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        registry.stops += 1;
        for (_, gates) in std::mem::take(&mut registry.gates) {
            for (gate, clock) in gates {
                gate.close(clock.now_us());
            }
        }
        std::mem::take(&mut registry.open);
        projects
    }

    pub fn statuses(&self) -> BTreeMap<String, MediaStatus> {
        lock(&self.statuses).clone()
    }

    fn is_open(&self, project: &str) -> bool {
        lock(&self.registry).open.contains(project)
    }

    fn session(&self, project: &str) -> Option<String> {
        lock(&self.registry).sessions.get(project).cloned()
    }

    /// Opens a run's gate only if nothing blocked the project since the
    /// caller checked it at `epoch`.
    fn admit(
        &self,
        project: &str,
        session: &str,
        epoch: u64,
        gate: Arc<Gate>,
        clock: RunClock,
    ) -> bool {
        let mut registry = lock(&self.registry);
        if registry.epoch(project) != epoch {
            return false;
        }
        registry.open.insert(project.to_owned());
        registry
            .sessions
            .insert(project.to_owned(), session.to_owned());
        registry
            .gates
            .entry(project.to_owned())
            .or_default()
            .push((gate, clock));
        true
    }

    #[cfg(test)]
    pub(crate) fn admit_for_test(
        &self,
        project: &str,
        session: &str,
        epoch: u64,
        gate: Arc<Gate>,
        clock: RunClock,
    ) -> bool {
        self.admit(project, session, epoch, gate, clock)
    }

    fn forget_gate(&self, project: &str, gate: &Arc<Gate>) {
        if let Some(gates) = lock(&self.registry).gates.get_mut(project) {
            gates.retain(|(g, _)| !Arc::ptr_eq(g, gate));
        }
    }

    fn close_run(&self, project: &str) {
        let mut registry = lock(&self.registry);
        registry.open.remove(project);
        for (gate, clock) in registry.gates.remove(project).unwrap_or_default() {
            gate.close(clock.now_us());
        }
    }
}

pub enum Msg {
    Call(Box<dyn FnOnce(&mut Media) + Send>),
    /// A project's gates were closed; seal its run.
    Finalize(String, GapReason),
    Saved(Saved),
    Render(jobs::Note),
    /// Wakes the writer to see [`Shared::quit`].
    Shutdown,
}

/// What the tracking thread holds: the gates and a way to wake the writer.
/// Every call returns at once.
#[derive(Clone)]
pub struct Link {
    shared: Arc<Shared>,
    tx: SyncSender<Msg>,
}

impl Link {
    pub fn block(&self, project: &str, reason: GapReason) {
        if self.shared.block(project) {
            // The writer also notices a closed run on its own next turn.
            let _ = self.tx.try_send(Msg::Finalize(project.to_owned(), reason));
        }
    }

    pub fn saved(&self, saved: Saved) {
        if self.shared.session(&saved.project).as_deref() == Some(saved.session.as_str()) {
            let _ = self.tx.try_send(Msg::Saved(saved));
        }
    }

    pub fn epoch(&self, project: &str) -> u64 {
        self.shared.epoch(project)
    }

    pub fn stop_all(&self) {
        for project in self.shared.stop_all() {
            let _ = self.tx.try_send(Msg::Finalize(project, GapReason::Paused));
        }
    }

    #[cfg(test)]
    pub(crate) fn test(shared: Arc<Shared>, tx: SyncSender<Msg>) -> Self {
        Self { shared, tx }
    }
}

/// The handle Tauri manages. Without capture support it starts no thread
/// and every write answers why.
pub struct Service {
    link: Option<Link>,
    shared: Arc<Shared>,
    capture: Option<Capturer>,
    reason: Option<&'static str>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

pub struct Setup {
    pub records: PathBuf,
    pub open: Opener,
    pub capture: Option<Capturer>,
    pub renderer: Option<Renderer>,
    /// Why recording is not offered, if it is not.
    pub reason: Option<&'static str>,
}

impl Service {
    /// A service that records nothing, for builds without the feature.
    pub fn inert(reason: &'static str) -> Self {
        Self {
            link: None,
            shared: Arc::default(),
            capture: None,
            reason: Some(reason),
            thread: Mutex::new(None),
        }
    }

    pub fn launch(setup: Setup) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::sync_channel::<Msg>(64);
        let (events_tx, events_rx) = mpsc::sync_channel::<Event>(EVENTS);
        let capture = setup.capture.clone();
        let reason = setup.reason;
        let mut media = Media {
            shared: shared.clone(),
            records: setup.records,
            open: setup.open,
            capture: setup.capture,
            renderer: setup.renderer,
            events: events_tx,
            events_rx,
            tx: tx.clone(),
            stores: HashMap::new(),
            runs: BTreeMap::new(),
            ended: VecDeque::new(),
            tokens: Vec::new(),
            names: VecDeque::new(),
            requests: VecDeque::new(),
            render: None,
            rendering: BTreeMap::new(),
            tasks: 0,
            last_render: BTreeMap::new(),
            player: None,
            indicator: None,
            published: Instant::now(),
            dirty: false,
        };
        let thread = std::thread::Builder::new()
            .name("hhh-media".into())
            .spawn(move || media.serve(rx))?;
        Ok(Self {
            link: Some(Link {
                shared: shared.clone(),
                tx,
            }),
            shared,
            capture,
            reason,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn link(&self) -> Option<Link> {
        self.link.clone()
    }

    pub fn statuses(&self) -> BTreeMap<String, MediaStatus> {
        self.shared.statuses()
    }

    #[cfg(test)]
    pub fn on_recording(&self, mut update: impl FnMut(Option<u64>) + Send + 'static) -> Result<()> {
        self.on_capture(move |seconds, _, _| update(seconds))
    }

    /// Observe elapsed seconds on the existing status cadence. Never wait
    /// on the UI from this callback: the writer also processes stops.
    pub fn on_capture(
        &self,
        mut update: impl FnMut(Option<u64>, bool, bool) + Send + 'static,
    ) -> Result<()> {
        self.call(move |m| {
            let mut previous = (None, false, false);
            m.indicator = Some(Box::new(move |seconds, images, video| {
                if previous != (seconds, images, video) {
                    previous = (seconds, images, video);
                    update(seconds, images, video);
                }
            }));
            Ok(())
        })
    }

    pub fn support(&self) -> Support {
        Support {
            built: super::BUILT,
            available: self.reason.is_none() && self.link.is_some(),
            reason: self.reason,
            modes: vec![Mode::Smart, Mode::Interval, Mode::Normal],
            max_windows: MAX_WINDOWS as u32,
            intervals: sampler::INTERVALS.iter().map(|&s| u32::from(s)).collect(),
        }
    }

    /// The picker, when recording is offered.
    pub fn capture(&self) -> Result<Capturer> {
        match (&self.capture, self.reason) {
            (Some(capture), None) => Ok(capture.clone()),
            (_, reason) => Err(reason.unwrap_or("unsupported")),
        }
    }

    pub fn running(&self) -> bool {
        self.link.is_some()
    }

    /// Runs `action` on the media thread and waits for its answer.
    pub fn call<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Media) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.send(action)?.recv().map_err(|_| "worker")?
    }

    /// [`Self::call`] that waits at most `wait`, for optional reads that
    /// must not hold up their caller. A late answer is dropped.
    pub fn call_timeout<T: Send + 'static>(
        &self,
        wait: Duration,
        action: impl FnOnce(&mut Media) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.send(action)?.recv_timeout(wait).map_err(|_| "busy")?
    }

    fn send<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Media) -> Result<T> + Send + 'static,
    ) -> Result<Receiver<Result<T>>> {
        let link = self
            .link
            .as_ref()
            .ok_or(self.reason.unwrap_or("unsupported"))?;
        let (tx, rx) = mpsc::channel();
        link.tx
            .try_send(Msg::Call(Box::new(move |media| {
                let _ = tx.send(action(media));
            })))
            .map_err(|_| "busy")?;
        Ok(rx)
    }

    /// Closes every gate at once, then lets the writer seal what it has.
    pub fn stop_all(&self) {
        if let Some(link) = &self.link {
            link.stop_all();
        }
    }

    /// The first step at exit: every gate closes, and the runs are sealed
    /// without starting a timelapse.
    pub fn stop_for_exit(&self) {
        self.shared.exiting.store(true, Ordering::Release);
        self.stop_all();
    }

    /// At exit: stop every window and wait briefly for the writer.
    pub fn shutdown(&self) {
        self.stop_for_exit();
        let Some(link) = &self.link else { return };
        let Some(thread) = lock(&self.thread).take() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        *lock(&self.shared.quit) = Some(tx);
        // Only a wake-up: when the channel is full the writer is busy and
        // sees the request on its next turn anyway. A writer that is gone,
        // after a panic, will never answer, so exit does not wait for it.
        let gone = thread.is_finished()
            || matches!(
                link.tx.try_send(Msg::Shutdown),
                Err(TrySendError::Disconnected(_))
            );
        if !gone {
            let _ = rx.recv_timeout(Duration::from_secs(3));
        }
        if thread.is_finished() {
            let _ = thread.join();
        }
    }
}

/// Only start a media thread when both the build and OS support window recording.
pub fn launch(records: &Path) -> std::io::Result<Service> {
    #[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
    {
        if !platform_supported() {
            return Ok(Service::inert("unsupported"));
        }
        Service::launch(Setup {
            records: records.to_path_buf(),
            // Never creates a key: a project without one records nothing.
            open: Box::new(|dir, db, project| {
                Store::open(dir, hhh_core::vault::existing_project_key(db)?, project)
            }),
            capture: Some(Arc::new(super::native_capture::Platform)),
            renderer: Some(native_renderer()),
            reason: None,
        })
    }
    #[cfg(not(all(any(windows, target_os = "macos"), feature = "screen-recording")))]
    {
        let _ = records;
        Ok(Service::inert("unsupported"))
    }
}

/// Native rendering and verification, as the app runs them.
#[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
pub(super) fn native_renderer() -> Renderer {
    Renderer {
        engine: |output| {
            Ok(Box::new(super::native_render::Native::new(output)?)
                as Box<dyn super::render::Engine>)
        },
        probe: || Box::new(super::native_render::NativeProbe::default()),
    }
}

#[cfg(all(windows, feature = "screen-recording"))]
fn platform_supported() -> bool {
    super::native_capture::supported()
}

/// The picker can confirm which window was picked from macOS 15.2 on.
#[cfg(all(target_os = "macos", feature = "screen-recording"))]
fn platform_supported() -> bool {
    let mut buffer = [0u8; 32];
    let mut len = buffer.len();
    // SAFETY: the name is NUL-terminated and the buffer outlives the call.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        return false;
    }
    let text = String::from_utf8_lossy(&buffer[..len.min(buffer.len())]);
    let mut parts = text
        .trim_end_matches('\0')
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    (major, minor) >= (15, 2)
}

// ---- the media thread ----

#[derive(Clone)]
pub struct Preparation {
    pub owner: String,
    pub request: String,
    pub options: crate::runtime::RecordingOptions,
}
pub struct PickGuard(pub Option<Capturer>, pub Token);
impl Drop for PickGuard {
    fn drop(&mut self) {
        if let Some(capture) = self.0.as_ref() {
            capture.discard(self.1);
        }
    }
}

struct Pending {
    _release: PickGuard,
    active_owner: Option<String>,
    prepare: Option<Preparation>,
    armed: bool,
    epoch: u64,
    token: String,
    capture: Token,
    project: String,
    session: String,
    scope: u64,
    app: Option<String>,
    expires: Instant,
    db: PathBuf,
}

struct Buffer {
    format: Vec<u8>,
    width: u32,
    height: u32,
    samples: Vec<EncodedSample>,
    changes: Vec<(Us, f32)>,
    bytes: usize,
    opened: Instant,
}

struct Writer {
    /// The stream's key in capture events: its approval generation, unique
    /// in the process.
    generation: u64,
    id: i64,
    gate: Arc<Gate>,
    handle: Option<Handle>,
    final_gap: Option<(Us, GapReason)>,
    ordinal: u32,
    started_ms: u64,
    first_frame: Option<Instant>,
    ended_ms: Option<u64>,
    state: &'static str,
    reason: Option<GapReason>,
    buffer: Option<Buffer>,
    seq: u64,
    /// A flushed buffer that did not end at a keyframe: wait for one.
    need_key: bool,
    stream_id: String,
    images: bool,
    video: bool,
    image_error: Option<GapReason>,
    image_count: u64,
    scope: u64,
    frames: u64,
    bytes: u64,
    masks: u32,
}

impl Writer {
    fn release_capture(&mut self) {
        if let Some(handle) = self.handle.take() {
            let stream = handle.stream().clone();
            handle.stop();
            self.final_gap = stream.pending_gap();
        }
    }
}

struct Live {
    project: String,
    session: String,
    run: i64,
    clock: RunClock,
    mode: Mode,
    stills: bool,
    sampler: sampler::Mode,
    auto: AutoTimelapse,
    tracks: Vec<Writer>,
    warning: Option<&'static str>,
}

/// A sealed run, kept briefly so saves confirmed while it closed still
/// find their place on its axis.
struct Ended {
    project: String,
    session: String,
    run: i64,
    clock: RunClock,
    stop: Us,
}

pub struct Start {
    pub project: String,
    pub session: String,
    pub token: String,
    pub consent: u32,
    pub mode: Mode,
    pub interval: Option<u32>,
    pub masks: Vec<capture::Mask>,
    pub auto: AutoTimelapse,
    pub request: String,
}

pub struct Media {
    shared: Arc<Shared>,
    records: PathBuf,
    open: Opener,
    capture: Option<Capturer>,
    renderer: Option<Renderer>,
    events: SyncSender<Event>,
    events_rx: Receiver<Event>,
    tx: SyncSender<Msg>,
    stores: HashMap<String, Store>,
    runs: BTreeMap<String, Live>,
    ended: VecDeque<Ended>,
    tokens: Vec<Pending>,
    names: VecDeque<SessionNames>,
    requests: VecDeque<(String, Result<Started>)>,
    render: Option<jobs::Worker>,
    /// Jobs queued or running in this process: `(project, job) → cancel`.
    rendering: BTreeMap<(String, i64), Running>,
    /// Render tasks queued so far, numbering each one.
    tasks: u64,
    /// The last finished render by project, shown until the next one.
    last_render: BTreeMap<String, RenderStatus>,
    player: Option<jobs::PlayerLink>,
    indicator: Option<Indicator>,
    published: Instant,
    dirty: bool,
}

/// `project:kN` media IDs: the webview never sees anything else.
pub fn id(project: &str, kind: char, n: i64) -> String {
    format!("{project}:{kind}{n}")
}

pub fn parse_id(value: &str, kind: char) -> Result<(String, i64)> {
    let (project, rest) = value.split_once(':').ok_or("unknown")?;
    let n = rest
        .strip_prefix(kind)
        .and_then(|n| n.parse::<i64>().ok())
        .ok_or("unknown")?;
    if !store::is_project_id(project) {
        return Err("unknown");
    }
    Ok((project.to_owned(), n))
}

fn utc(origin_ms: i64, us: Us) -> i64 {
    origin_ms + us.div_euclid(1_000)
}

fn capture_code(error: CaptureError) -> &'static str {
    match error {
        CaptureError::Cancelled => "cancelled",
        CaptureError::Busy => "busy",
        CaptureError::Unsupported => "unsupported",
        CaptureError::Refused => "excluded",
        CaptureError::Expired => "expired",
        CaptureError::Permission => "permission",
        CaptureError::Invalid => "invalid",
        CaptureError::Blocked => "blocked",
        CaptureError::Failed(_) => "capture",
    }
}

pub fn pick_error(error: CaptureError) -> &'static str {
    capture_code(error)
}

/// The most queued messages the writer still handles once quitting.
const QUIT_DRAIN: usize = 256;

impl Media {
    fn serve(&mut self, rx: Receiver<Msg>) {
        loop {
            let quit = lock(&self.shared.quit).take();
            if let Some(done) = quit {
                // Work queued before the quit still runs in order: a delete
                // the person confirmed must not be undone by the seal, and a
                // finished render is kept. Starts are refused by then (the
                // emergency stop raised every epoch) and no timelapse starts
                // while exiting. Bounded, as callers may keep sending.
                for _ in 0..QUIT_DRAIN {
                    match rx.try_recv() {
                        Ok(msg) => self.handle(msg),
                        Err(_) => break,
                    }
                }
                self.shutdown();
                let _ = done.send(());
                return;
            }
            let wait = if self.runs.is_empty() {
                Duration::from_millis(500)
            } else {
                Duration::from_millis(20)
            };
            match rx.recv_timeout(wait) {
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.shutdown();
                    return;
                }
            }
            self.drain();
            self.tick();
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Call(action) => action(self),
            Msg::Finalize(project, reason) => self.finalize(&project, reason),
            Msg::Saved(saved) => self.marker(saved),
            Msg::Render(note) => self.note(note),
            Msg::Shutdown => {}
        }
    }

    fn drain(&mut self) {
        for _ in 0..EVENTS * 2 {
            match self.events_rx.try_recv() {
                Ok(event) => self.event(event),
                Err(_) => break,
            }
        }
    }

    fn tick(&mut self) {
        let closed: Vec<String> = self
            .runs
            .keys()
            .filter(|p| !self.shared.is_open(p))
            .cloned()
            .collect();
        for project in closed {
            self.finalize(&project, GapReason::Paused);
        }
        let projects: Vec<String> = self.runs.keys().cloned().collect();
        for project in projects {
            let Some(live) = self.runs.get_mut(&project) else {
                continue;
            };
            let stills = live.stills;
            let due: Vec<usize> = live
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    w.buffer.as_ref().is_some_and(|b| {
                        b.bytes >= SEGMENT_BYTES || (stills && b.opened.elapsed() >= SEGMENT)
                    })
                })
                .map(|(i, _)| i)
                .collect();
            for i in due {
                self.flush(&project, i, None);
            }
        }
        if self.dirty
            || (!self.runs.is_empty() && self.published.elapsed() >= Duration::from_secs(1))
        {
            self.publish();
        }
    }

    fn shutdown(&mut self) {
        self.shared.stop_all();
        let projects: Vec<String> = self.runs.keys().cloned().collect();
        for project in projects {
            self.finalize_inner(&project, false);
        }
        // Cancelled in the store too, so no job stays queued or planning.
        let jobs: Vec<String> = self
            .rendering
            .keys()
            .map(|(project, job)| id_of(project, 'j', *job))
            .collect();
        for job in jobs {
            let _ = self.cancel(&job);
        }
        self.player = None;
        self.publish();
    }

    // ---- stores ----

    fn store(
        &mut self,
        project: &str,
        db: Option<&Path>,
        create: bool,
    ) -> Result<Option<&mut Store>> {
        if !self.stores.contains_key(project) {
            let dir = store::media_dir(&self.records, project)?;
            if !create && !dir.is_dir() {
                return Ok(None);
            }
            let db = db.ok_or("unknown_project")?;
            let opened = (self.open)(&dir, db, project)?;
            self.stores.insert(project.to_owned(), opened);
        }
        Ok(self.stores.get_mut(project))
    }

    pub fn image_store(&mut self, project: &str, db: &Path) -> Result<Option<&mut Store>> {
        self.store(project, Some(db), false)
    }

    fn existing(&mut self, project: &str) -> Result<&mut Store> {
        self.stores.get_mut(project).ok_or("unknown")
    }

    // ---- picking and starting ----

    fn expire(&mut self) {
        let now = Instant::now();
        self.tokens.retain(|p| p.expires > now);
    }

    /// Keeps a picked window for one start within 60 seconds.
    pub fn register(
        &mut self,
        picked: capture::Picked,
        project: String,
        session: String,
        scope: u64,
        db: PathBuf,
        epoch: u64,
    ) -> Result<Picked> {
        let release = PickGuard(self.capture.clone(), picked.token);
        if self.shared.epoch(&project) != epoch {
            return Err("stale");
        }
        self.expire();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let ttl = Duration::from_secs(capture::PICK_TTL_SECS);
        let app = picked.app.and_then(display_name);
        let name = self
            .names
            .iter()
            .find(|n| n.matches(&project, &session))
            .map_or_else(
                || WindowName::new(1, app.clone()),
                |n| n.preview(app.clone()),
            );
        self.tokens.push(Pending {
            _release: release,
            active_owner: None,
            prepare: None,
            armed: false,
            epoch,
            token: token.clone(),
            capture: picked.token,
            project,
            session,
            scope,
            app,
            expires: Instant::now() + ttl,
            db,
        });
        Ok(Picked {
            token,
            name,
            expires_at: now_ms() + ttl.as_millis() as u64,
        })
    }

    /// Ordinary picks in an active session have no start plan. Bind them
    /// to the login that opened the system picker before returning the token.
    pub fn bind_owner(&mut self, token: &str, owner: String) -> Result<()> {
        let p = self
            .tokens
            .iter_mut()
            .find(|p| p.token == token)
            .ok_or("expired")?;
        if p.prepare.is_some() || p.active_owner.is_some() {
            return Err("stale");
        }
        p.active_owner = Some(owner);
        Ok(())
    }

    pub fn active_owner(&self, token: &str) -> Result<String> {
        self.tokens
            .iter()
            .find(|p| p.token == token)
            .and_then(|p| p.active_owner.clone())
            .ok_or("stale")
    }

    pub fn prepare(&mut self, token: &str, prep: Preparation) -> Result<()> {
        let p = self
            .tokens
            .iter_mut()
            .find(|p| p.token == token)
            .ok_or("expired")?;
        p.prepare = Some(prep);
        Ok(())
    }
    pub fn discard(&mut self, token: &str) {
        self.tokens.retain(|p| p.token != token);
    }

    pub fn arm(
        &mut self,
        token: &str,
        project: &str,
        session: &str,
        scope: u64,
        plan: Preparation,
    ) -> Result<()> {
        if self.peek(token, project)? != (session.to_owned(), scope) {
            return Err("stale");
        }
        let p = self
            .tokens
            .iter_mut()
            .find(|p| p.token == token)
            .ok_or("expired")?;
        let prev = p.prepare.as_ref().ok_or("stale")?;
        if p.armed
            || prev.owner != plan.owner
            || prev.request != plan.request
            || prev.options.images != plan.options.images
            || prev.options.video != plan.options.video
        {
            return Err("stale");
        }
        p.prepare = Some(plan);
        p.armed = true;
        Ok(())
    }

    pub fn confirm_scope(&mut self, token: &str, original: u64, effective: u64) -> Result<()> {
        let p = self
            .tokens
            .iter_mut()
            .find(|p| p.token == token && p.armed && p.scope == original)
            .ok_or("stale")?;
        p.scope = effective;
        Ok(())
    }

    pub fn prepared(&mut self, token: &str, project: &str) -> Result<(u64, Option<Preparation>)> {
        let (_, scope) = self.peek(token, project)?;
        let p = self
            .tokens
            .iter()
            .find(|p| p.token == token)
            .ok_or("expired")?;
        if p.prepare.is_some() && !p.armed {
            return Err("stale");
        }
        Ok((scope, p.prepare.clone()))
    }

    /// The session and scope revision a token was picked for.
    pub fn peek(&mut self, token: &str, project: &str) -> Result<(String, u64)> {
        self.expire();
        let pending = self
            .tokens
            .iter()
            .find(|p| p.token == token)
            .ok_or("expired")?;
        if pending.project != project {
            return Err("expired");
        }
        if pending.epoch != self.shared.epoch(project) {
            return Err("stale");
        }
        Ok((pending.session.clone(), pending.scope))
    }

    fn take(&mut self, token: &str, project: &str, session: &str) -> Result<Pending> {
        self.expire();
        let at = self
            .tokens
            .iter()
            .position(|p| p.token == token && p.project == project)
            .ok_or("expired")?;
        if self.tokens[at].prepare.is_some() || self.tokens[at].session != session {
            return Err("session");
        }
        let picked = self.tokens.remove(at);
        if picked.epoch != self.shared.epoch(project) {
            return Err("stale");
        }
        Ok(picked)
    }

    fn remembered(&self, request: &str) -> Option<Result<Started>> {
        self.requests
            .iter()
            .find(|(r, _)| r == request)
            .map(|(_, result)| result.clone())
    }

    fn remember(&mut self, request: String, result: Result<Started>) -> Result<Started> {
        if self.requests.len() >= REQUESTS {
            self.requests.pop_front();
        }
        self.requests.push_back((request, result.clone()));
        result
    }

    /// Starts a run with its first window. `epoch` is the project's block
    /// count the tracking thread read while it checked the session.
    pub fn start(&mut self, start: Start, epoch: u64) -> Result<Started> {
        self.start_outputs(start, epoch, false, true)
    }
    pub fn start_outputs(
        &mut self,
        mut start: Start,
        epoch: u64,
        images: bool,
        video: bool,
    ) -> Result<Started> {
        if !video {
            if !images {
                return Err("invalid");
            }
            start.auto.enabled = false;
        }
        if let Some(answer) = self.remembered(&start.request) {
            return answer;
        }
        let request = start.request.clone();
        let result = self.start_inner(start, epoch, images, video);
        self.remember(request, result)
    }

    fn start_inner(
        &mut self,
        start: Start,
        epoch: u64,
        images: bool,
        video: bool,
    ) -> Result<Started> {
        if start.consent != CONSENT {
            return Err("consent");
        }
        let sampler = match start.mode {
            Mode::Smart => sampler::Mode::Smart,
            Mode::Normal => sampler::Mode::Normal,
            Mode::Interval => {
                let seconds = u8::try_from(start.interval.unwrap_or(2)).map_err(|_| "invalid")?;
                sampler::Mode::interval(seconds).ok_or("invalid")?
            }
        };
        let sampler = match (images, video, sampler) {
            (true, false, _) => sampler::Mode::Images,
            (true, true, sampler::Mode::Smart) => sampler::Mode::ImagesSmart,
            (true, true, sampler::Mode::Interval(s)) => sampler::Mode::ImagesInterval(s),
            (true, true, sampler::Mode::Normal) => sampler::Mode::ImagesNormal,
            _ => sampler,
        };
        if start.auto.enabled && start.auto.seconds == 0 {
            return Err("invalid");
        }
        if self.runs.get(&start.project).is_some_and(|r| {
            r.session == start.session && r.tracks.iter().all(|w| w.ended_ms.is_some())
        }) {
            self.finalize_inner(&start.project, true);
        }
        if self.runs.contains_key(&start.project) {
            return Err("running");
        }
        if let Some(p) = self.tokens.iter_mut().find(|p| p.token == start.token)
            && let Some(prep) = &p.prepare
        {
            if !p.armed
                || p.project != start.project
                || (!p.session.is_empty() && p.session != start.session)
                || prep.request != start.request
                || prep.options.images != images
                || prep.options.video != video
                || (video
                    && (prep.options.mode != format!("{:?}", start.mode).to_lowercase()
                        || (start.mode == Mode::Interval
                            && start.interval != Some(u32::from(prep.options.seconds)))))
            {
                return Err("stale");
            }
            p.session = start.session.clone();
            p.prepare = None;
        }
        let pending = self.take(&start.token, &start.project, &start.session)?;
        let store = self
            .store(&start.project, Some(&pending.db), true)?
            .ok_or("unknown")?;
        let origin = now_ms() as i64;
        // Stills-only runs use process-local negative IDs. No video rows or markers.
        let run = if !video {
            -(next_generation() as i64)
        } else {
            store.start_run(
                &start.session,
                &RunDetail {
                    scope_revision: pending.scope,
                    origin_utc_ms: origin,
                    consent_revision: u64::from(CONSENT),
                    mode: format!("{:?}", start.mode).to_lowercase(),
                },
            )?
        };
        self.runs.insert(
            start.project.clone(),
            Live {
                project: start.project.clone(),
                session: start.session.clone(),
                run,
                clock: RunClock::start(origin),
                mode: start.mode,
                stills: sampler.stills(),
                sampler,
                auto: start.auto,
                tracks: Vec::new(),
                warning: None,
            },
        );
        match self.add_track(&start.project, pending, start.masks, epoch) {
            Ok(started) => Ok(started),
            Err(error) => {
                // Nothing was admitted: the run ends empty.
                if let Some(live) = self.runs.remove(&start.project)
                    && live.run > 0
                    && let Ok(store) = self.existing(&live.project)
                {
                    let _ = store.set_run_state(live.run, RunState::Stopped);
                }
                self.dirty = true;
                Err(error)
            }
        }
    }

    /// Adds one more picked window to the project's running run.
    pub fn add(
        &mut self,
        project: &str,
        run: &str,
        token: &str,
        masks: Vec<capture::Mask>,
        request: String,
        epoch: u64,
    ) -> Result<Started> {
        if let Some(answer) = self.remembered(&request) {
            return answer;
        }
        let result = (|| {
            let (owner, run) = parse_id(run, 'r')?;
            let live = self.runs.get(project).ok_or("stale")?;
            if owner != project || live.run != run {
                return Err("stale");
            }
            let live_tracks = live.tracks.iter().filter(|w| w.handle.is_some()).count();
            if live_tracks >= MAX_WINDOWS {
                return Err("limit");
            }
            let session = live.session.clone();
            let pending = self.take(token, project, &session)?;
            self.add_track(project, pending, masks, epoch)
        })();
        self.remember(request, result)
    }

    fn add_track(
        &mut self,
        project: &str,
        pending: Pending,
        masks: Vec<capture::Mask>,
        epoch: u64,
    ) -> Result<Started> {
        let capture = self.capture.clone().ok_or("unsupported")?;
        let live = self.runs.get(project).ok_or("stale")?;
        let (run, session, clock, sampler) =
            (live.run, live.session.clone(), live.clock, live.sampler);
        let ordinal = live.tracks.len() as u32 + 1;
        let generation = next_generation();
        let at = clock.now_us();
        let gate = Arc::new(Gate::open(at, generation));
        if !self
            .shared
            .admit(project, &session, epoch, gate.clone(), clock)
        {
            return Err("stale");
        }
        let config = StreamConfig {
            track: generation,
            mode: sampler,
            masks: masks.clone(),
            gate: gate.clone(),
            generation,
            clock,
        };
        let handle = match capture.start(pending.capture, config, self.events.clone()) {
            Ok(handle) => handle,
            Err(error) => {
                gate.revoke(at);
                self.shared.forget_gate(project, &gate);
                return Err(capture_code(error));
            }
        };
        let store = self.existing(project)?;
        let id = if sampler.video().is_none() {
            -(generation as i64)
        } else {
            match store.add_track(
                run,
                generation,
                at,
                &TrackDetail {
                    profile: format!("{sampler:?}").to_lowercase(),
                    mask_revision: masks.len() as u64,
                },
            ) {
                Ok(id) => id,
                Err(error) => {
                    gate.revoke(at);
                    self.shared.forget_gate(project, &gate);
                    drop(handle);
                    return Err(error);
                }
            }
        };
        // Keep names only for recent work sessions in this process. Never
        // discard the names of a live run to make room for another project.
        let mut names = match self.names.iter().position(|n| n.matches(project, &session)) {
            Some(ix) => self.names.remove(ix).unwrap(),
            None => SessionNames {
                project: project.into(),
                session,
                tracks: BTreeMap::new(),
            },
        };
        names.add(id, pending.app);
        self.names.push_back(names);
        if self.names.len() > 64
            && let Some(ix) = self.names.iter().position(|n| {
                !self
                    .runs
                    .get(&n.project)
                    .is_some_and(|r| r.session == n.session)
            })
        {
            self.names.remove(ix);
        }
        let live = self.runs.get_mut(project).ok_or("stale")?;
        live.tracks.push(Writer {
            generation,
            id,
            gate,
            handle: Some(handle),
            final_gap: None,
            ordinal,
            first_frame: None,
            started_ms: utc(clock.origin_utc_ms(), at) as u64,
            ended_ms: None,
            state: "connecting",
            reason: None,
            buffer: None,
            seq: 0,
            need_key: false,
            stream_id: uuid::Uuid::new_v4().to_string(),
            images: sampler.images(),
            video: sampler.video().is_some(),
            image_error: None,
            image_count: 0,
            scope: pending.scope,
            frames: 0,
            bytes: 0,
            masks: masks.len() as u32,
        });
        self.dirty = true;
        Ok(Started {
            run: id_of(project, 'r', run),
            track: id_of(project, 't', id),
            generation,
        })
    }

    // ---- stopping ----

    /// Stops one window, or the whole run when `track` is `None`.
    pub fn stop(&mut self, project: &str, run: &str, track: Option<&str>) -> Result<Stopped> {
        let (owner, run) = parse_id(run, 'r')?;
        let live = self.runs.get(project).ok_or("stale")?;
        if owner != project || live.run != run {
            return Err("stale");
        }
        let clock = live.clock;
        match track {
            None => {
                self.shared.close_run(project);
                let at = clock.now_us();
                self.finalize_inner(project, true);
                Ok(Stopped {
                    stopped_at: utc(clock.origin_utc_ms(), at) as u64,
                    state: "stopped",
                })
            }
            Some(track) => {
                let (owner, track) = parse_id(track, 't')?;
                if owner != project {
                    return Err("stale");
                }
                let at = self.stop_track(project, track, None, false)?;
                Ok(Stopped {
                    stopped_at: utc(clock.origin_utc_ms(), at) as u64,
                    state: "stopped",
                })
            }
        }
    }

    /// Stop one output without resetting the other output's clock,
    /// capture permission or change history. This operation never enables one.
    pub fn stop_output(
        &mut self,
        project: &str,
        run: &str,
        track: &str,
        output: super::commands::Output,
    ) -> Result<Stopped> {
        let (owner, run) = parse_id(run, 'r')?;
        let (source, track) = parse_id(track, 't')?;
        let live = self.runs.get_mut(project).ok_or("stale")?;
        if owner != project || source != project || live.run != run {
            return Err("stale");
        }
        let i = live
            .tracks
            .iter()
            .position(|w| w.id == track)
            .ok_or("stale")?;
        let w = &mut live.tracks[i];
        let handle = w.handle.as_ref().ok_or("stale")?;
        if !w.images || !w.video || !w.gate.is_open() {
            return Err("stale");
        }
        let now = live.clock.now_us();
        let stopped_at = utc(live.clock.origin_utc_ms(), now) as u64;
        self.dirty = true;
        match output {
            super::commands::Output::Images => {
                handle.stream().disable_images();
                w.images = false;
            }
            super::commands::Output::Video => {
                handle.stream().disable_video();
                w.video = false;
                self.flush(project, i, Some(now));
                self.runs.get_mut(project).ok_or("stale")?.tracks[i].buffer = None;
                self.existing(project)?.end_track(track, now)?;
            }
        }
        Ok(Stopped {
            stopped_at,
            state: "stopped",
        })
    }

    /// Closes one window's gate, releases its stream, writes what it kept
    /// before the stop and ends the track. The run's other windows go on.
    fn stop_track(
        &mut self,
        project: &str,
        track: i64,
        reason: Option<GapReason>,
        revoke: bool,
    ) -> Result<Us> {
        let live = self.runs.get_mut(project).ok_or("stale")?;
        let i = live
            .tracks
            .iter()
            .position(|w| w.id == track)
            .ok_or("unknown")?;
        let now = live.clock.now_us();
        let writer = &mut live.tracks[i];
        if revoke {
            writer.gate.revoke(now);
        } else {
            writer.gate.close(now);
        }
        let stop = writer.gate.snapshot().stop;
        let gate = writer.gate.clone();
        writer.release_capture();
        self.shared.forget_gate(project, &gate);
        self.settle_events(&[gate.snapshot().generation]);
        self.seal(project, i, stop, reason);
        Ok(stop)
    }

    /// Waits a moment for samples still on their way from stopped streams.
    fn settle_events(&mut self, _generations: &[u64]) {
        let until = Instant::now() + DRAIN;
        let mut quiet = Instant::now();
        while Instant::now() < until {
            match self.events_rx.try_recv() {
                Ok(event) => {
                    self.event(event);
                    quiet = Instant::now();
                }
                Err(_) => {
                    if quiet.elapsed() >= Duration::from_millis(40) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// Writes a stopped window's last buffer and ends its track.
    fn seal(&mut self, project: &str, i: usize, stop: Us, reason: Option<GapReason>) {
        self.flush(project, i, None);
        let Some(live) = self.runs.get_mut(project) else {
            return;
        };
        let origin = live.clock.origin_utc_ms();
        let end = if stop == Us::MAX {
            live.clock.now_us()
        } else {
            stop
        };
        let writer = &mut live.tracks[i];
        if writer.ended_ms.is_some() {
            return;
        }
        writer.handle = None;
        writer.ended_ms = Some(utc(origin, end) as u64);
        writer.state = if matches!(reason, Some(GapReason::Space | GapReason::Encoder)) {
            "failed"
        } else {
            "stopped"
        };
        writer.reason = reason;
        let id = writer.id;
        if writer.video
            && live.run > 0
            && let Some(store) = self.stores.get_mut(project)
        {
            if let Some((from, reason)) = writer.final_gap.take()
                && let Some(span) = Span::new(from, end)
            {
                let _ = store.add_gap(live.run, Some(id), span, reason);
            }
            let _ = store.end_track(id, end);
        }
        self.dirty = true;
    }

    fn finalize(&mut self, project: &str, _reason: GapReason) {
        self.finalize_inner(project, true);
    }

    /// Seals a run: every gate is closed already or now, streams are
    /// released, what came before the stop is written and the run is
    /// marked stopped. Never resumes; a new start makes a new run. No
    /// timelapse starts once the app is quitting.
    fn finalize_inner(&mut self, project: &str, auto: bool) {
        let auto = auto && !self.shared.exiting.load(Ordering::Acquire);
        self.shared.close_run(project);
        let Some(live) = self.runs.get_mut(project) else {
            return;
        };
        let now = live.clock.now_us();
        let mut generations = Vec::new();
        for writer in &mut live.tracks {
            writer.gate.close(now);
            generations.push(writer.generation);
            writer.release_capture();
        }
        self.settle_events(&generations);
        let count = self.runs.get(project).map_or(0, |l| l.tracks.len());
        for i in 0..count {
            let stop = self.runs[project].tracks[i].gate.snapshot().stop;
            self.seal(project, i, stop, None);
        }
        let Some(live) = self.runs.remove(project) else {
            return;
        };
        if live.run < 0 {
            self.dirty = true;
            self.publish();
            return;
        }
        let stop = live.clock.now_us().min(now);
        if let Some(store) = self.stores.get_mut(project) {
            let _ = store.set_run_state(live.run, RunState::Stopped);
        }
        if self.ended.len() >= 16 {
            self.ended.pop_front();
        }
        self.ended.push_back(Ended {
            project: live.project.clone(),
            session: live.session.clone(),
            run: live.run,
            clock: live.clock,
            stop,
        });
        self.dirty = true;
        if auto && live.auto.enabled && live.tracks.iter().any(|w| w.seq > 0) {
            let layout = if live.tracks.len() > 1 {
                Layout::Split
            } else {
                Layout::Single
            };
            let settings = BuildSettings {
                seconds: live.auto.seconds,
                layout,
                aspect: super::edit::Aspect::Wide,
                tracks: Some(live.tracks.iter().map(|w| w.id).collect()),
                excluded: Vec::new(),
                pins: Vec::new(),
                base_ms: 0,
                hidden: Vec::new(),
                short_edge: None,
            };
            let _ = self.build(project, &live.session, None, settings);
        }
        self.publish();
    }

    // ---- writing ----

    fn locate(&self, generation: u64) -> Option<(String, usize)> {
        self.runs.iter().find_map(|(project, live)| {
            live.tracks
                .iter()
                .position(|w| w.generation == generation && w.ended_ms.is_none())
                .map(|i| (project.clone(), i))
        })
    }

    fn event(&mut self, event: Event) {
        let key = match &event {
            Event::Segment { track, .. }
            | Event::Image { track, .. }
            | Event::ImageReady { track }
            | Event::Sample { track, .. }
            | Event::Gap { track, .. }
            | Event::Stopped { track, .. } => *track,
        };
        let Some((project, i)) = self.locate(key) else {
            return;
        };
        match event {
            Event::ImageReady { .. } => {
                let writer = &mut self.runs.get_mut(&project).unwrap().tracks[i];
                if writer.gate.is_open()
                    && let Some(handle) = writer.handle.as_mut()
                    && handle.stream().interruption().is_none()
                {
                    if writer.first_frame.is_none() {
                        writer.first_frame = Some(Instant::now());
                        handle.first_frame();
                    }
                    writer.state = "recording";
                    writer.reason = None;
                    self.dirty = true;
                }
            }
            Event::Image {
                generation,
                pts,
                png,
                ..
            } => {
                let live = self.runs.get_mut(&project).unwrap();
                let w = &mut live.tracks[i];
                if !w.images || !w.gate.is_open() || !w.gate.keeps(generation, pts) {
                    return;
                }
                let Some(handle) = w.handle.as_ref() else {
                    return;
                };
                if !handle.stream().image_pending(pts) {
                    return;
                }
                let info = store::ImageStamp {
                    stream: w.stream_id.clone(),
                    track: w.id,
                    generation,
                    seq: w.image_count,
                    pts,
                    at: utc(live.clock.origin_utc_ms(), pts),
                    scope: w.scope,
                };
                let Some(store) = self.stores.get_mut(&project) else {
                    return;
                };
                match store.write_image(&live.session, &info, &png, &w.gate, Some(handle.stream()))
                {
                    Ok(new) => {
                        handle.stream().image_committed(pts);
                        if new {
                            w.image_count += 1;
                            self.dirty = true;
                        }
                    }
                    Err("stale") => {}
                    Err(code) => {
                        let reason = if matches!(code, "limit" | "disk") {
                            GapReason::Space
                        } else {
                            GapReason::Encoder
                        };
                        w.image_error = Some(reason);
                        w.images = false;
                        self.dirty = true;
                        if w.video {
                            handle.stream().disable_images();
                        } else {
                            let id = w.id;
                            let _ = self.stop_track(&project, id, Some(reason), true);
                        }
                    }
                }
            }
            Event::Segment { format, .. } => {
                if !self.runs[&project].tracks[i].video {
                    return;
                }
                self.flush(&project, i, None);
                let writer = &mut self.runs.get_mut(&project).unwrap().tracks[i];
                writer.need_key = false;
                writer.buffer = Some(Buffer {
                    format: format.avcc,
                    width: format.width,
                    height: format.height,
                    samples: Vec::new(),
                    changes: Vec::new(),
                    bytes: 0,
                    opened: Instant::now(),
                });
            }
            Event::Sample { sample, change, .. } => {
                let live = self.runs.get_mut(&project).unwrap();
                let writer = &live.tracks[i];
                // Checked again just before keeping: a stop is never
                // queued behind samples.
                if !writer.video || !writer.gate.keeps(writer.generation, sample.pts_us) {
                    return;
                }
                // A timer flush cannot know when the next smart picture starts.
                // Cut at a real keyframe shortly before the checkpoint instead.
                // Idle windows still use the ten-second timer. Never bridge a
                // gap, resize or stop: those events flush the buffer separately.
                let due = writer.buffer.as_ref().is_some_and(|b| {
                    let age = b.opened.elapsed();
                    sample.key
                        && !b.samples.is_empty()
                        && match live.sampler.video() {
                            Some(sampler::Mode::Smart) => age >= SEGMENT - Duration::from_secs(2),
                            Some(sampler::Mode::Normal) => age >= SEGMENT,
                            _ => false,
                        }
                });
                if due {
                    self.flush(&project, i, Some(sample.pts_us));
                }
                let live = self.runs.get_mut(&project).unwrap();
                let writer = &mut live.tracks[i];
                if writer.need_key && !sample.key {
                    return;
                }
                writer.need_key = false;
                let Some(buffer) = writer.buffer.as_mut() else {
                    return;
                };
                if buffer.samples.is_empty() && !sample.key {
                    return;
                }
                buffer.bytes += sample.data.len();
                buffer.changes.push((sample.pts_us, change));
                buffer.samples.push(sample);
                writer.frames += 1;
                if writer.frames == 1 {
                    writer.first_frame = Some(Instant::now());
                    if writer.gate.is_open()
                        && let Some(handle) = writer.handle.as_mut()
                        && handle.stream().interruption().is_none()
                    {
                        handle.first_frame();
                    }
                }
                if writer.state == "connecting" || writer.state == "gap" {
                    writer.state = "recording";
                    writer.reason = None;
                    self.dirty = true;
                }
            }
            Event::Gap { span, reason, .. } => {
                self.flush(&project, i, None);
                let live = self.runs.get_mut(&project).unwrap();
                let (run, id) = (live.run, live.tracks[i].id);
                live.tracks[i].state = "gap";
                live.tracks[i].reason = Some(reason);
                self.dirty = true;
                if live.tracks[i].video
                    && run > 0
                    && let Some(store) = self.stores.get_mut(&project)
                {
                    let _ = store.add_gap(run, Some(id), span, reason);
                }
            }
            Event::Stopped { at, reason, .. } => {
                if reason == Some(GapReason::Permission) {
                    // Permission covers every window: stop them all.
                    let ids: Vec<i64> = self.runs[&project]
                        .tracks
                        .iter()
                        .filter(|w| w.ended_ms.is_none())
                        .map(|w| w.id)
                        .collect();
                    for id in ids {
                        let _ = self.stop_track(&project, id, Some(GapReason::Permission), true);
                    }
                    return;
                }
                let writer = &mut self.runs.get_mut(&project).unwrap().tracks[i];
                writer.gate.close(at);
                let stop = writer.gate.snapshot().stop;
                let gate = writer.gate.clone();
                writer.release_capture();
                self.shared.forget_gate(&project, &gate);
                self.seal(&project, i, stop, reason);
            }
        }
    }

    /// Writes a window's buffered samples as one segment. `next` is the
    /// next segment's first sample, where this one ends.
    fn flush(&mut self, project: &str, i: usize, next: Option<Us>) {
        let Some(live) = self.runs.get_mut(project) else {
            return;
        };
        let run = live.run;
        let now = live.clock.now_us();
        let writer = &mut live.tracks[i];
        let Some(mut buffer) = writer.buffer.take() else {
            return;
        };
        // Only what the gate still keeps: a stop seals what came before it,
        // a revoke drops everything pending.
        let (gate, generation) = (writer.gate.clone(), writer.generation);
        buffer.samples.retain(|s| gate.keeps(generation, s.pts_us));
        buffer.changes.retain(|(at, _)| gate.keeps(generation, *at));
        if buffer.samples.is_empty() {
            writer.buffer = Some(buffer);
            return;
        }
        // The next segment continues with the same encoder setup.
        writer.buffer = Some(Buffer {
            format: buffer.format.clone(),
            width: buffer.width,
            height: buffer.height,
            samples: Vec::new(),
            changes: Vec::new(),
            bytes: 0,
            opened: Instant::now(),
        });
        if next.is_none() {
            writer.need_key = true;
        }
        let stop = writer.gate.snapshot().stop;
        let first = buffer.samples[0].pts_us;
        let last = buffer.samples.last().unwrap();
        // A timer can commit a still before the next image arrives. Its
        // nominal duration includes jitter that the sampler accepts early.
        // Claiming that time would make the store reject the next segment.
        let mut end = next.unwrap_or_else(|| {
            let duration = if live.stills && gate.is_open() {
                last.duration_us.min(live.sampler.minimum_spacing_us())
            } else {
                last.duration_us
            };
            last.pts_us.saturating_add(duration.max(1))
        });
        end = end.min(stop).min(now.max(last.pts_us + 1));
        let end = end.max(last.pts_us + 1);
        let Some(span) = Span::new(first, end) else {
            return;
        };
        let seq = writer.seq;
        writer.seq += 1;
        let (id, generation) = (writer.id, writer.generation);
        let bytes: u64 = buffer.bytes as u64;
        let index = SegmentIndex {
            width: buffer.width,
            height: buffer.height,
            changes: buffer.changes,
        };
        let Some(store) = self.stores.get_mut(project) else {
            return;
        };
        let written = store.write_segment(SegmentWrite {
            run,
            track: id,
            generation,
            seq,
            span,
            format: buffer.format,
            samples: buffer.samples,
        });
        match written {
            Ok(_) => {
                let _ = store.add_index(id, seq, &index);
                if let Some(live) = self.runs.get_mut(project) {
                    live.tracks[i].bytes += bytes;
                }
            }
            Err("limit" | "disk") => {
                // Storage is full: video stops, file recording goes on.
                let _ = store.add_gap(run, None, span, GapReason::Space);
                self.space_stop(project);
            }
            Err(_) => {
                let _ = store.add_gap(run, Some(id), span, GapReason::Space);
            }
        }
    }

    fn space_stop(&mut self, project: &str) {
        let Some(live) = self.runs.get_mut(project) else {
            return;
        };
        live.warning = Some("space_80");
        let ids: Vec<i64> = live
            .tracks
            .iter()
            .filter(|w| w.ended_ms.is_none())
            .map(|w| w.id)
            .collect();
        for writer in &mut live.tracks {
            // No more samples are kept; the buffers already taken are dropped.
            writer.buffer = None;
        }
        for id in ids {
            let _ = self.stop_track(project, id, Some(GapReason::Space), false);
        }
    }

    // ---- markers ----

    fn marker(&mut self, saved: Saved) {
        let at = |clock: &RunClock, stop: Us| {
            saved
                .received
                .and_then(|r| clock.since(r))
                .filter(|&us| us < stop)
        };
        let found = self
            .runs
            .values()
            .find(|l| l.run > 0 && l.project == saved.project && l.session == saved.session)
            .map(|l| (l.run, at(&l.clock, Us::MAX)))
            .or_else(|| {
                self.ended
                    .iter()
                    .rev()
                    .find(|e| e.project == saved.project && e.session == saved.session)
                    .map(|e| (e.run, at(&e.clock, e.stop)))
            });
        let Some((run, observed)) = found else {
            return;
        };
        let Some(store) = self.stores.get_mut(&saved.project) else {
            return;
        };
        let _ = store.upsert_marker(MarkerWrite {
            work: &saved.session,
            row: saved.row,
            run: Some(run),
            observed_us: observed,
            committed_at_ms: now_ms() as i64,
            source: saved.source,
            basis: "observed",
        });
    }

    // ---- status ----

    fn publish(&mut self) {
        let mut earliest: Option<Instant> = None;
        let (mut images, mut video) = (false, false);
        let mut map = BTreeMap::new();
        for (project, live) in &self.runs {
            let mut status = MediaStatus::off(project.clone());
            status.session = Some(live.session.clone());
            status.run = Some(id_of(project, 'r', live.run));
            status.mode = live.mode;
            status.image_error = live.tracks.iter().find_map(|w| w.image_error);
            status.add_images = live.sampler.images();
            status.add_video = live.sampler.video().is_some();
            status.images = live.tracks.iter().any(|w| w.images && w.ended_ms.is_none());
            status.video = live.tracks.iter().any(|w| w.video && w.ended_ms.is_none());
            status.image_count = live.tracks.iter().map(|t| t.image_count).sum();
            status.state = if live.tracks.iter().any(|w| w.ended_ms.is_none()) {
                "recording"
            } else {
                "ready"
            };
            status.auto_timelapse = live.auto;
            status.warning = live.warning.or_else(|| {
                live.tracks
                    .iter()
                    .filter_map(|w| w.handle.as_ref())
                    .any(|handle| {
                        let stats = handle.stats();
                        // Count real backpressure and late frames, never smart sampling.
                        stats.full > 0 || stats.late > 0
                    })
                    .then_some("overload")
            });
            let labels = self
                .names
                .iter()
                .find(|n| n.matches(project, &live.session));
            status.tracks = live
                .tracks
                .iter()
                .map(|w| {
                    let gap = w.handle.as_ref().and_then(|h| h.stream().interruption());
                    if gap.is_none()
                        && w.state == "recording"
                        && w.gate.is_open()
                        && let Some(first) = w.first_frame
                    {
                        images |= w.images;
                        video |= w.video;
                        earliest = Some(earliest.map_or(first, |prev| prev.min(first)));
                    }
                    TrackStatus {
                        images: w.images,
                        video: w.video,
                        id: id_of(project, 't', w.id),
                        name: labels
                            .and_then(|n| n.tracks.get(&w.id))
                            .cloned()
                            .unwrap_or_else(|| WindowName::new(w.ordinal, None)),
                        state: if gap.is_some() { "gap" } else { w.state },
                        reason: gap.or(w.reason),
                        started_at: w.started_ms,
                        ended_at: w.ended_ms,
                        frames: w.frames,
                        bytes: w.bytes,
                        masks: w.masks,
                    }
                })
                .collect();
            map.insert(project.clone(), status);
        }
        for (project, render) in &self.last_render {
            map.entry(project.clone())
                .or_insert_with(|| MediaStatus::off(project.clone()))
                .render = Some(render.clone());
        }
        for ((project, job), running) in &self.rendering {
            let render = RenderStatus {
                job: id_of(project, 'j', *job),
                state: running.state,
                progress: running.progress,
                reason: None,
            };
            let status = map
                .entry(project.clone())
                .or_insert_with(|| MediaStatus::off(project.clone()));
            status.renders.push(render.clone());
            status.render = Some(render);
        }
        for (project, status) in &mut map {
            if let Some(store) = self.stores.get(project)
                && let Ok(space) = store.space()
            {
                status.used_bytes = space.used;
                status.limit_bytes = space.limit;
                status.remaining_bytes = Some(space.limit.saturating_sub(space.used));
                if space.warn {
                    status.warning = Some("space_80");
                }
            }
        }
        if let Some(update) = &mut self.indicator {
            update(
                earliest.map(|start| start.elapsed().as_secs()),
                images,
                video,
            );
        }
        *lock(&self.shared.statuses) = map;
        self.published = Instant::now();
        self.dirty = false;
    }

    pub fn status(&mut self, project: &str) -> MediaStatus {
        self.publish();
        self.shared
            .statuses()
            .remove(project)
            .unwrap_or_else(|| MediaStatus::off(project.to_owned()))
    }

    /// Only expose track-relative times and document-local references.
    pub(crate) fn report_tracks(
        &mut self,
        project: &str,
        db: &Path,
        sessions: Vec<(String, String)>,
        events: std::collections::BTreeMap<i64, usize>,
    ) -> Result<(Vec<serde_json::Value>, Option<store::ReportGuard>)> {
        use serde_json::json;
        if self.runs.contains_key(project) {
            return Err("report_busy");
        }
        let Some(store) = self.store(project, Some(db), false)? else {
            return Ok((vec![], None));
        };
        let guard = store.report_guard()?;
        let mut result = Vec::new();
        for (work, session) in sessions {
            let origins: HashMap<_, _> = store
                .runs_for(&work)?
                .into_iter()
                .map(|run| (run.id, run.detail.origin_utc_ms))
                .collect();
            let markers = store.markers_for(&work)?;
            let links = store.links_for(&work)?;
            for track in store.tracks_for_work(&work)? {
                let start = track.start_us;
                let end = track.end_us;
                let gaps:Vec<_>=store.gaps_for_track(track.id)?.into_iter().map(|g|json!({"startUs":g.span.start.saturating_sub(start),"endUs":g.span.end.saturating_sub(start)})).collect();
                let mut matches = vec![];
                for m in &markers {
                    let Some(event) = events.get(&m.row) else {
                        continue;
                    };
                    let basis = links
                        .iter()
                        .find(|l| l.marker == m.id && l.track == track.id)
                        .map(|l| l.basis);
                    let offset = m
                        .observed_us
                        .filter(|&v| {
                            m.run == Some(track.run)
                                && v >= start
                                && end.is_some_and(|e| v < e)
                                && m.source == MarkerSource::LocalSnapshot
                        })
                        .map(|v| v - start);
                    let kind = match basis {
                        Some(LinkBasis::Confirmed) => "confirmed",
                        Some(LinkBasis::Rejected) => "rejected",
                        None if offset.is_some() => "candidate",
                        None => continue,
                    };
                    matches.push(
                        json!({"eventId":format!("E{:04}",event+1),"offsetUs":offset,"kind":kind}),
                    );
                }
                result.push(json!({"id":format!("V{:02}",result.len()+1),"sessionId":session,"startedUs":origins.get(&track.run).and_then(|o|o.checked_mul(1000)?.checked_add(start)),"durationUs":end.and_then(|e|e.checked_sub(start)),"gaps":gaps,"links":matches}));
            }
        }
        Ok((result, Some(guard)))
    }

    // ---- the timeline ----

    /// Run IDs of a work session; empty when it has no media.
    pub fn runs(&mut self, project: &str, session: &str, db: &Path) -> Vec<String> {
        let Ok(Some(store)) = self.store(project, Some(db), false) else {
            return Vec::new();
        };
        store
            .runs_for(session)
            .unwrap_or_default()
            .into_iter()
            .map(|r| id_of(project, 'r', r.id))
            .collect()
    }

    pub fn page(&mut self, request: PageRequest) -> Result<Page> {
        let limit = request.limit.unwrap_or(PAGE_LIMIT);
        if limit == 0 || limit > PAGE_LIMIT {
            return Err("limit");
        }
        let offset = match &request.cursor {
            None => 0,
            Some(c) => c.parse::<usize>().map_err(|_| "cursor")?,
        };
        let live_end = self
            .runs
            .get(&request.project)
            .filter(|l| l.session == request.session)
            .map(|l| (l.run, l.clock.now_us()));
        let Some(store) = self.store(&request.project, Some(&request.db), false)? else {
            return Ok(Page::default());
        };
        let project = request.project.as_str();
        let session = request.session.as_str();
        let runs: HashMap<i64, i64> = store
            .runs_for(session)?
            .into_iter()
            .map(|r| (r.id, r.detail.origin_utc_ms))
            .collect();
        let infos = store.tracks_for_work(session)?;
        let mut ranges = Vec::new();
        let mut tracks = Vec::new();
        for info in &infos {
            let origin = runs.get(&info.run).copied().unwrap_or(0);
            let end = match (info.end_us, live_end) {
                (Some(end), _) => Some(end),
                (None, Some((run, now))) if run == info.run => Some(now),
                _ => store
                    .segments_in(
                        info.id,
                        Span {
                            start: info.start_us,
                            end: Us::MAX,
                        },
                    )?
                    .last()
                    .map(|s| s.span.end),
            };
            let span = end.and_then(|end| Span::new(info.start_us, end));
            let gaps = store.gaps_for_track(info.id)?;
            if let Some(span) = span {
                ranges.push((info.run, info.id, span));
            }
            let footage =
                span.map_or_else(Vec::new, |span| subtract(span, gaps.iter().map(|g| g.span)));
            tracks.push(Track {
                id: id_of(project, 't', info.id),
                name: WindowName::new(tracks.len() as u32 + 1, None),
                run: id_of(project, 'r', info.run),
                spans: footage
                    .iter()
                    .map(|s| Range {
                        start: utc(origin, s.start),
                        end: utc(origin, s.end),
                    })
                    .collect(),
                gaps: gaps
                    .iter()
                    .map(|g| Gap {
                        start: utc(origin, g.span.start),
                        end: utc(origin, g.span.end),
                        reason: g.reason,
                    })
                    .collect(),
            });
        }
        let stored: HashMap<i64, store::MarkerInfo> = store
            .markers_for(session)?
            .into_iter()
            .map(|m| (m.row, m))
            .collect();
        let links = store.links_for(session)?;
        if let Some(names) = self.names.iter().find(|n| n.matches(project, session)) {
            for (track, info) in tracks.iter_mut().zip(&infos) {
                if let Some(name) = names.tracks.get(&info.id) {
                    track.name = name.clone();
                }
            }
        }
        let ids: Vec<String> = ranges
            .iter()
            .map(|(_, id, _)| id_of(project, 't', *id))
            .collect();
        let mut markers = Vec::new();
        for row in &request.rows {
            let marker = stored.get(&row.row);
            let source = marker.map_or(row.source, |m| m.source);
            let observed = marker.and_then(|m| Some((m.run?, m.observed_us?)));
            let at = observed
                .map(|(run, us)| utc(runs.get(&run).copied().unwrap_or(0), us))
                .or(row.at);
            let Some(at) = at else { continue };
            if request.from.is_some_and(|from| at < from) || request.to.is_some_and(|to| at > to) {
                continue;
            }
            let candidates = match observed {
                Some((run, us)) => {
                    let same: Vec<TrackRange> = ranges
                        .iter()
                        .zip(&ids)
                        .filter(|((r, _, _), _)| *r == run)
                        .map(|((_, _, span), id)| TrackRange {
                            id: id.as_str(),
                            work: session,
                            span: *span,
                        })
                        .collect();
                    timeline::candidates(
                        &same,
                        &timeline::Marker {
                            work: session,
                            source,
                            observed: Some(us),
                        },
                    )
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
                }
                None => Vec::new(),
            };
            let mine: Vec<_> = marker
                .map(|m| links.iter().filter(|l| l.marker == m.id).collect())
                .unwrap_or_default();
            markers.push(Marker {
                row: row.row,
                at: at.max(0) as u64,
                source,
                candidates,
                linked: mine
                    .iter()
                    .find(|l| l.basis == LinkBasis::Confirmed)
                    .map(|l| id_of(project, 't', l.track)),
                revision: mine.iter().map(|l| l.revision).max().unwrap_or(0),
            });
        }
        markers.sort_by_key(|m| (m.at, m.row));
        let total = markers.len();
        let markers: Vec<Marker> = markers.into_iter().skip(offset).take(limit).collect();
        let next = (offset + limit < total).then(|| (offset + limit).to_string());
        let (tracks, renders) = if offset == 0 {
            (tracks, self.renders(project, session)?)
        } else {
            (Vec::new(), Vec::new())
        };
        Ok(Page {
            markers,
            tracks,
            renders,
            next,
        })
    }

    fn renders(&mut self, project: &str, session: &str) -> Result<Vec<Render>> {
        let store = self.existing(project)?;
        let jobs = store.jobs_for(session)?;
        let ready = jobs.iter().filter(|j| j.state == JobState::Ready).count();
        let budget = render_budget(ready);
        let mut out = Vec::new();
        for job in jobs {
            let Ok(settings) = serde_json::from_slice::<BuildSettings>(&job.settings) else {
                continue;
            };
            let state = match (
                job.state,
                self.rendering.contains_key(&(project.to_owned(), job.id)),
            ) {
                (JobState::Ready, _) => "ready",
                (JobState::Failed, _) => "failed",
                (JobState::Cancelled, _) => "cancelled",
                (_, false) => "failed",
                (state, true) => store_state(state),
            };
            let frames = if state == "ready" {
                let store = self.existing(project)?;
                let spans = store.spans(job.id)?;
                let frames = sampled_frames(&spans, budget)
                    .into_iter()
                    .map(|(output, at, track)| super::commands::Frame {
                        output,
                        at: utc(settings.base_ms, at),
                        track: id_of(project, 't', track),
                    })
                    .collect();
                Some(frames)
            } else {
                None
            };
            out.push(Render {
                job: id_of(project, 'j', job.id),
                state,
                seconds: settings.seconds,
                hidden: settings
                    .hidden
                    .into_iter()
                    .map(|(start, end)| super::commands::Range { start, end })
                    .collect(),
                layout: settings.layout,
                version: (state == "ready")
                    .then(|| job.output.map(|o| o.to_string()))
                    .flatten(),
                frames,
            });
        }
        Ok(out)
    }

    /// Confirms a window for a save, or clears the confirmation.
    pub fn link(&mut self, request: LinkRequest) -> Result<u64> {
        let Some(store) = self.store(&request.project, Some(&request.db), false)? else {
            return Err("unknown");
        };
        let track = match &request.track {
            Some(track) => {
                let (owner, id) = parse_id(track, 't')?;
                if owner != request.project {
                    return Err("unknown");
                }
                Some(id)
            }
            None => None,
        };
        if let Some(track) = track
            && !store
                .tracks_for_work(&request.session)?
                .iter()
                .any(|t| t.id == track)
        {
            return Err("unknown");
        }
        let marker = match store
            .markers_for(&request.session)?
            .into_iter()
            .find(|m| m.row == request.row)
        {
            Some(m) => m.id,
            None => store.upsert_marker(MarkerWrite {
                work: &request.session,
                row: request.row,
                run: None,
                observed_us: None,
                committed_at_ms: now_ms() as i64,
                source: request.source,
                basis: "manual",
            })?,
        };
        let mine: Vec<_> = store
            .links_for(&request.session)?
            .into_iter()
            .filter(|l| l.marker == marker)
            .collect();
        let current = mine.iter().map(|l| l.revision).max().unwrap_or(0);
        if current != request.revision {
            return Err("stale");
        }
        let mut revision = current;
        for link in &mine {
            if link.basis == LinkBasis::Confirmed && Some(link.track) != track {
                revision = revision.max(store.set_link(marker, link.track, None, link.revision)?);
            }
        }
        if let Some(track) = track {
            let expected = mine
                .iter()
                .find(|l| l.track == track)
                .map_or(0, |l| l.revision);
            revision = revision.max(store.set_link(
                marker,
                track,
                Some(LinkBasis::Confirmed),
                expected,
            )?);
        }
        Ok(revision)
    }

    // ---- deletion ----

    pub fn delete(&mut self, request: DeleteRequest) -> Result<(Affected, bool)> {
        let project = request.project.as_str();
        if self.store(project, Some(&request.db), false)?.is_none() {
            return Err("unknown");
        }
        let mut tracks = BTreeSet::new();
        let mut jobs = BTreeSet::new();
        if let Some(run) = &request.run {
            let (owner, run) = parse_id(run, 'r')?;
            if owner != project {
                return Err("unknown");
            }
            let store = self.existing(project)?;
            let found = store.run_tracks(run)?;
            if found.is_empty() {
                return Err("unknown");
            }
            tracks.extend(found);
        }
        if let Some(track) = &request.track {
            let (owner, track) = parse_id(track, 't')?;
            if owner != project {
                return Err("unknown");
            }
            let store = self.existing(project)?;
            store.track_run(track)?.ok_or("unknown")?;
            tracks.insert(track);
        }
        if let Some(render) = &request.render {
            let (owner, job) = parse_id(render, 'j')?;
            if owner != project {
                return Err("unknown");
            }
            jobs.insert(job);
        }
        if tracks.is_empty() && jobs.is_empty() {
            return Err("invalid");
        }
        // Windows of this project still recording. Track IDs repeat across
        // projects' stores, so only this project's run is looked at.
        let live: BTreeSet<i64> = self.runs.get(project).map_or_else(BTreeSet::new, |l| {
            l.tracks
                .iter()
                .filter(|w| w.ended_ms.is_none() && tracks.contains(&w.id))
                .map(|w| w.id)
                .collect()
        });
        let store = self.existing(project)?;
        let mut affected = Affected::default();
        let mut all_jobs = jobs.clone();
        for &track in &tracks {
            let impact = store.deletion_impact(&store::Target::Track(track))?;
            affected.tracks += 1;
            affected.bytes += impact.bytes;
            all_jobs.extend(impact.jobs);
        }
        for &job in &all_jobs {
            if let Some(info) = store.job(job)?
                && let Some(output) = info.output
            {
                affected.bytes += store.output_len(output).unwrap_or(0);
            }
        }
        affected.renders = all_jobs.len() as u32;
        affected.version = impact_version(&tracks, &all_jobs);
        match &request.confirm {
            None => return Ok((affected, false)),
            // More was recorded or rendered since the preview.
            Some(seen) if *seen != affected.version => return Err("stale"),
            Some(_) => {}
        }
        // Revoke first: nothing pending of these windows may be written.
        for &track in &live {
            let _ = self.stop_track(project, track, None, true);
        }
        for &job in &all_jobs {
            if let Some(running) = self.rendering.remove(&(project.to_owned(), job)) {
                running
                    .cancel
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        let store = self.existing(project)?;
        for &track in &tracks {
            store.delete(&store::Target::Track(track))?;
        }
        for &job in &jobs {
            store.discard_job(job)?;
        }
        self.dirty = true;
        Ok((affected, true))
    }

    // ---- timelapses ----

    /// Queues a timelapse build; one job per window for the per-window
    /// layout with several windows. Returns every job, in window order.
    pub fn build(
        &mut self,
        project: &str,
        session: &str,
        db: Option<&Path>,
        mut settings: BuildSettings,
    ) -> Result<Vec<String>> {
        if settings.seconds == 0 || settings.seconds > 3_600 {
            return Err("invalid");
        }
        let store = self.store(project, db, false)?.ok_or("no_scenes")?;
        let runs = store.runs_for(session)?;
        let base = runs
            .iter()
            .map(|r| r.detail.origin_utc_ms)
            .min()
            .ok_or("no_scenes")?;
        settings.base_ms = base;
        let all: Vec<i64> = store
            .tracks_for_work(session)?
            .iter()
            .map(|t| t.id)
            .collect();
        let chosen: Vec<i64> = match &settings.tracks {
            Some(list) => all.iter().copied().filter(|t| list.contains(t)).collect(),
            None => all,
        };
        if chosen.is_empty() {
            return Err("no_scenes");
        }
        let groups: Vec<Vec<i64>> = if settings.layout == Layout::Single {
            chosen.iter().map(|&t| vec![t]).collect()
        } else {
            vec![chosen]
        };
        let mut jobs = Vec::new();
        for tracks in groups {
            let mut one = settings.clone();
            one.tracks = Some(tracks);
            jobs.push(self.queue(project, session, one)?);
        }
        Ok(jobs)
    }

    fn queue(&mut self, project: &str, session: &str, settings: BuildSettings) -> Result<String> {
        let bytes = serde_json::to_vec(&settings).map_err(|_| "invalid")?;
        let (job, info) = {
            let store = self.existing(project)?;
            let job = store.create_job(session, &bytes, super::render::PLAN_VERSION)?;
            (job, store.job(job)?.ok_or("job")?)
        };
        let key = (project.to_owned(), job);
        if info.state == JobState::Ready || self.rendering.contains_key(&key) {
            return Ok(id_of(project, 'j', job));
        }
        let store = self.existing(project)?;
        store.set_job(job, JobState::Queued, 0)?;
        let input = jobs::input(store, session, &settings, info.input_revision)?;
        let reader = store.reader()?;
        let cancel = Arc::new(AtomicBool::new(false));
        self.tasks += 1;
        let task = self.tasks;
        let worker = match &self.render {
            Some(worker) => worker,
            None => self
                .render
                .insert(jobs::Worker::launch(self.tx.clone(), self.renderer)?),
        };
        worker.send(jobs::Task {
            project: project.to_owned(),
            job,
            settings,
            input,
            reader,
            cancel: cancel.clone(),
            task,
        })?;
        self.rendering.insert(
            key,
            Running {
                cancel,
                state: "queued",
                progress: 0.0,
                task,
            },
        );
        self.dirty = true;
        Ok(id_of(project, 'j', job))
    }

    pub fn cancel(&mut self, job: &str) -> Result<()> {
        let (project, job) = parse_id(job, 'j')?;
        if let Some(running) = self.rendering.remove(&(project.clone(), job)) {
            running
                .cancel
                .store(true, std::sync::atomic::Ordering::Release);
            self.last_render.insert(
                project.clone(),
                RenderStatus {
                    job: id_of(&project, 'j', job),
                    state: "cancelled",
                    progress: running.progress,
                    reason: None,
                },
            );
        }
        if let Some(store) = self.stores.get_mut(&project)
            && let Ok(Some(info)) = store.job(job)
            && info.state != JobState::Ready
        {
            let _ = store.set_job(job, JobState::Cancelled, info.progress);
        }
        self.dirty = true;
        Ok(())
    }

    fn note(&mut self, note: jobs::Note) {
        let key = (note.project.clone(), note.job);
        // A cancelled task of the same job may still report; only the
        // latest queueing counts.
        if self.rendering.get(&key).is_none_or(|r| r.task != note.task) {
            return;
        }
        let Some(store) = self.stores.get_mut(&note.project) else {
            return;
        };
        match note.kind {
            jobs::NoteKind::State(state, progress) => {
                let _ = store.set_job(note.job, state, progress);
                if let Some(entry) = self.rendering.get_mut(&key) {
                    entry.state = store_state(state);
                    entry.progress = f32::from(progress) / 1000.0;
                }
            }
            jobs::NoteKind::Done {
                output,
                spans,
                revision,
            } => {
                self.rendering.remove(&key);
                let current = store.input_revision(&note.job_work).unwrap_or(u64::MAX);
                let accepted = super::edit::accept_render(super::edit::RenderCheck {
                    job_revision: revision,
                    current_revision: current,
                    deleted: false,
                    cancelled: false,
                    verified: true,
                });
                let stored = accepted
                    && store.commit_output(output).is_ok()
                    && store.set_spans(note.job, &spans).is_ok();
                let _ = store.set_job(
                    note.job,
                    if stored {
                        JobState::Ready
                    } else {
                        JobState::Failed
                    },
                    if stored { 1000 } else { 0 },
                );
                self.finished(
                    note.project,
                    note.job,
                    if stored { "ready" } else { "failed" },
                    None,
                );
            }
            jobs::NoteKind::Planned { spans } => {
                let _ = store.set_spans(note.job, &spans);
            }
            jobs::NoteKind::Failed(reason) => {
                self.rendering.remove(&key);
                let _ = store.set_job(note.job, JobState::Failed, 0);
                self.finished(note.project, note.job, "failed", Some(reason));
            }
        }
        self.dirty = true;
    }

    fn finished(
        &mut self,
        project: String,
        job: i64,
        state: &'static str,
        reason: Option<&'static str>,
    ) {
        self.last_render.insert(
            project.clone(),
            RenderStatus {
                job: id_of(&project, 'j', job),
                state,
                progress: if state == "ready" { 1.0 } else { 0.0 },
                reason,
            },
        );
        self.dirty = true;
    }

    /// A reader for a stored result, for export: `(reader, output, name)`.
    pub fn result(&mut self, render: &str, version: &str) -> Result<(Store, i64, String)> {
        let (project, job) = parse_id(render, 'j')?;
        let store = self.existing(&project)?;
        let info = store.job(job)?.ok_or("unknown")?;
        if info.state != JobState::Ready {
            return Err("unknown");
        }
        let output = info.output.ok_or("unknown")?;
        if version != output.to_string() {
            return Err("stale");
        }
        Ok((store.reader()?, output, format!("hhh timelapse {job}")))
    }

    /// Hands a seek or play request to the player thread.
    pub fn player(
        &mut self,
        request: jobs::PlayerRequest,
    ) -> Result<mpsc::Receiver<Result<jobs::Played>>> {
        let (project, target) = match (&request.track, &request.render) {
            (Some(track), None) => {
                let (project, id) = parse_id(track, 't')?;
                (project, jobs::Shown::Track(id))
            }
            (None, Some(render)) => {
                let (project, id) = parse_id(render, 'j')?;
                (project, jobs::Shown::Result(id))
            }
            _ => return Err("invalid"),
        };
        let store = self.existing(&project)?;
        let source = jobs::resolve(store, &target)?;
        let reader = store.reader()?;
        let link = match &mut self.player {
            Some(link) => link,
            slot => slot.insert(jobs::PlayerLink::launch()?),
        };
        link.seek(reader, source, request)
    }
    pub fn control(&self, control: jobs::Control) -> Result<mpsc::Receiver<Result<jobs::Played>>> {
        self.player.as_ref().ok_or("stale")?.control(control)
    }
}

struct Running {
    cancel: Arc<AtomicBool>,
    state: &'static str,
    progress: f32,
    /// The task queued for it; notes of earlier tasks are ignored.
    task: u64,
}

/// Reject unsafe product strings rather than trying to salvage a filename.
fn display_name(name: String) -> Option<String> {
    if name.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}' | '\u{feff}'
            )
    }) {
        return None;
    }
    let text = name.trim();
    if text.is_empty()
        || text.chars().count() > 80
        || text.contains(['/', '\\', '@', ':'])
        || text.split_whitespace().any(|s| {
            s.split_once('.')
                .is_some_and(|(a, b)| !a.is_empty() && b.chars().any(char::is_alphabetic))
        })
        || ["Window ", "창 "].iter().any(|prefix| {
            text.strip_prefix(prefix)
                .is_some_and(|n| n.parse::<u32>().is_ok())
        })
    {
        return None;
    }
    Some(text.to_owned())
}

impl WindowName {
    fn new(ordinal: u32, app: Option<String>) -> Self {
        Self {
            alias: format!("Window {ordinal}"),
            ordinal,
            app_display_name: app,
            app_index: None,
        }
    }
}

/// Work-scoped numbering lives across pauses and stopped windows, but never
/// goes into the track database, analytics or a rendered file.
struct SessionNames {
    project: String,
    session: String,
    tracks: BTreeMap<i64, WindowName>,
}
impl SessionNames {
    fn matches(&self, project: &str, session: &str) -> bool {
        self.project == project && self.session == session
    }

    fn preview(&self, app: Option<String>) -> WindowName {
        let mut name = WindowName::new(self.tracks.len() as u32 + 1, app);
        if let Some(app) = &name.app_display_name {
            let count = self
                .tracks
                .values()
                .filter(|t| t.app_display_name.as_ref() == Some(app))
                .count();
            // A literal product such as "Studio 2" can coincide with the
            // second window of "Studio". Give the literal its own index too.
            let numbered = app.rsplit_once(' ').is_some_and(|(base, suffix)| {
                let Ok(i) = suffix.parse::<u32>() else {
                    return false;
                };
                self.tracks
                    .values()
                    .any(|t| t.app_display_name.as_deref() == Some(base) && t.app_index == Some(i))
            });
            if count > 0 || numbered {
                name.app_index = Some(count as u32 + 1);
            }
        }
        name
    }

    fn add(&mut self, id: i64, app: Option<String>) {
        let name = self.preview(app);
        if name.app_index == Some(2)
            && let Some(first) = self
                .tracks
                .values_mut()
                .find(|t| t.app_display_name == name.app_display_name)
        {
            first.app_index = Some(1);
        }
        if let (Some(app), Some(n)) = (&name.app_display_name, name.app_index) {
            let first = format!("{app} 1");
            let next = format!("{app} {n}");
            for existing in self.tracks.values_mut() {
                if existing.app_index.is_none()
                    && existing
                        .app_display_name
                        .as_ref()
                        .is_some_and(|s| s == &first || s == &next)
                {
                    existing.app_index = Some(1);
                }
            }
        }
        self.tracks.insert(id, name);
    }
}

fn id_of(project: &str, kind: char, n: i64) -> String {
    id(project, kind, n)
}

fn store_state(state: JobState) -> &'static str {
    match state {
        JobState::Queued => "queued",
        JobState::Planning => "planning",
        JobState::Rendering => "rendering",
        JobState::Verifying => "verifying",
        JobState::Ready => "ready",
        JobState::Cancelled => "cancelled",
        JobState::Failed => "failed",
    }
}

/// One save of the session as the tracking thread knows it.
#[derive(Clone, Debug)]
pub struct RowInfo {
    pub row: i64,
    pub source: MarkerSource,
    /// First observation in UTC ms, when the record says.
    pub at: Option<i64>,
}

pub struct PageRequest {
    pub project: String,
    pub session: String,
    pub db: PathBuf,
    pub rows: Vec<RowInfo>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

pub struct LinkRequest {
    pub project: String,
    pub session: String,
    pub db: PathBuf,
    pub row: i64,
    pub source: MarkerSource,
    pub track: Option<String>,
    pub revision: u64,
}

/// The most result frames one timeline page carries per render.
const PAGE_FRAMES: u64 = 2_400;

/// The most result frames one timeline page carries over all its renders:
/// up to four ready renders keep [`PAGE_FRAMES`] each, more share it.
const PAGE_RENDER_FRAMES: u64 = 4 * PAGE_FRAMES;

/// Each ready render's share of [`PAGE_RENDER_FRAMES`], never zero.
fn render_budget(ready: usize) -> u64 {
    (PAGE_RENDER_FRAMES / ready.max(1) as u64).clamp(1, PAGE_FRAMES)
}

/// A rendered result's frames as `(output frame, source time, track)`,
/// at most `budget` of them plus the final one, however many spans
/// there are. A long result has one per output frame, so the list is
/// thinned evenly over all spans together. While they fit in half of it,
/// each span also keeps its first and last frame, so the included source
/// ranges stay exact.
fn sampled_frames(spans: &[store::EditSpan], budget: u64) -> Vec<(u32, i64, i64)> {
    let count = |s: &store::EditSpan| s.output_end.saturating_sub(s.output_start).max(1);
    let total: u64 = spans.iter().map(|s| u64::from(count(s))).sum();
    let budget = budget.max(1);
    let ends = spans.len() as u64 * 2;
    let keep_ends = ends <= budget / 2;
    let budget = if keep_ends { budget - ends } else { budget };
    let stride = total.div_ceil(budget).max(1);
    let mut out = Vec::new();
    // Each frame's place across all spans.
    let mut first = 0u64;
    for span in spans {
        let n = count(span);
        let kept = |k: &u32| {
            let at = first + u64::from(*k);
            at.is_multiple_of(stride) || at + 1 == total || (keep_ends && (*k == 0 || *k == n - 1))
        };
        for k in (0..n).filter(kept) {
            let at = span.source.start + span.source.len() * i64::from(k) / i64::from(n);
            out.push((span.output_start + k, at, span.track));
        }
        first += u64::from(n);
    }
    out
}

/// A short digest of what a deletion covers: which windows and which
/// results. A new window or render changes it. More footage of a listed
/// window, or that window ending, does not: the whole window goes either
/// way, so the deletion covers no more than the person confirmed.
fn impact_version(tracks: &BTreeSet<i64>, jobs: &BTreeSet<i64>) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (tracks, jobs).hash(&mut h);
    format!("{:016x}", h.finish())
}

pub struct DeleteRequest {
    pub project: String,
    pub db: PathBuf,
    pub run: Option<String>,
    pub track: Option<String>,
    pub render: Option<String>,
    /// The preview's version the person confirmed; `None` only previews.
    pub confirm: Option<String>,
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

/// UTC ms of an RFC 3339 time such as `2026-12-19T09:30:12.345+09:00`.
pub fn rfc3339_ms(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut at = 19;
    let mut millis = 0;
    if b.get(at) == Some(&b'.') {
        let digits = b[at + 1..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        let frac = &text[at + 1..at + 1 + digits.min(3)];
        millis = frac.parse::<i64>().ok()? * 10i64.pow(3 - frac.len() as u32);
        at += 1 + digits;
    }
    let offset = match b.get(at)? {
        b'Z' | b'z' if at + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if at + 6 == b.len() && b[at + 3] == b':' => {
            let minutes = num(at + 1..at + 3)? * 60 + num(at + 4..at + 6)?;
            if *sign == b'+' { minutes } else { -minutes }
        }
        _ => return None,
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset * 60;
    Some(seconds * 1_000 + millis)
}
