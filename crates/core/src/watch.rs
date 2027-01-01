//! A single owner drains OS hints, reopens stable candidates and commits verified versions.
use crate::store::Verified;
use crate::{
    contract::validate_record,
    edition::Edition,
    export::digest,
    scope::{Scope, eligible},
    store::{Commit, Store},
    text::{compare_text, tokens},
    version::Candidate,
};
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{ModifyKind, RenameMode},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
#[cfg(any(windows, target_os = "macos"))]
#[path = "watch_folder.rs"]
mod folder_recovery;
#[cfg(all(test, any(windows, target_os = "macos")))]
#[path = "watch_folder_recovery_tests.rs"]
mod folder_resume_tests;
#[cfg(target_os = "macos")]
#[path = "native_pairs.rs"]
mod native_pairs;
#[cfg(windows)]
#[path = "windows_replace.rs"]
mod windows_replace;
type Result<T> = std::result::Result<T, &'static str>;
// In a below-normal host (base 6), match ordinary Windows scheduling (8)
// for the dedicated observer and its two bounded analysis passes. In an
// ordinary host, put only the observer's own thread one step ahead (9). It
// mostly waits, but on a saturated computer each late turn can cost a save that
// is about to be overwritten. Whatever else the host does on that thread moves
// with it. Never reprioritize the process, an explicitly tuned thread, or the
// threads of an ordinary host that read whole files.
#[cfg(windows)]
pub(crate) mod dispatch {
    use std::{cell::Cell, os::windows::io::AsRawHandle, thread::JoinHandle};
    use windows_sys::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentThread, GetPriorityClass,
        GetThreadPriority, NORMAL_PRIORITY_CLASS, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL,
    };

    thread_local! {
        static ADJUSTED: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn adjusted() -> bool {
        ADJUSTED.get()
    }

    /// Whether the workers follow, and the observer's own priority.
    fn step(class: u32) -> Option<(bool, i32)> {
        match class {
            BELOW_NORMAL_PRIORITY_CLASS => Some((true, THREAD_PRIORITY_HIGHEST)),
            NORMAL_PRIORITY_CLASS => Some((false, THREAD_PRIORITY_ABOVE_NORMAL)),
            _ => None,
        }
    }

    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            ADJUSTED.set(false);
            // SAFETY: this guard stays on the calling thread, even on unwind.
            unsafe {
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL);
            }
        }
    }

    pub(super) fn run<T>(work: impl FnOnce() -> T) -> T {
        // SAFETY: pseudo handles are used only by the calling thread.
        let raised = unsafe {
            step(GetPriorityClass(GetCurrentProcess())).and_then(|(background, priority)| {
                (GetThreadPriority(GetCurrentThread()) == THREAD_PRIORITY_NORMAL
                    && SetThreadPriority(GetCurrentThread(), priority) != 0)
                    .then_some(background)
            })
        };
        let _restore = raised.map(|background| {
            // Only a background host passes its adjustment on to its workers.
            ADJUSTED.set(background);
            Restore
        });
        work()
    }

    pub(super) fn align<T>(worker: &JoinHandle<T>) {
        if ADJUSTED.get() {
            // SAFETY: this is a new dedicated analysis thread. Its handle is
            // still owned here. Adjust before waiting for its first timeslice.
            unsafe {
                if GetPriorityClass(GetCurrentProcess()) == BELOW_NORMAL_PRIORITY_CLASS {
                    SetThreadPriority(worker.as_raw_handle(), THREAD_PRIORITY_HIGHEST);
                }
            }
        }
    }

    /// A shared reader takes on the adjustment of the observer it now works
    /// for, and keeps it while it waits for the next file. Raised only once
    /// it runs, it would first wait behind every busy program for its turn.
    pub(crate) fn reader(raise: bool) {
        // SAFETY: only the calling thread, which this module's host created.
        unsafe {
            let raise =
                raise && GetPriorityClass(GetCurrentProcess()) == BELOW_NORMAL_PRIORITY_CLASS;
            ADJUSTED.set(raise);
            SetThreadPriority(
                GetCurrentThread(),
                if raise {
                    THREAD_PRIORITY_HIGHEST
                } else {
                    THREAD_PRIORITY_NORMAL
                },
            );
        }
    }

    /// The thread that lists other files follows the observer's adjustment
    /// only while it records changes. Listing a whole project keeps the
    /// priority of its host. `now` is what the thread already has.
    pub(super) fn follow(adjusted: bool, recording: bool, now: &mut bool) {
        let raise = adjusted && recording;
        if raise == *now {
            return;
        }
        // SAFETY: only the calling thread, which this module's host created.
        unsafe {
            if GetPriorityClass(GetCurrentProcess()) != BELOW_NORMAL_PRIORITY_CLASS && raise {
                return;
            }
            let priority = if raise {
                THREAD_PRIORITY_HIGHEST
            } else {
                THREAD_PRIORITY_NORMAL
            };
            if SetThreadPriority(GetCurrentThread(), priority) != 0 {
                *now = raise;
            }
        }
    }

    // notify owns a separate Windows completion thread. Aligning the tracker
    // alone cannot help if the first notice is delivered after the next save.
    // Prime that private thread before attaching the project. Never write a
    // probe into the selected tree or send it through the event queue.
    pub(super) fn watcher(
        handler: impl notify::EventHandler,
        config: notify::Config,
    ) -> notify::Result<notify::RecommendedWatcher> {
        use notify::Watcher;
        if !ADJUSTED.get() {
            return notify::RecommendedWatcher::new(handler, config);
        }
        primed(handler, config)
    }

    fn primed(
        mut handler: impl notify::EventHandler,
        config: notify::Config,
    ) -> notify::Result<notify::RecommendedWatcher> {
        use notify::{RecommendedWatcher, RecursiveMode, Watcher};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        let Ok(dir) = tempfile::tempdir() else {
            return RecommendedWatcher::new(handler, config);
        };
        let (ready, rx) = mpsc::sync_channel(1);
        let warming = Arc::new(AtomicBool::new(true));
        let initial = Arc::clone(&warming);
        let mut watcher = RecommendedWatcher::new(
            move |event| {
                if initial.load(Ordering::Acquire) {
                    // SAFETY: only this watcher's own Windows callback thread.
                    // Its lifetime ends with the watcher. Leave manually tuned
                    // threads and other process classes alone.
                    unsafe {
                        if GetPriorityClass(GetCurrentProcess()) == BELOW_NORMAL_PRIORITY_CLASS
                            && GetThreadPriority(GetCurrentThread()) == THREAD_PRIORITY_NORMAL
                        {
                            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                        }
                    }
                    let _ = ready.try_send(());
                    return;
                }
                handler.handle_event(event);
            },
            config,
        )?;
        if watcher
            .watch(dir.path(), RecursiveMode::NonRecursive)
            .is_ok()
        {
            if std::fs::File::create_new(dir.path().join("ready")).is_ok() {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
            }
            // Synchronous detach. Never reuse a watcher with an extra scope.
            watcher.unwatch(dir.path())?;
        }
        warming.store(false, Ordering::Release);
        Ok(watcher)
    }

    #[test]
    fn priming_forwards_only_project_events_including_the_first_save() {
        use notify::{RecursiveMode, Watcher};
        use std::{sync::mpsc, time::Duration};
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watcher = primed(tx, notify::Config::default()).unwrap();
        assert!(rx.try_recv().is_err());
        watcher.watch(&root, RecursiveMode::Recursive).unwrap();
        let first = root.join("first.docx");
        std::fs::write(&first, b"first").unwrap();
        let event = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        assert_eq!(event.paths, vec![first]);
    }

    #[test]
    fn observer_restores_the_callers_priority() {
        // SAFETY: only query the current thread.
        let priority = || unsafe { GetThreadPriority(GetCurrentThread()) };
        let before = priority();
        run(|| {
            let observing = priority();
            run(|| assert_eq!(priority(), observing));
            assert_eq!(priority(), observing);
        });
        assert_eq!(priority(), before);
        assert!(!ADJUSTED.get());
    }

    #[test]
    fn an_ordinary_host_favours_only_its_observer() {
        use windows_sys::Win32::System::Threading::HIGH_PRIORITY_CLASS;
        // SAFETY: only query the current process and thread.
        let priority = || unsafe { GetThreadPriority(GetCurrentThread()) };
        assert_eq!(
            [
                BELOW_NORMAL_PRIORITY_CLASS,
                NORMAL_PRIORITY_CLASS,
                HIGH_PRIORITY_CLASS
            ]
            .map(step),
            [
                Some((true, THREAD_PRIORITY_HIGHEST)),
                Some((false, THREAD_PRIORITY_ABOVE_NORMAL)),
                None
            ]
        );
        if unsafe { GetPriorityClass(GetCurrentProcess()) } != NORMAL_PRIORITY_CLASS {
            return;
        }
        run(|| {
            assert_eq!(priority(), THREAD_PRIORITY_ABOVE_NORMAL);
            // Analysis and notification threads keep their ordinary turn.
            assert!(!adjusted());
            let worker = std::thread::spawn(move || {
                // SAFETY: only query the current thread.
                unsafe { GetThreadPriority(GetCurrentThread()) }
            });
            align(&worker);
            assert_eq!(worker.join().unwrap(), THREAD_PRIORITY_NORMAL);
        });
        assert_eq!(priority(), THREAD_PRIORITY_NORMAL);
    }
}

/// Run the dedicated file observation loop of the desktop app or the CLI. This does not change the
/// caller's process class or the stability and verification deadlines.
pub fn run_observer<T>(work: impl FnOnce() -> T) -> T {
    #[cfg(windows)]
    return dispatch::run(work);
    #[cfg(not(windows))]
    work()
}

const QUIET: Duration = Duration::from_millis(750);
// A Windows save stalled while the original occupies a temporary backup name.
// This is an upper bound on waiting, never evidence that two files are related.
const REPLACE_WAIT: Duration = Duration::from_secs(3);
// Only a live, small package with a verified index can use the early sample.
// Even then, always reopen after VERIFY and keep both digest checks.
#[cfg(any(windows, target_os = "macos"))]
const PACKAGE_QUIET: Duration = Duration::from_millis(10);
const VERIFY: Duration = Duration::from_millis(250);
/// A save whose notices keep coming for longer than this starts a new
/// generation, so a file written without pause cannot keep an old instant.
const BURST: Duration = Duration::from_secs(10);
const INTERVAL: Duration = Duration::from_secs(900);
/// A pass could not list every folder: one was moved, deleted or not
/// accessible. Only this code may clear on a fresh pass. The file code
/// "unavailable" remains for a document that failed after reader retries.
pub const FOLDER_UNAVAILABLE: &str = "folder_unavailable";
#[path = "watch_hash.rs"]
pub(crate) mod hashing;
#[path = "watch_schedule.rs"]
mod schedule;
use hashing::{Phase, Worker};

#[cfg(debug_assertions)]
#[path = "watch_timing.rs"]
mod timing;
#[cfg(debug_assertions)]
pub use timing::{SaveStage, SaveTiming};

/// One committed version, with the save generation it closed.
/// Process-local: never store `received` or put either field in a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved {
    pub row: i64,
    /// First notice of this save generation, only for a live snapshot.
    pub received: Option<Instant>,
    /// The admission ticket (intent sequence) the commit consumed.
    pub generation: Option<i64>,
    /// `"local_snapshot"` or `"rescan"`, as written in the record.
    pub source: &'static str,
}

struct Write {
    local_changes: Option<crate::store::detail::Extras>,
    scene: Option<(Vec<u8>, Option<crate::store::scenes::Picture>, bool)>,
    #[cfg(debug_assertions)]
    analyzed: Instant,
    #[cfg(target_os = "macos")]
    displaced: Option<String>,
    expected: Option<crate::store::Revision>,
    epoch: u64,
    previous: Option<i64>,
    moved: Option<(String, String)>,
    hash: String,
    record: Value,
    tokens: Option<Vec<[u8; 32]>>,
    // Proves that this version was current after both digests. Without it a
    // newer notice discards the result.
    #[cfg(windows)]
    seal: Option<seal::Seal>,
}

/// A folder seen under its new name, until its documents have followed.
#[cfg(windows)]
struct MovedFolder {
    from: PathBuf,
    to: PathBuf,
    // Tried again until then: a program can briefly hold one of the files.
    until: Instant,
    due: Instant,
}

#[cfg(any(windows, target_os = "macos"))]
struct FolderMove {
    from: PathBuf,
    to: PathBuf,
    identity: String,
    before: String,
    after: String,
}
#[cfg(any(windows, target_os = "macos"))]
impl FolderMove {
    fn original(&self, new: &Path) -> Option<PathBuf> {
        Some(self.from.join(new.strip_prefix(&self.to).ok()?))
    }
    fn valid(&self, scope: &Scope) -> bool {
        scope.parent_identity(&self.to).as_ref() == Ok(&self.after)
            && scope.folder_id(&self.to).as_ref() == Ok(&self.identity)
            && scope
                .moved_away(&self.from, &self.before, &self.to, true)
                .unwrap_or(false)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Live,
    Periodic,
    Recovery,
}
impl Source {
    fn rescan(self) -> bool {
        self != Self::Live
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Early {
    Package,
    // Only the first metadata sample overlaps the quiet period. No bytes
    // are read and no version can commit before the full quiet period.
    Version,
    // Another file now holds the document's name, as after a save through a
    // temporary file. Same schedule as `Version`, for every format. Links to
    // the earlier file still need their own proof.
    #[cfg(windows)]
    Replaced,
}

struct Job {
    detailed_change: bool,
    // First notice of this save generation; live jobs only.
    received: Option<Instant>,
    sample: Option<crate::scope::Stamp>,
    #[cfg(windows)]
    move_from: Option<(PathBuf, crate::scope::Stamp)>,
    #[cfg(windows)]
    replace: Option<windows_replace::Proof>,
    #[cfg(windows)]
    admission: Option<crate::scope::Stamp>,
    #[cfg(windows)]
    latest_notice: Instant,
    #[cfg(debug_assertions)]
    progress: timing::Progress,
    #[cfg(any(windows, target_os = "macos"))]
    queued: Instant,
    #[cfg(any(windows, target_os = "macos"))]
    early: Option<Early>,
    // An interrupted write can be sampled early again only if
    // a later notice leads to changed metadata on the very same file.
    #[cfg(any(windows, target_os = "macos"))]
    interrupted: Option<crate::scope::Stamp>,
    first: Option<(crate::scope::Stamp, bool)>,
    worker: Option<Worker>,
    // Both digests agreed and the reader slot is free again. The file is
    // reopened and checked once more right before the shared commit.
    ready: Option<Box<batch::Ready>>,
    due: Instant,
    claimed: bool,
    // Claimed with a neighbour's transaction, before this file was sampled.
    claimed_ahead: bool,
    retry: u8,
    source: Source,
    intent: Option<i64>,
}

#[cfg(any(windows, target_os = "macos"))]
impl Job {
    #[cfg(windows)]
    fn verification_due(&self, observed: Instant) -> Instant {
        // A busy owner can reach the scheduled metadata check late. Only
        // credit time witnessed by a matching handle opened for THIS notice.
        // queued is recorded after admission. Keep the entire quiet
        // window after the most recent callback, not the timeline origin.
        if self.source == Source::Live
            && self.move_from.is_none()
            && (self.early == Some(Early::Replaced)
                || self.early == Some(Early::Version) && self.replace.is_none())
            && self.interrupted.is_none()
            && self.retry == 0
            && let (Some(admission), Some((first, false))) = (&self.admission, &self.first)
            && admission == first
        {
            return (self.queued + VERIFY).max(self.latest_notice + QUIET);
        }
        if self.early.is_none() && self.interrupted.is_some() {
            // A limited package starts over with a fresh pair of samples.
            // Reuse only the last notification's clock, never the bytes.
            let unchanged = self.source == Source::Live
                && self.move_from.is_none()
                && self.replace.is_none()
                && self.admission == self.interrupted
                && self.first.as_ref().map(|(stamp, _)| stamp) == self.interrupted.as_ref();
            let since = if unchanged {
                self.latest_notice
            } else {
                self.queued
            };
            return (observed + VERIFY).max(since + QUIET);
        }
        observed + VERIFY
    }

    fn replaced(&self) -> bool {
        #[cfg(windows)]
        return self.early == Some(Early::Replaced);
        #[cfg(not(windows))]
        false
    }

    /// The bytes being read belong to a large file, which never shares a
    /// commit.
    fn large_sample(&self) -> bool {
        let sample = self.sample.as_ref();
        sample.is_some_and(|stamp| stamp.len() >= hashing::THRESHOLD)
    }

    fn defer(&mut self) {
        // Keep the admitted ticket, but discard BOTH samples and the worker.
        self.early = None;
        self.sample = None;
        #[cfg(debug_assertions)]
        {
            self.progress.deferred = true;
        }
        self.first = None;
        self.worker = None;
        self.due = self.queued + QUIET;
    }
}

#[derive(Default, serde::Serialize)]
pub struct PendingPage {
    pub total: usize,
    pub files: Vec<PathBuf>,
    pub next: Option<PathBuf>,
}

struct InspectionLease(Arc<AtomicBool>);
impl Drop for InspectionLease {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release)
    }
}
/// A request for one current row. No untrusted path is accepted by the host.
pub struct Inspection {
    scene_index: Option<crate::reader::asset_refs::Index>,
    opened: crate::scope::Opened,
    hash: String,
    stop: Arc<AtomicBool>,
}
impl Inspection {
    pub fn analyze(&self) -> Result<Value> {
        static SLOT: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _slot = SLOT.try_lock().map_err(|_| "busy")?;
        let file = &self.opened.file;
        if self.stop.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let format =
            crate::registry::format(Path::new(&self.opened.relative)).ok_or("unsupported")?;
        if file.metadata().map_err(|_| "unavailable")?.len()
            > crate::reader::details::input_limit(format)
        {
            return Err("limited");
        }
        if digest(file)? != self.hash {
            return Err("stale");
        }
        let result = crate::reader::inspect_handle(
            format,
            file.try_clone().map_err(|_| "unavailable")?,
            &self.stop,
            self.scene_index.as_ref(),
        )?;
        if self.stop.load(Ordering::Acquire) || digest(file)? != self.hash {
            return Err("stale");
        }
        Ok(result)
    }
}

// On Windows the host can be inside a disk sync while a package or a
// newly renamed document arrives. Remember a scoped metadata sample
// for that exact notification.
// Full queues, delayed threads or mismatched samples leave the ordinary
// observer unchanged. No document bytes or process-wide timer changes.
#[cfg(windows)]
mod package_witness {
    use super::*;
    use crate::scope::Stamp;
    use std::{collections::VecDeque, sync::Mutex};

    const LIMIT: usize = 64;
    type Notice = (Instant, PathBuf, bool);
    type Seen = ((Instant, PathBuf), Stamp, Instant);
    #[derive(Default)]
    pub(super) struct Samples(Arc<Mutex<VecDeque<Seen>>>);

    impl Samples {
        pub(super) fn start(&self, scope: &Scope) -> Option<mpsc::SyncSender<Notice>> {
            let root = scope.root_identity().ok()?;
            let grant = Scope::new(scope.root(), &scope.exclusions()).ok()?;
            if grant.root_identity().ok()? != root {
                return None;
            }
            let (send, rx) = mpsc::sync_channel::<Notice>(LIMIT);
            let weak = Arc::downgrade(&self.0);
            std::thread::Builder::new()
                .name("hhh-package-stamp".into())
                .spawn(move || {
                    for (at, path, renamed) in rx {
                        let Some(samples) = weak.upgrade() else { break };
                        if at.elapsed() >= VERIFY
                            || !eligible(&path)
                            || !renamed
                                && !matches!(
                                    crate::registry::format(&path),
                                    Some("docx" | "hwpx" | "xlsx" | "pptx" | "kra")
                                )
                        {
                            continue;
                        }
                        let Ok(stamp) = grant.stamp(&path) else {
                            continue;
                        };
                        let seen = Instant::now();
                        if let Ok(mut entries) = samples.try_lock() {
                            if entries.len() == LIMIT {
                                entries.pop_front();
                            }
                            entries.push_back(((at, path), stamp, seen));
                        }
                    }
                })
                .ok()?;
            Some(send)
        }

        pub(super) fn due(&self, path: &Path, job: &Job) -> Option<Instant> {
            let renamed =
                job.replaced() && job.replace.is_some() && job.claimed && job.intent.is_some();
            let package = job.early == Some(Early::Package) && job.replace.is_none();
            if job.source != Source::Live
                || !(renamed || package)
                || job.retry != 0
                || job.move_from.is_some()
                || job.interrupted.is_some()
            {
                return None;
            }
            let (first, false) = job.first.as_ref()? else {
                return None;
            };
            if first.len() == 0 || Some(first) != job.admission.as_ref() {
                return None;
            }
            let mut entries = self.0.try_lock().ok()?;
            let pos = entries.iter().position(|((at, p), stamp, _)| {
                *at == job.latest_notice && p == path && stamp == first
            })?;
            let (_, _, seen) = entries.remove(pos)?;
            if renamed {
                // The first byte still follows BOTH the quiet period and
                // a full verification interval after this matching stamp.
                return Some((seen + VERIFY).max(job.latest_notice + QUIET));
            }
            Some(seen.max(job.latest_notice + PACKAGE_QUIET) + VERIFY)
        }
    }

    #[test]
    fn a_replacement_witness_preserves_the_entire_quiet_period() {
        use notify::event::{CreateKind, RemoveKind};
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("sample.tscn");
        let temp = root.join("sample.tscn.tmp");
        std::fs::write(&path, "[gd_scene format=3]\n").unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [9; 32]).unwrap();
        t.reconcile().unwrap();
        std::fs::write(
            &temp,
            "[gd_scene format=3]\n[node name=\"value\" type=\"Node\"]\n",
        )
        .unwrap();
        std::fs::rename(&temp, &path).unwrap();
        let at = Instant::now() - QUIET;
        for (kind, p) in [
            (EventKind::Create(CreateKind::File), &temp),
            (EventKind::Modify(ModifyKind::Any), &temp),
            (EventKind::Remove(RemoveKind::File), &path),
            (EventKind::Modify(ModifyKind::Name(RenameMode::From)), &temp),
            (EventKind::Modify(ModifyKind::Name(RenameMode::To)), &path),
        ] {
            t.event((at, Event::new(kind).add_path(p.clone()))).unwrap();
        }
        let mut job = t.pending.remove(&path).unwrap();
        assert!(job.replace.is_some());
        let samples = Samples::default();
        let stamp = job.admission.clone().unwrap();
        let offer = |seen| {
            samples
                .0
                .lock()
                .unwrap()
                .push_back(((at, path.clone()), stamp.clone(), seen))
        };
        offer(at + Duration::from_millis(50));
        assert_eq!(t.prepare(&path, &mut job), Err("checking"));
        assert_eq!(samples.due(&path, &job), None);
        t.claim(&path, &mut job).unwrap();
        let proof = job.replace.take();
        assert_eq!(samples.due(&path, &job), None);
        job.replace = proof;
        assert_eq!(samples.due(&path, &job), Some(at + QUIET));
        assert_eq!(samples.due(&path, &job), None);
        offer(at + QUIET);
        assert_eq!(samples.due(&path, &job), Some(at + QUIET + VERIFY));
    }

    #[test]
    fn a_package_witness_is_scoped_to_one_matching_live_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let mut tracker = Tracker::with_key(&root, &base.join("db"), &[], [29; 32]).unwrap();
        let path = root.join("draft.docx");
        std::fs::write(&path, b"first").unwrap();
        let at = Instant::now();
        tracker.schedule(
            path.clone(),
            Source::Live,
            None,
            Some((at, EventKind::Modify(ModifyKind::Any))),
        );
        let mut job = tracker.pending.remove(&path).unwrap();
        assert_eq!(tracker.prepare(&path, &mut job), Err("checking"));
        let samples = Samples::default();
        let stamp = job.admission.clone().unwrap();
        let observed = at + Duration::from_millis(42);
        let offer = |event, stamp| {
            samples
                .0
                .lock()
                .unwrap()
                .push_back(((event, path.clone()), stamp, observed))
        };
        offer(at - Duration::from_millis(1), stamp.clone());
        assert_eq!(samples.due(&path, &job), None);
        std::fs::write(&path, b"changed").unwrap();
        offer(at, tracker.scope.stamp(&path).unwrap());
        assert_eq!(samples.due(&path, &job), None);
        offer(at, stamp);
        job.retry = 1;
        assert_eq!(samples.due(&path, &job), None);
        job.retry = 0;
        assert_eq!(samples.due(&path, &job), Some(observed + VERIFY));
        assert_eq!(samples.due(&path, &job), None);
    }
}

// notify runs on a backend thread. Never inspect a path or wait for room
// here. A malformed or oversized batch requires the same recovery as a drop.
fn enqueue(
    tx: &mpsc::SyncSender<(Instant, Event)>,
    lost: &AtomicBool,
    received: Instant,
    event: notify::Result<Event>,
) {
    if let Ok(event) = event
        && !crate::hints::incomplete(&event)
        && (event.kind.is_access() || tx.try_send((received, event)).is_ok())
    {
        return;
    }
    lost.store(true, Ordering::Release);
}

#[cfg(debug_assertions)]
#[derive(Default)]
struct CallbackStats {
    calls: std::sync::atomic::AtomicU64,
    peak_ns: std::sync::atomic::AtomicU64,
}

#[path = "watch_batch.rs"]
mod batch;
#[path = "watch_fallback.rs"]
pub(crate) mod fallback;
#[path = "watch_index.rs"]
mod index;
#[cfg(windows)]
#[path = "watch_seal.rs"]
mod seal;
use fallback::Action;
#[cfg(windows)]
#[path = "watch_contention.rs"]
mod contention;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileOptions {
    pub other: bool,
    pub files: bool,
}

pub struct Tracker {
    file_options: Option<FileOptions>,
    capture_generation: Option<Vec<u8>>,
    #[cfg(windows)]
    capture_wait: Option<contention::Capture>,
    #[cfg(windows)]
    capture_failed: bool,
    #[cfg(windows)]
    in_delivery: bool,
    ledger_path: PathBuf,
    // Latest verified basis only. No open handles, scene captures or published
    // history until the desktop explicitly activates this observer.
    staged: Option<BTreeMap<PathBuf, (String, String, Write)>>,
    index: Option<index::Worker>,
    streaming: Option<PathBuf>,
    session: Option<String>,
    #[cfg(debug_assertions)]
    stats: Arc<CallbackStats>,
    inspection: InspectionLease,
    #[cfg(target_os = "macos")]
    pairs: Option<native_pairs::Pairs>,
    location_changed: bool,
    automatic_replacement: bool,
    #[cfg(any(windows, target_os = "macos"))]
    folders: BTreeMap<PathBuf, String>,
    // Folders of recorded documents whose name was just taken away, and the
    // pairs proven by the folder's own file ID. Windows never names children.
    #[cfg(windows)]
    left: Vec<(Instant, PathBuf)>,
    #[cfg(windows)]
    folder_moves: Vec<MovedFolder>,
    // Names that another file took over without proof since the version in
    // `present` was read.
    #[cfg(windows)]
    foreign: BTreeSet<PathBuf>,
    #[cfg(windows)]
    fresh: Vec<windows_replace::Fresh>,
    // Files that had already changed when their sealed version was committed.
    #[cfg(windows)]
    looks: BTreeMap<PathBuf, Instant>,
    backlog: bool,
    checkpoint_open: bool,
    live_turns: u8,
    scope: Scope,
    store: Store,
    key: [u8; 32],
    epoch: u64,
    watch_started: std::time::SystemTime,
    _watcher: RecommendedWatcher,
    rx: Receiver<(Instant, Event)>,
    shadow: Option<(crate::hints::Hints, u64, u64)>,
    lost: Arc<AtomicBool>,
    #[cfg(windows)]
    notice_waiting: Arc<AtomicBool>,
    #[cfg(windows)]
    witnesses: package_witness::Samples,
    pending: schedule::Pending,
    // None marks a removal. Only a verified current snapshot can seed a periodic skip.
    #[cfg(windows)]
    rename_from: Option<(Instant, PathBuf, crate::scope::Stamp, bool)>,
    #[cfg(windows)]
    save_chain: Option<windows_replace::Chain>,
    // Names a file was renamed to since this turn began. Saves that are being
    // committed are not among the pending ones that keep this themselves.
    #[cfg(windows)]
    refilled: Vec<PathBuf>,
    #[cfg(windows)]
    parents: BTreeMap<PathBuf, String>,
    present: BTreeMap<PathBuf, Option<crate::scope::Stamp>>,
    next_scan: Instant,
    periodic: Option<crate::scope::InventoryPage>,
    // The last pass could not list every folder.
    incomplete: bool,
    // One of those folders is on a network volume.
    network: bool,
    // A late hint with unchanged metadata must not date an offline edit.
    recovery: BTreeMap<PathBuf, (Instant, crate::scope::Stamp)>,
    ignore_before: Option<Instant>,
    pub last_insert: Option<i64>,
    // At most one for a single tick, all of a shared commit for a batch.
    saved: Vec<Saved>,
    // Hold verified results for a shared commit. Only inside tick_batch and
    // commit_held.
    grouping: bool,
    // Rows were already committed when this error stopped the same call.
    failure: Option<&'static str>,
    #[cfg(debug_assertions)]
    last_timing: Vec<SaveTiming>,
    _lock: Option<std::fs::File>,
    skipped: BTreeMap<PathBuf, u64>,
    failed: BTreeMap<PathBuf, &'static str>,
    // Supported documents that are listed but could not be opened or
    // indexed, found by a pass or by a job. Reported with a count, they do not
    // block the project. A later save or a deletion of the file removes it,
    // and every complete pass replaces the set.
    unreadable: BTreeSet<PathBuf>,
    // Collected by the pass in progress.
    scan_unreadable: BTreeSet<PathBuf>,
    // The last complete pass could open none of its supported documents.
    unopenable: bool,
}

pub(crate) fn observer_lock(db: &Path, exclusive: bool) -> Result<std::fs::File> {
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(db.with_extension("lock"))
        .map_err(|_| "storage")?;
    if exclusive {
        lock.try_lock()
    } else {
        lock.try_lock_shared()
    }
    .map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => "already_tracking",
        std::fs::TryLockError::Error(_) => "storage",
    })?;
    Ok(lock)
}

fn optional_analysis(
    version: &mut crate::version::Version,
    opened: &crate::scope::Opened,
    choices: Option<PathBuf>,
    key: &[u8; 32],
    source: Source,
    stop: &AtomicBool,
) {
    let selected = choices.is_some_and(|path| {
        crate::store::catalog::optional_versions(&path, key, source == Source::Live)
            .is_ok_and(|formats| formats.contains(&version.format))
    });
    if selected && version.extra.policy.is_some() {
        version.extra.optional = Some(
            if opened.size > crate::reader::details::input_limit(version.format) {
                Err("limited")
            } else {
                crate::reader::optional_sample(version.format, &opened.file, stop, true).map(
                    |mut s| {
                        s.protect(key);
                        Box::new(s)
                    },
                )
            },
        );
    }
}

type Metrics = (Value, Option<Vec<[u8; 32]>>);
fn measure(
    opened: &crate::scope::Opened,
    version: &mut crate::version::Version,
    previous: Option<&crate::store::Head>,
    source: Source,
    key: &[u8; 32],
) -> Result<Metrics> {
    let mut layout = crate::reader::details::Layout::default();
    let snapshot = version
        .document_layout(&opened.file, Some(&mut layout))
        .map_err(|_| "unreadable")?;
    let (record, current) = if snapshot.is_none() {
        version.analyze(
            &opened.file,
            key,
            if source.rescan() {
                "rescan"
            } else {
                "local_snapshot"
            },
            if previous.is_some() {
                "changed"
            } else {
                "baseline"
            },
            previous.and_then(|h| h.tokens.as_deref()),
        )?
    } else {
        let snapshot = snapshot.ok_or("unreadable")?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let current = tokens(&snapshot.body, key, deadline);
        if current.is_some() {
            version.extra.bold_runs = Some(layout.bold_runs);
            version.extra.paragraphs = layout.collect(key, &[(String::new(), snapshot.body)]);
        }
        let now = OffsetDateTime::now_local()
            .unwrap_or_else(|_| OffsetDateTime::now_utc())
            .format(&Rfc3339)
            .map_err(|_| "clock")?;
        let mut record = json!({"schema_version":"1.0","analyzer":{"id":"hhh.docx","version":"1.0.0"},
 "observation":{"format":"docx","source":if source.rescan(){"rescan"}else{"local_snapshot"},
 "state":if previous.is_some(){"changed"}else{"baseline"},
 "revision_marks":{"insertions":snapshot.insertions,"deletions":snapshot.deletions}}});
        record[if source.rescan() {
            "analyzed_at"
        } else {
            "observed_at"
        }] = json!(now);
        let obs = &mut record["observation"];
        let mut limits = vec![];
        if source.rescan() && previous.is_some() {
            limits.push("gap")
        }
        match (previous, current.as_ref()) {
            (_, None) => limits.push("limited"),
            (None, Some(values)) => {
                limits.push("baseline");
                obs["metrics"] = json!({"characters":values.len()});
            }
            (Some(h), Some(values)) => match &h.tokens {
                None => limits.push("missing_basis"),
                Some(old) => {
                    if let Some((added, removed)) = compare_text(old, values, deadline) {
                        limits.push("local_comparison");
                        obs["changes"] =
                            json!({"characters_added":added,"characters_removed":removed});
                    } else {
                        limits.push("limited")
                    }
                }
            },
        }
        obs["limits"] = json!(limits);
        (record, current)
    };
    let record = validate_record(&serde_json::to_vec(&record).map_err(|_| "invalid")?)?;
    Ok((record, current))
}

impl Tracker {
    pub fn start(root: &Path, db: &Path, exclusions: &[PathBuf]) -> Result<Self> {
        let id = Scope::new(root, exclusions)?.root_identity()?;
        Self::start_selected(root, db, exclusions, &id)
    }
    pub fn start_selected(
        root: &Path,
        db: &Path,
        exclusions: &[PathBuf],
        selected: &str,
    ) -> Result<Self> {
        Self::start_selected_using(root, db, exclusions, selected, crate::vault::project_key)
    }
    /// Reuse the credential already verified during desktop restoration.
    /// Both paths require the selected root and the exclusive observer lock.
    pub fn start_selected_using(
        root: &Path,
        db: &Path,
        exclusions: &[PathBuf],
        selected: &str,
        key_for: impl FnOnce(&Path) -> Result<[u8; 32]>,
    ) -> Result<Self> {
        Self::start_for_session(root, db, exclusions, selected, key_for, None)
    }
    /// Session choices apply to the initial baseline, all recovery passes
    /// and live notices. None preserves the original project settings.
    pub fn start_for_session(
        root: &Path,
        db: &Path,
        exclusions: &[PathBuf],
        selected: &str,
        key_for: impl FnOnce(&Path) -> Result<[u8; 32]>,
        options: Option<FileOptions>,
    ) -> Result<Self> {
        let scope = Scope::new(root, exclusions)?;
        if scope.root_identity()? != selected {
            return Err("root_changed");
        }
        let lock = observer_lock(db, true)?;
        let key = key_for(db)?;
        let mut tracker = Self::open(scope, db, exclusions, key, true, options)?;
        tracker._lock = Some(lock);
        Ok(tracker)
    }
    /// The host supplies a per-project credential. Tests inject ephemeral keys.
    pub fn with_key(root: &Path, db: &Path, exclusions: &[PathBuf], key: [u8; 32]) -> Result<Self> {
        let scope = Scope::new(root, exclusions)?;
        // The credential-injected host manages its own writers. A shared
        // lease tells importers to yield while allowing read-only inspection.
        let lock = observer_lock(db, false)?;
        let mut tracker = Self::open(scope, db, exclusions, key, false, None)?;
        tracker._lock = Some(lock);
        Ok(tracker)
    }
    fn open(
        initial: Scope,
        db: &Path,
        exclusions: &[PathBuf],
        key: [u8; 32],
        stream: bool,
        file_options: Option<FileOptions>,
    ) -> Result<Self> {
        let root = initial.root();
        let identity = initial.root_identity()?;
        let mut store = Store::open(db, initial.root(), key)?;
        let effective = store.bind_scope(identity.clone(), exclusions)?;
        let scope = Scope::new(root, &effective)?;
        if scope.root_identity()? != identity {
            return Err("root_changed");
        }
        let (tx, rx) = mpsc::sync_channel(4096);
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        #[cfg(windows)]
        let notice_waiting = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        let waiting = notice_waiting.clone();
        #[cfg(windows)]
        let witnesses = package_witness::Samples::default();
        #[cfg(windows)]
        let samples = witnesses.start(&scope);
        #[cfg(debug_assertions)]
        let stats = Arc::new(CallbackStats::default());
        #[cfg(debug_assertions)]
        let counts = stats.clone();
        #[cfg(windows)]
        let make_watcher = dispatch::watcher;
        #[cfg(not(windows))]
        let make_watcher = RecommendedWatcher::new;
        let mut watcher = make_watcher(
            move |event: notify::Result<Event>| {
                let received = Instant::now();
                #[cfg(windows)]
                let actionable = !matches!(&event, Ok(e) if e.kind.is_access());
                // Never open a file on the callback thread. The helper
                // verifies selection and excludes unsupported paths itself.
                #[cfg(windows)]
                if let (Some(send), Ok(event)) = (&samples, &event)
                    && matches!(
                        event.kind,
                        EventKind::Create(_)
                            | EventKind::Modify(
                                ModifyKind::Data(_)
                                    | ModifyKind::Any
                                    | ModifyKind::Metadata(_)
                                    | ModifyKind::Name(RenameMode::To)
                            )
                    )
                    && let [path] = event.paths.as_slice()
                    && !crate::hints::incomplete(event)
                {
                    let renamed = matches!(
                        event.kind,
                        EventKind::Modify(ModifyKind::Name(RenameMode::To))
                    );
                    let _ = send.try_send((received, path.clone(), renamed));
                }
                enqueue(&tx, &flag, received, event);
                // Signal after enqueue so a busy owner can drain the hint
                // immediately when it returns from a commit.
                #[cfg(windows)]
                if actionable {
                    waiting.store(true, Ordering::Release);
                }
                #[cfg(debug_assertions)]
                {
                    counts
                        .peak_ns
                        .fetch_max(received.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    counts.calls.fetch_add(1, Ordering::Release);
                }
            },
            // Match PathBuf::push and the intent store's strict relative names,
            // even if a Windows folder was selected using forward slashes.
            Config::default()
                .with_follow_symlinks(false)
                .with_windows_path_separator_style(notify::WindowsPathSeparatorStyle::Backslash),
        )
        .map_err(|_| "watch")?;
        let watch_started = std::time::SystemTime::now();
        watcher
            .watch(scope.root(), RecursiveMode::Recursive)
            .map_err(|_| "watch")?;
        let epoch = store.begin_epoch()?;
        let mut t = Self {
            file_options,
            capture_generation: None,
            ledger_path: db.to_owned(),
            staged: None,
            index: None,
            streaming: stream.then(|| db.to_owned()),
            session: None,
            inspection: InspectionLease(Arc::new(AtomicBool::new(false))),
            #[cfg(target_os = "macos")]
            pairs: native_pairs::Pairs::start(Scope::new(root, &effective)?, lost.clone()),
            location_changed: false,
            automatic_replacement: true,
            #[cfg(any(windows, target_os = "macos"))]
            folders: Default::default(),
            #[cfg(windows)]
            left: Vec::new(),
            #[cfg(windows)]
            folder_moves: Vec::new(),
            #[cfg(windows)]
            foreign: BTreeSet::new(),
            #[cfg(windows)]
            fresh: Vec::new(),
            #[cfg(windows)]
            looks: BTreeMap::new(),
            backlog: false,
            checkpoint_open: false,
            live_turns: 0,
            scope,
            store,
            key,
            epoch,
            watch_started,
            _watcher: watcher,
            rx,
            #[cfg(debug_assertions)]
            stats,
            shadow: None,
            lost,
            #[cfg(windows)]
            notice_waiting,
            #[cfg(windows)]
            witnesses,
            pending: schedule::Pending::default(),
            #[cfg(windows)]
            rename_from: None,
            #[cfg(windows)]
            save_chain: None,
            #[cfg(windows)]
            refilled: Vec::new(),
            #[cfg(windows)]
            parents: BTreeMap::new(),
            present: BTreeMap::new(),
            next_scan: Instant::now() + INTERVAL,
            periodic: None,
            incomplete: false,
            network: false,
            recovery: Default::default(),
            ignore_before: None,
            last_insert: None,
            grouping: false,
            failure: None,
            #[cfg(windows)]
            capture_wait: None,
            #[cfg(windows)]
            capture_failed: false,
            #[cfg(windows)]
            in_delivery: false,
            saved: Vec::new(),
            #[cfg(debug_assertions)]
            last_timing: Vec::new(),
            _lock: None,
            skipped: Default::default(),
            failed: BTreeMap::new(),
            unreadable: BTreeSet::new(),
            scan_unreadable: BTreeSet::new(),
            unopenable: false,
        };
        t.recover()?;
        Ok(t)
    }
    pub fn file_options(&self) -> Option<FileOptions> {
        self.file_options
    }
    /// Revocation in this session only. Discard pictures waiting on an
    /// ordinary file commit as well as declining all future extraction.
    pub fn stop_file_capture(&mut self) {
        if let Some(options) = &mut self.file_options {
            options.files = false;
            self.capture_generation = None;
        }
    }
    pub fn recording_defaults(&self) -> Result<(bool, u64, bool, [u8; 32])> {
        let (other, selection) =
            crate::store::catalog::recording_policy(&self.ledger_path, &self.key)?;
        let (files, generation) = self.store.capture_policy()?;
        Ok((other, selection, files, generation))
    }
    pub fn prepare_recording(&mut self) -> Result<()> {
        #[cfg(windows)]
        self.can_switch()?;
        self.quiet()?;
        self.capture_generation = None;
        self.staged = Some(BTreeMap::new());
        self.automatic_replacement = false;
        Ok(())
    }
    /// Preserve the bounded event receiver and authenticated catalog. No inbox
    /// drain while parked: resume reconciles under the same quiet baseline gate
    /// as a new project. A lost notification still forces recovery in drain().
    pub fn park_recording(&mut self) -> Result<()> {
        #[cfg(windows)]
        self.can_switch()?;
        // The last call already failed. Its host must not keep this observer.
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        self.recording_marker(false)?;
        self.session = None;
        self.prepare_recording()?;
        self.last_insert = None;
        self.saved.clear();
        Ok(())
    }
    pub fn prepared(&self) -> bool {
        self.staged.is_some()
            && !self.checkpoint_open
            && !self.backlog
            && self.pending.jobs.is_empty()
            && self.failed.is_empty()
            && !self.incomplete
            && !self.unopenable
            && !self.lost.load(Ordering::Acquire)
            && self.index.as_ref().is_some_and(|w| !w.busy())
    }
    pub fn activate_recording(&mut self) -> Result<()> {
        self.drain(None)?;
        if !self.prepared() {
            return Err("busy");
        }
        self.scope.verified_selection()?;
        if self.file_options.is_some_and(|o| o.files) {
            self.capture_generation = Some(self.store.capture_generation()?);
        }
        let staged = self.staged.as_ref().ok_or("index")?;
        self.store
            .commit_baselines(staged.values().map(|(relative, identity, write)| {
                (
                    Commit {
                        epoch: write.epoch,
                        relative,
                        identity,
                        hash: &write.hash,
                        previous: write.previous,
                        record: &write.record,
                        tokens: write.tokens.as_deref(),
                    },
                    write.expected,
                    write.local_changes.as_ref(),
                )
            }))?;
        self.staged = None;
        self.automatic_replacement = true;
        self.recovery.clear();
        self.next_scan = Instant::now() + INTERVAL;
        Ok(())
    }
    /// Compatibility with earlier benchmark callers. Overlap is now the default.
    pub fn overlap_checks(&mut self) {}
    pub fn inspection(&self, relative: &str, id: i64) -> Result<Inspection> {
        let path = self.scope.root().join(relative);
        let opened = self.scope.open(&path)?;
        let head = self.store.head(&opened.relative)?.ok_or("unknown_record")?;
        if opened.relative != relative
            || head.id != id
            || head.identity != opened.identity
            || self.pending.jobs.contains_key(&path)
        {
            return Err("stale");
        }
        Ok(Inspection {
            scene_index: self.scope.scene_index(relative),
            opened,
            hash: head.hash,
            stop: self.inspection.0.clone(),
        })
    }
    pub fn verify_inspection(&self, task: &Inspection, id: i64) -> Result<()> {
        let check = self.inspection(&task.opened.relative, id)?;
        if !Arc::ptr_eq(&check.stop, &task.stop)
            || !check.opened.unchanged(&task.opened)
            || check.hash != task.hash
            || check.scene_index != task.scene_index
        {
            return Err("stale");
        }
        Ok(())
    }
    /// Consume the refresh flag even when a pure move inserted no snapshot.
    pub fn location_changed(&mut self) -> bool {
        #[cfg(windows)]
        if self.can_switch().is_err() {
            return false;
        }
        std::mem::take(&mut self.location_changed)
    }
    /// The version the last tick committed, as [`Self::last_insert`] names it.
    /// Take it after every tick: the next commit replaces it.
    pub fn take_saved(&mut self) -> Option<Saved> {
        self.saved.pop()
    }

    pub fn rows(&self) -> Result<Vec<Value>> {
        self.store.rows()
    }
    pub fn exclusions(&self) -> Vec<PathBuf> {
        self.scope.exclusions()
    }
    pub fn pending(&self) -> usize {
        #[cfg(windows)]
        return self.pending.jobs.len()
            + usize::from(self.capture_wait.is_some())
            + self
                .looks
                .keys()
                .filter(|path| !self.pending.jobs.contains_key(*path))
                .count();
        #[cfg(not(windows))]
        self.pending.jobs.len()
    }
    /// A local-only page. Both lookup keys are relative and only select
    /// entries already in memory. Neither key is opened on the filesystem.
    pub fn pending_summary(&self, filter: &Path, after: Option<&Path>) -> PendingPage {
        self.pending_page(filter, after, false)
    }

    /// Collapsed panels need only a count. Avoid even constructing filenames.
    pub fn pending_page(
        &self,
        filter: &Path,
        after: Option<&Path>,
        count_only: bool,
    ) -> PendingPage {
        use std::{ops::Bound, path::Component};
        if filter
            .components()
            .chain(after.into_iter().flat_map(Path::components))
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return PendingPage::default();
        }
        let root = self.scope.root();
        let prefix = root.join(filter);
        // Keys were approved on admission. Matching subtrees are contiguous
        // in Path order, so sibling names such as art and artwork never mix.
        let total = if filter.as_os_str().is_empty() {
            self.pending.jobs.len()
        } else {
            self.pending
                .jobs
                .range(prefix.clone()..)
                .take_while(|(p, _)| p.starts_with(&prefix))
                .count()
        };
        if count_only {
            return PendingPage {
                total,
                ..Default::default()
            };
        }
        let start = match after {
            Some(key) if key.starts_with(filter) => Bound::Excluded(root.join(key)),
            _ => Bound::Included(prefix.clone()),
        };
        let mut paths = self
            .pending
            .jobs
            .range((start, Bound::Unbounded))
            .take_while(|(p, _)| p.starts_with(&prefix))
            .filter_map(|(p, _)| self.scope.approved(p).ok());
        let files: Vec<_> = paths.by_ref().take(3).map(Path::to_owned).collect();
        let next = paths.next().and_then(|_| files.last().cloned());
        PendingPage { total, files, next }
    }
    /// File failures first, then problems with the pass as a whole.
    pub fn issues(&self) -> Vec<&'static str> {
        let mut issues = self.file_issues();
        issues.extend(self.pass_issues());
        issues
    }
    /// One code per file that blocks recording.
    pub fn file_issues(&self) -> Vec<&'static str> {
        self.failed.values().copied().collect()
    }
    /// Problems with the pass, not with any one file: a folder could not be
    /// listed ("folder_unavailable", or "network_folder" when it is on a
    /// network volume), or none of the supported documents could be opened
    /// ("unopenable"). The file code "unavailable" is never used for these.
    pub fn pass_issues(&self) -> Vec<&'static str> {
        let folder = if self.network {
            crate::scope::NETWORK
        } else {
            FOLDER_UNAVAILABLE
        };
        self.incomplete
            .then_some(folder)
            .into_iter()
            .chain(self.unopenable.then_some("unopenable"))
            .collect()
    }
    /// Supported documents that could not be opened or indexed, with at most
    /// three relative paths. They do not block recording unless all are.
    pub fn unreadable(&self) -> PendingPage {
        // A file that blocks recording is reported once, with its own code.
        let gaps = || {
            self.unreadable
                .iter()
                .filter(|p| !self.failed.contains_key(*p))
        };
        let mut paths = gaps().filter_map(|p| self.scope.approved(p).ok());
        let files: Vec<_> = paths.by_ref().take(3).map(Path::to_owned).collect();
        let next = paths.next().and_then(|_| files.last().cloned());
        PendingPage {
            total: gaps().count(),
            files,
            next,
        }
    }
    /// Close a pass. A partial pass only covered new folders, so it can add
    /// gaps but not clear them, and cannot judge the project as a whole.
    fn finish_pass(&mut self, candidates: usize, partial: bool) {
        let found = std::mem::take(&mut self.scan_unreadable);
        if partial {
            self.unreadable.extend(found);
        } else {
            self.unreadable = found;
            // Every document failing points at the folder (permission, cloud
            // or network storage), not at single files. Block and report it.
            self.unopenable = candidates > 0 && self.unreadable.len() >= candidates;
        }
        // A job may have failed on a document that became unreadable after
        // the last pass. Now that the pass lists it as a gap, it no longer blocks.
        let unreadable = &self.unreadable;
        self.failed
            .retain(|p, e| !(Self::per_file(e) && unreadable.contains(p)));
    }
    /// The name is missing from its parent folder, which is still the folder
    /// the tracker knows at that path. Any doubt, such as a moved or replaced
    /// folder, a path through a link or a failed listing, is never proof of
    /// absence.
    fn confirmed_gone(&self, path: &Path) -> bool {
        self.scope
            .parent_identity(path)
            .and_then(|id| self.scope.confirmed_absent(path, &id))
            == Ok(true)
            || self.folder_gone(path)
    }
    /// The folder that held the name was itself moved or deleted.
    fn folder_gone(&self, _path: &Path) -> bool {
        #[cfg(windows)]
        {
            _path
                .parent()
                .is_some_and(|folder| self.scope.folder_absent(folder) == Ok(true))
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    /// After a complete pass, drop failures for names that are proven gone.
    /// A gone name is never listed again, so nothing else would retry it.
    fn forget_gone_failures(&mut self) {
        let failed = std::mem::take(&mut self.failed);
        self.failed = failed
            .into_iter()
            .filter(|(path, _)| !self.confirmed_gone(path))
            .collect();
    }
    fn known_unreadable(&self, path: &Path) -> bool {
        self.unreadable.contains(path) || self.scan_unreadable.contains(path)
    }
    /// A job could not open or index a supported document. If the selected
    /// folder is unchanged and the document is still listed, count it as a
    /// gap in that file instead of blocking the project. Returns false for a
    /// name that is gone, which keeps the earlier handling.
    fn unreadable_document(&mut self, path: &Path) -> Result<bool> {
        self.scope.verified_selection()?;
        if self.known_unreadable(path) {
            return Ok(true);
        }
        if crate::registry::format(path).is_none()
            || !crate::scope::eligible(path)
            || self.scope.listed(path) != Ok(true)
        {
            return Ok(false);
        }
        self.unreadable.insert(path.to_owned());
        // A pass in progress may already have opened this file. Keep the gap
        // when that pass replaces the set.
        self.scan_unreadable.insert(path.to_owned());
        Ok(true)
    }
    fn readable_again(&mut self, path: &Path) {
        self.scan_unreadable.remove(path);
        self.unreadable.remove(path);
        // A readable document exists, so the folder as a whole is not the
        // problem. Checked only while blocked, to keep saves cheap.
        if self.unopenable && self.scope.open(path).is_ok() {
            self.unopenable = false;
        }
    }
    fn queue(&mut self, path: PathBuf, source: Source, intent: Option<i64>) {
        self.schedule(path, source, intent, None);
    }
    fn schedule(
        &mut self,
        path: PathBuf,
        mut source: Source,
        mut intent: Option<i64>,
        hint: Option<(Instant, EventKind)>,
    ) {
        let mut received = hint.map(|h| h.0);
        self.failed.remove(&path);
        // Windows reports a non-rename FILE_ACTION_MODIFIED as Any.
        // Identity, package, stability and digest checks still apply.
        #[cfg(any(windows, target_os = "macos"))]
        let direct_write = match hint {
            Some((
                _,
                EventKind::Create(_)
                | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)),
            )) => true,
            #[cfg(windows)]
            Some((_, EventKind::Modify(ModifyKind::Any))) => true,
            _ => false,
        };
        #[cfg(any(windows, target_os = "macos"))]
        let mut interrupted = None;
        // Windows can deliver another save before the first stability
        // sample. Capture metadata only, never the file's contents here.
        #[cfg(windows)]
        let admission = if source == Source::Live && received.is_some() {
            self.scope.stamp(&path).ok()
        } else {
            None
        };
        #[cfg(any(windows, target_os = "macos"))]
        let mut early = if direct_write && source == Source::Live {
            match crate::registry::format(&path) {
                Some("docx" | "hwpx" | "xlsx" | "pptx" | "kra") => Some(Early::Package),
                // Bounded non-package readers can sample metadata while
                // waiting too. Their first byte read still follows QUIET.
                #[cfg(windows)]
                Some("psd" | "tscn") if admission.is_some() => Some(Early::Version),
                Some(ext)
                    if crate::registry::reader_route(ext)
                        == Some(crate::registry::ReaderRoute::VersionOnly) =>
                {
                    Some(Early::Version)
                }
                _ => None,
            }
        } else {
            None
        };
        // A temporary file was renamed onto this name, or the name no longer
        // holds the file last recorded here.
        #[cfg(windows)]
        if admission.as_ref().is_some_and(|now| {
            matches!(
                hint,
                Some((_, EventKind::Modify(ModifyKind::Name(RenameMode::To))))
            ) || direct_write
                && self
                    .present
                    .get(&path)
                    .is_some_and(|old| old.as_ref().is_none_or(|s| s.identity() != now.identity()))
        }) {
            early = Some(Early::Replaced);
        }
        #[cfg(windows)]
        let mut move_from = None;
        #[cfg(windows)]
        let mut replace = None;
        if let Some(old) = self.pending.remove(&path) {
            #[cfg(windows)]
            if matches!(
                hint,
                Some((
                    _,
                    EventKind::Modify(
                        ModifyKind::Data(_) | ModifyKind::Metadata(_) | ModifyKind::Any
                    )
                ))
            ) {
                move_from = old.move_from;
                // ReplaceFile copies attributes after its rename. The proof
                // still has to match the file that is finally read.
                replace = old.replace;
            }
            // Keep rename/recovery/identity guards across a burst. A failed
            // sample has a separate witness checked at the next sample.
            #[cfg(any(windows, target_os = "macos"))]
            let prior_notice = if old.claimed && !old.claimed_ahead
                || old.interrupted.is_some() && old.early.is_none()
            {
                None
            } else {
                old.received
            };
            #[cfg(not(any(windows, target_os = "macos")))]
            let prior_notice = old.received;
            #[cfg(any(windows, target_os = "macos"))]
            if early.is_some() {
                // Attributes set right after the rename belong to that save.
                #[cfg(windows)]
                if old.early == Some(Early::Replaced) && direct_write {
                    early = old.early;
                }
                let repaired = old.interrupted.is_some() && old.retry == 0;
                if !repaired && early != old.early {
                    early = None;
                }
                interrupted = old.interrupted;
            }
            // A delayed startup hint cannot date an unobserved save. A live
            // save arriving during an ordinary periodic scan does supersede it.
            if old.source == Source::Recovery && self.recovery.contains_key(&path) {
                source = Source::Recovery;
            }
            intent = intent.or(old.intent);
            // One save often sends several notices. Until the file is first
            // sampled they are one generation dated by the earliest. A notice
            // after sampling is a rewrite: an unseen version's instant never
            // passes to the one that replaces it.
            // A queued Windows notice may have been delivered before we
            // sampled the previous one. Matching stamps then describe only
            // the newest write, not what the older notice referred to.
            #[cfg(windows)]
            let same_generation = received.is_some_and(|at| old.queued <= at)
                && old
                    .admission
                    .as_ref()
                    .zip(admission.as_ref())
                    .is_some_and(|(before, now)| before == now);
            #[cfg(not(windows))]
            let same_generation = true;
            if same_generation
                && old.first.is_none()
                && old.worker.is_none()
                && old.ready.is_none()
                && old.retry == 0
                && let (Some(earlier), Some(now)) = (prior_notice, received)
                && now.saturating_duration_since(earlier) <= BURST
            {
                received = Some(earlier);
            }
        }
        let queued = Instant::now();
        #[cfg(any(windows, target_os = "macos"))]
        let latest = hint.map_or(queued, |h| h.0.min(queued));
        #[cfg(any(windows, target_os = "macos"))]
        let due = {
            // Count quiet time already spent in the callback queue. The
            // timeline's first notice and rename pairing clock stay separate.
            match early {
                Some(Early::Package) => latest + PACKAGE_QUIET,
                Some(Early::Version) => latest + (QUIET - VERIFY),
                #[cfg(windows)]
                Some(Early::Replaced) => latest + (QUIET - VERIFY),
                None => queued + QUIET,
            }
        };
        #[cfg(not(any(windows, target_os = "macos")))]
        let due = queued + QUIET;
        self.pending.insert_if_absent(
            path,
            Job {
                #[cfg(windows)]
                move_from,
                #[cfg(windows)]
                replace,
                #[cfg(windows)]
                admission,
                #[cfg(windows)]
                latest_notice: latest,
                received: received.filter(|_| source == Source::Live),
                #[cfg(debug_assertions)]
                progress: timing::Progress {
                    latest: hint.map(|h| h.0).filter(|_| source == Source::Live),
                    ..Default::default()
                },
                #[cfg(any(windows, target_os = "macos"))]
                queued,
                #[cfg(any(windows, target_os = "macos"))]
                early,
                #[cfg(any(windows, target_os = "macos"))]
                interrupted,
                sample: None,
                detailed_change: false,
                first: None,
                worker: None,
                ready: None,
                due,
                claimed: false,
                claimed_ahead: false,
                retry: 0,
                source,
                intent,
            },
        );
    }
    fn recover(&mut self) -> Result<()> {
        // Resolve a sealed, all-or-nothing move before per-file recovery can
        // create new baselines or advance either endpoint's intent.
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(pending) = self.store.pending_folder()? {
            self.location_changed |= self.apply_pending_folder(&pending)?;
        }
        for (relative, seq) in self.store.recover_intents(self.epoch)? {
            self.queue(
                self.scope.root().join(relative),
                Source::Recovery,
                Some(seq),
            );
        }
        self.scan(Source::Recovery, None)?;
        self.close_checkpoint()
    }
    fn cancel(&mut self, intent: Option<i64>) -> Result<()> {
        if let Some(seq) = intent {
            self.store.abandon_intent(self.epoch, seq)?;
        }
        Ok(())
    }
    fn scan(&mut self, source: Source, active: Option<&Path>) -> Result<()> {
        // A root marker covers the entire inventory until its last job finishes.
        // Never use a clean (or missing) checkpoint to skip the startup scan.
        self.store.set_scan_dirty(self.epoch, true)?;
        self.checkpoint_open = true;
        self.next_scan = Instant::now() + INTERVAL;
        self.periodic = None;
        self.scan_unreadable.clear();
        if let Some(db) = &self.streaming {
            if let Some(w) = &mut self.index
                && source == Source::Periodic
            {
                return w.restart();
            }
            if self.index.take().is_some() {
                self.watch_started = std::time::SystemTime::now();
            }
            self.index = Some(index::Worker::start_using(
                &self.scope,
                db,
                self.key,
                self.session.clone(),
                self.watch_started,
                self.file_options.map(|options| options.other),
            )?);
            if let Some(staged) = &mut self.staged {
                staged.clear();
                self.quiet()?;
            }
            return Ok(());
        }
        if source == Source::Periodic {
            self.periodic = Some(crate::scope::InventoryPage::start(&self.scope));
            return self.advance_inventory(active);
        }
        let mut inventory = crate::scope::InventoryPage::start(&self.scope);
        let mut paths = Vec::new();
        while inventory.more() {
            inventory.step(&self.scope, |path, file| {
                if self
                    .pending
                    .jobs
                    .get(&path)
                    .is_none_or(|j| j.source != Source::Live)
                    && let Some(file) = file
                {
                    self.recovery
                        .entry(path.clone())
                        .or_insert_with(|| (Instant::now(), file.into_stamp()));
                }
                paths.push(path);
            })?;
        }
        self.incomplete = inventory.incomplete;
        self.network = inventory.network;
        self.scan_unreadable
            .extend(std::mem::take(&mut inventory.unreadable));
        self.finish_pass(inventory.counts.candidates, false);
        if !self.incomplete {
            // All present failures are being retried. Confirmed missing
            // paths cannot leave the root dirty forever.
            self.skipped.clear();
            self.failed.clear();
        }
        paths.sort();
        for path in paths {
            if active != Some(path.as_path()) && !self.pending.jobs.contains_key(&path) {
                self.queue(path, source, None)
            }
        }
        Ok(())
    }
    fn advance_inventory(&mut self, active: Option<&Path>) -> Result<()> {
        let Some(mut page) = self.periodic.take() else {
            return Ok(());
        };
        let mut changed = Vec::new();
        page.step(&self.scope, |path, file| {
            if active == Some(path.as_path()) || self.pending.jobs.contains_key(&path) {
                return;
            }
            let verified = self.present.get(&path).and_then(Option::as_ref);
            if self.failed.contains_key(&path)
                || !verified
                    .zip(file.as_ref())
                    .is_some_and(|(stamp, file)| stamp.matches(file))
            {
                changed.push(path);
            }
        })?;
        self.scan_unreadable
            .extend(std::mem::take(&mut page.unreadable));
        if page.more() {
            self.periodic = Some(page);
        } else {
            self.incomplete = page.incomplete;
            self.network = page.network;
            self.finish_pass(page.counts.candidates, false);
            if !self.incomplete {
                self.forget_gone_failures();
            }
        }
        for path in changed {
            self.queue(path, Source::Periodic, None);
        }
        Ok(())
    }
    fn close_checkpoint(&mut self) -> Result<()> {
        if self.checkpoint_open
            && self.index.as_ref().is_none_or(|w| !w.busy())
            && !self.incomplete
            && !self.unopenable
            && self.periodic.is_none()
            && self.failed.is_empty()
            && !self.backlog
            && self.pending.jobs.is_empty()
            && self.next_look().is_none()
            && !self.lost.load(Ordering::Acquire)
        {
            self.scope.verified_selection()?;
            self.store.set_scan_dirty(self.epoch, false)?;
            self.checkpoint_open = false;
        }
        Ok(())
    }

    // Scans can discover many more paths than fit in the persistent queue.
    // Materialize a ticket only at dispatch, under the root checkpoint.
    fn claim(&mut self, path: &Path, job: &mut Job) -> Result<()> {
        job.claimed_ahead = false;
        if job.claimed {
            return Ok(());
        }
        let name = self.scope.approved(path)?.to_str().ok_or("path")?;
        let seq = match job.intent {
            Some(seq) => seq,
            None => self.store.admit_intent(self.epoch, name)?,
        };
        job.intent = Some(seq);
        job.retry = match self.claim_neighbours(seq, name) {
            Some(retry) => retry,
            None => self.store.claim_intent(self.epoch, seq, name)?,
        };
        job.claimed = true;
        Ok(())
    }
    /// Conservative fallback for hosts without dependable replacement signals.
    /// Existing rows, ordinary edits and explicit moves are unaffected.
    pub fn disable_replacement_links(&mut self) {
        self.automatic_replacement = false;
    }
    /// Compare OS evidence without feeding it to the version writer.
    pub fn compare_hints(&mut self) {
        self.shadow.get_or_insert_with(Default::default);
    }
    /// Aggregate counters only. Never include event payloads or paths.
    #[cfg(debug_assertions)]
    pub fn callback_stats(&self) -> (u64, u64) {
        (
            self.stats.calls.load(Ordering::Acquire),
            self.stats.peak_ns.load(Ordering::Relaxed),
        )
    }
    pub fn hint_counts(&self) -> Option<(u64, u64)> {
        self.shadow.as_ref().map(|(_, pairs, gaps)| (*pairs, *gaps))
    }
    /// Whether this notice can share one admission with those next to it.
    #[cfg(windows)]
    fn shares_admission(&self, (at, event): &(Instant, Event)) -> bool {
        // An inventory's first hint must set the dirty checkpoint before
        // durable admission. Leave it on the ordinary single-event route.
        // A save of a known document gives the inventory nothing to do.
        event.paths.len() == 1
            && !event.need_rescan()
            && self.staged.is_none()
            && (self.checkpoint_open
                || self
                    .index
                    .as_ref()
                    .is_none_or(|w| w.ignores(&event.paths[0], event.kind)))
            && self.ignore_before.is_none_or(|cut| *at >= cut)
            && matches!(
                event.kind,
                EventKind::Create(_)
                    | EventKind::Remove(_)
                    | EventKind::Modify(
                        ModifyKind::Any
                            | ModifyKind::Data(_)
                            | ModifyKind::Metadata(_)
                            | ModifyKind::Name(RenameMode::From | RenameMode::To)
                    )
            )
    }
    /// The document of such a notice, and whether it is to be looked at or
    /// has left its name.
    #[cfg(windows)]
    fn admits<'a>(&self, (_, event): &'a (Instant, Event)) -> Option<(&'a str, bool)> {
        let path = event.paths.first().filter(|path| eligible(path))?;
        let left = matches!(
            event.kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From))
        );
        Some((self.scope.approved(path).ok()?.to_str()?, !left))
    }

    // Only take events already waiting in this observer's inbox, as many as
    // this tick may handle: each further sync delays the first look at every
    // file of the burst.
    #[cfg(windows)]
    fn notice_group(&mut self, first: (Instant, Event), remaining: usize) -> Result<usize> {
        let mut separate = !self.shares_admission(&first);
        let mut group = std::collections::VecDeque::from([first]);
        while !separate && group.len() < remaining {
            let Ok(next) = self.rx.try_recv() else { break };
            separate = !self.shares_admission(&next);
            group.push_back(next);
        }
        let count = group.len();
        self.try_capture()?;
        self.admit_in_order(group, separate)?;
        Ok(count)
    }
    // A ticket only asks for a look at one name, so it can be durable before
    // the removals and renames ahead of it are read. They are still handled in
    // order, and each ends the tickets it always ended.
    #[cfg(windows)]
    fn admit_group(&mut self, group: Vec<(Instant, Event)>) -> Result<()> {
        let mut names: Vec<_> = group.iter().map(|e| self.admits(e)).collect();
        // Only a waiting save loses its ticket at once. One that is being
        // committed right now still has to find out for itself.
        let mut seen = std::collections::HashSet::new();
        for (name, (_, event)) in names.iter_mut().zip(&group) {
            let path = &event.paths[0];
            match name {
                Some((_, true)) => drop(seen.insert(path)),
                Some(_) if !seen.contains(path) && !self.pending.jobs.contains_key(path) => {
                    *name = None;
                }
                _ => {}
            }
        }
        let wanted: Vec<_> = names.iter().copied().flatten().collect();
        let ids = if wanted.is_empty() {
            Ok(vec![])
        } else if let Some(due) = self.writer_deadline() {
            let epoch = self.epoch;
            self.with_writer(due, &group, &[], |writer| writer.admit(epoch, &wanted))?
        } else {
            self.store.admit_notices(self.epoch, &wanted)
        };
        match ids {
            Ok(ids) => {
                let mut ids = ids.into_iter();
                let ids: Vec<_> = names
                    .iter()
                    .map(|name| name.filter(|(_, look)| *look).and_then(|_| ids.next()))
                    .collect();
                for (notice, id) in group.into_iter().zip(ids) {
                    self.admitted_event(notice, id)?;
                }
            }
            Err("rescan") => self.lost.store(true, Ordering::Release),
            Err(e) => return Err(e),
        }
        Ok(())
    }
    fn event(&mut self, event: (Instant, Event)) -> Result<()> {
        self.admitted_event(event, None)
    }
    fn admitted_event(
        &mut self,
        (received, event): (Instant, Event),
        admitted: Option<i64>,
    ) -> Result<()> {
        if self.ignore_before.is_some_and(|cut| received < cut) {
            return Ok(());
        }
        if !self.lost.load(Ordering::Acquire)
            && let Some((hints, pairs, gaps)) = &mut self.shadow
        {
            for hint in hints.normalize(&self.scope, &event, received) {
                *pairs += u64::from(hint.from_seq.is_some());
                *gaps += u64::from(hint.gap);
            }
        }
        #[cfg(windows)]
        let reserved =
            self.reserved_backup(received, &event) || self.adjacent_write(received, &event);
        #[cfg(not(windows))]
        let reserved = false;
        #[cfg(windows)]
        let mut replacement = self.replacement_event(received, &event);
        #[cfg(windows)]
        self.folder_notice(received, &event)?;
        // Windows emits From/To within a directory, Remove/Create across
        // directories. Consume a source
        // exactly once, even if the next notification is outside our scope.
        #[cfg(windows)]
        let mut pair = self.rename_from.take().filter(|(then, old, _, removed)| {
            event.paths.len() == 1
                && if *removed {
                    (matches!(event.kind, EventKind::Create(_))
                        && old.parent() != event.paths[0].parent())
                        || (matches!(
                            event.kind,
                            EventKind::Modify(ModifyKind::Name(RenameMode::From))
                        ) && old == &event.paths[0])
                } else {
                    matches!(
                        event.kind,
                        EventKind::Modify(ModifyKind::Name(RenameMode::To))
                    )
                }
                && received.saturating_duration_since(*then) <= QUIET
        });
        for path in event.paths {
            if let Some(staged) = &mut self.staged
                && !matches!(event.kind, EventKind::Access(_))
            {
                staged.remove(&path);
            }
            if let Some(worker) = &mut self.index
                && self.scope.approved(&path).is_ok()
            {
                worker.hint_save(&path, event.kind, received, &self.lost, reserved);
                if !self.checkpoint_open && worker.busy() {
                    self.store.set_scan_dirty(self.epoch, true)?;
                    self.checkpoint_open = true;
                }
            }
            if !eligible(&path) || self.scope.approved(&path).is_err() {
                continue;
            }
            // FSEvents can report both endpoints as Rename(Any), followed by
            // stale metadata for the old name. Never schedule a missing source
            // as a new document. A failed open alone is not proof of absence.
            let vanished = (matches!(
                event.kind,
                EventKind::Modify(ModifyKind::Name(RenameMode::Any))
            ) || self.staged.is_some() && self.scope.open(&path).is_err())
                && self
                    .scope
                    .parent_identity(&path)
                    .is_ok_and(|parent| self.scope.confirmed_absent(&path, &parent) == Ok(true));
            if vanished
                || matches!(
                    event.kind,
                    EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From))
                )
            {
                self.recovery.remove(&path);
                // A Windows replace-save can queue a removal after the new
                // file already occupies the same slot. Preserve only this
                // candidate for the byte-identical comparison in observe().
                #[cfg(windows)]
                let replaced = self.automatic_replacement
                    && matches!(event.kind, EventKind::Remove(_))
                    && self
                        .present
                        .get(&path)
                        .and_then(Option::as_ref)
                        .is_some_and(|old| {
                            self.scope
                                .stamp(&path)
                                .is_ok_and(|new| new.identity() != old.identity())
                        });
                #[cfg(not(windows))]
                let replaced = false;
                #[cfg(windows)]
                // A case-only rename can send Remove(old), From(old), To(new).
                // Carry the original stamp across that adjacent duplicate only.
                if !replaced
                    && let Some(stamp) = self
                        .present
                        .get_mut(&path)
                        .and_then(Option::take)
                        .or_else(|| pair.take().map(|(_, _, stamp, _)| stamp))
                {
                    self.rename_from = Some((
                        received,
                        path.clone(),
                        stamp,
                        matches!(event.kind, EventKind::Remove(_)),
                    ));
                }
                if !replaced {
                    self.present.insert(path.clone(), None);
                }
                #[cfg(windows)]
                if replaced {
                    self.foreign.insert(path.clone());
                }
                if let Some(job) = self.pending.remove(&path) {
                    self.cancel(job.intent)?;
                }
                if self.skipped.remove(&path).is_some() {
                    self.fallback(&path, Action::Remove, None)
                }
                self.failed.remove(&path);
                // A deleted document is no longer a gap. If none is left,
                // nothing unreadable can block the project either.
                self.scan_unreadable.remove(&path);
                if self.unreadable.remove(&path) && self.unreadable.is_empty() {
                    self.unopenable = false;
                }
                continue;
            }
            // Require a distinct post-inventory state, not just a delayed
            // notification. A new live generation then supersedes the scan.
            if let Some((cut, stamp)) = self.recovery.get(&path)
                && received > *cut
                && self.scope.open(&path).is_ok_and(|now| !stamp.matches(&now))
            {
                self.recovery.remove(&path);
            }
            let name = self.scope.approved(&path)?.to_str().ok_or("path")?;
            match admitted.map_or_else(|| self.store.admit_intent(self.epoch, name), Ok) {
                Ok(seq) => {
                    self.schedule(
                        path.clone(),
                        Source::Live,
                        Some(seq),
                        Some((received, event.kind)),
                    );
                    #[cfg(windows)]
                    if let Some(proof) = replacement.take()
                        && let Some(job) = self.pending.jobs.get_mut(&path)
                    {
                        job.replace = Some(proof);
                        self.foreign.remove(&path);
                    }
                    #[cfg(windows)]
                    if let Some((_, old, stamp, _)) = pair.take()
                        && crate::registry::format(&old) == crate::registry::format(&path)
                        && let Some(job) = self.pending.jobs.get_mut(&path)
                    {
                        job.move_from = Some((old, stamp));
                    }
                    #[cfg(windows)]
                    self.advance_replacement_metadata(&path);
                }
                Err("rescan") => self.lost.store(true, Ordering::Release),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    /// Pair a folder that lost its name with the same folder, by file ID,
    /// under its new one. Names, times and contents never make a pair.
    #[cfg(windows)]
    fn folder_notice(&mut self, at: Instant, event: &Event) -> Result<()> {
        let [path] = event.paths.as_slice() else {
            return Ok(());
        };
        if matches!(
            event.kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From))
        ) {
            if let Some(i) = self.folder_moves.iter().position(|m| m.to == *path) {
                // It moves on before its documents could follow.
                let from = self.folder_moves.remove(i).from;
                self.left.push((at, from));
                self.drop_jobs_below(path)?;
            } else if self.staged.is_none() && self.folders.contains_key(path) {
                self.left.retain(|(_, old)| old != path);
                self.left.push((at, path.clone()));
            } else {
                // Nothing recorded below it yet. The arrival scan reads the
                // new place, and a baseline left here would describe no file.
                if let Some(staged) = &mut self.staged
                    && self.folders.contains_key(path)
                {
                    staged.retain(|p, _| !p.starts_with(path));
                    self.present.retain(|p, _| !p.starts_with(path));
                    self.failed.retain(|p, _| !p.starts_with(path));
                }
                self.drop_jobs_below(path)?;
            }
            if self.left.len() > crate::scope::MAX_FOLDER_FILES {
                let (_, oldest) = self.left.remove(0);
                self.folder_left(&oldest)?;
            }
        } else if matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To))
        ) && !self.left.is_empty()
            && let Ok(id) = self.scope.folder_id(path)
            && let Some(i) = self.left.iter().rposition(|(then, old)| {
                old != path
                    && at.saturating_duration_since(*then) <= QUIET
                    && self.folders.get(old) == Some(&id)
            })
        {
            let (_, from) = self.left.remove(i);
            let now = Instant::now();
            self.folder_moves.push(MovedFolder {
                from,
                to: path.clone(),
                until: now + QUIET,
                due: now,
            });
        }
        Ok(())
    }
    #[cfg(windows)]
    fn drop_jobs_below(&mut self, folder: &Path) -> Result<()> {
        let waiting: Vec<_> = self
            .pending
            .jobs
            .range(folder.to_owned()..)
            .map(|(p, _)| p)
            .take_while(|p| p.starts_with(folder))
            .filter(|p| *p != folder)
            .cloned()
            .collect();
        for p in waiting {
            if let Some(job) = self.pending.remove(&p) {
                self.cancel(job.intent)?;
            }
        }
        Ok(())
    }
    /// Follow folders to their new names, and let go of those that left
    /// without one. Only called when every notice received so far was read.
    #[cfg(windows)]
    fn settle_folders(&mut self) -> Result<()> {
        let now = Instant::now();
        for mut moved in std::mem::take(&mut self.folder_moves) {
            if moved.due > now {
                self.folder_moves.push(moved);
                continue;
            }
            let scan = self.next_scan;
            if self.folder_moved(moved.from.clone(), moved.to.clone())? {
                continue;
            }
            if now < moved.until {
                self.next_scan = scan;
                moved.due = now + Duration::from_millis(50);
                self.folder_moves.push(moved);
            } else {
                self.folder_left(&moved.from)?;
            }
        }
        while let Some(i) = self
            .left
            .iter()
            .position(|(then, _)| now.saturating_duration_since(*then) > QUIET)
        {
            let (_, folder) = self.left.remove(i);
            self.folder_left(&folder)?;
            // Thousands can go at once. Saves elsewhere must not wait for it.
            if now.elapsed() >= Duration::from_millis(5) {
                break;
            }
        }
        Ok(())
    }
    /// The folder is gone from this name and nothing proved where it went.
    /// Forget the files seen there: another file under such a name, even with
    /// the same bytes, is not the recorded one. The same file coming back is
    /// still recognized by its own identity.
    #[cfg(windows)]
    fn folder_left(&mut self, folder: &Path) -> Result<()> {
        if self
            .folders
            .get(folder)
            .is_some_and(|id| self.scope.folder_id(folder).as_ref() == Ok(id))
        {
            return Ok(());
        }
        let gone = self.scope.folder_absent(folder) == Ok(true);
        let old: Vec<_> = self
            .present
            .range(folder.to_owned()..)
            .take_while(|(p, _)| p.starts_with(folder))
            .filter(|(p, stamp)| {
                gone || !stamp
                    .as_ref()
                    .is_some_and(|stamp| self.scope.open(p).is_ok_and(|now| stamp.same_file(&now)))
            })
            .map(|(p, _)| p.clone())
            .collect();
        for p in old {
            self.present.remove(&p);
            self.parents.remove(&p);
            self.foreign.remove(&p);
        }
        if gone {
            self.drop_jobs_below(folder)?;
        }
        self.folders.retain(|p, _| !p.starts_with(folder));
        Ok(())
    }
    /// Recorded documents below a folder, by the identity of their file.
    #[cfg(windows)]
    fn recorded_below(&self, folder: &Path) -> BTreeMap<String, PathBuf> {
        self.present
            .range(folder.to_owned()..)
            .take_while(|(p, _)| p.starts_with(folder))
            .filter_map(|(p, stamp)| Some((stamp.as_ref()?.identity().to_owned(), p.clone())))
            .collect()
    }
    #[cfg(target_os = "macos")]
    fn folder_event(&mut self, event: native_pairs::Directory) -> Result<()> {
        let native_pairs::Directory {
            from, to, inode, ..
        } = event;
        let (Some(from), Ok(to)) = (
            native_pairs::known(&self.folders, &from),
            self.scope.directory_spelling(&to),
        ) else {
            return Ok(());
        };
        let known = self
            .folders
            .get(&from)
            .and_then(|id| id.rsplit_once(':'))
            .and_then(|(_, n)| n.parse::<u64>().ok());
        if known != Some(inode) {
            return Ok(());
        }
        self.folder_moved(from, to).map(|_| ())
    }
    /// False if the move could not be proven or stored this time.
    #[cfg(any(windows, target_os = "macos"))]
    fn folder_moved(&mut self, from: PathBuf, to: PathBuf) -> Result<bool> {
        let Some(identity) = self.folders.get(&from) else {
            return Ok(true);
        };
        let Some(before) = from.parent().and_then(|p| self.folders.get(p)) else {
            return Ok(false);
        };
        let Ok(after) = self.scope.parent_identity(&to) else {
            return Ok(false);
        };
        let folder = FolderMove {
            from,
            to,
            identity: identity.clone(),
            before: before.clone(),
            after,
        };
        if !folder.valid(&self.scope) {
            return Ok(false);
        }
        let children = match self.scope.moved_children(&folder.from, &folder.to) {
            Ok(list) => list,
            Err(_) => {
                // An incomplete subtree proves no move. Recover visible files
                // through ordinary admission, never as a partial relocation.
                self.next_scan = Instant::now();
                return Ok(false);
            }
        };
        let mut moves = Vec::new();
        #[cfg(windows)]
        let mut below = None;
        for path in &children {
            let old = folder.original(path).ok_or("outside_scope")?;
            // A folder inside was renamed too, before this notice was read.
            #[cfg(windows)]
            let old = if self.present.get(&old).is_some_and(Option::is_some) {
                old
            } else {
                let opened = self.scope.open(path);
                let below = below.get_or_insert_with(|| self.recorded_below(&folder.from));
                let same_name = |p: &&PathBuf| p.file_name() == path.file_name();
                match opened {
                    Ok(opened) => below
                        .get(&opened.identity)
                        .filter(same_name)
                        .cloned()
                        .unwrap_or(old),
                    // It may be one of those. Look again when it can be opened.
                    Err(_) if below.values().any(|p| same_name(&p)) => {
                        self.next_scan = Instant::now();
                        return Ok(false);
                    }
                    Err(_) => old,
                }
            };
            // Replaced by a save that was not read yet, before or after the
            // folder moved. This file starts anew and the others still move.
            #[cfg(windows)]
            if [&old, path].into_iter().any(|p| {
                let job = self.pending.jobs.get(p);
                job.is_some_and(|job| job.source == Source::Live)
            }) {
                let Ok(now) = self.scope.open(path) else {
                    self.next_scan = Instant::now();
                    return Ok(false);
                };
                let known = self.present.get(&old).and_then(Option::as_ref);
                if !known.is_some_and(|stamp| stamp.same_file(&now)) {
                    continue;
                }
            }
            let Some(Some(previous)) = self.present.get(&old) else {
                // A missing stamp may be a child removal received ahead
                // of the directory pair. Never commit just its siblings.
                let name = self.scope.approved(&old)?.to_str().ok_or("path")?;
                if self.store.head(name)?.is_some() {
                    self.next_scan = Instant::now();
                    return Ok(false);
                }
                continue;
            };
            let Ok(opened) = self.scope.open(path) else {
                self.next_scan = Instant::now();
                return Ok(false);
            };
            if !previous.same_file(&opened)
                || !self
                    .scope
                    .parent_identity(path)
                    .is_ok_and(|id| self.known_parent(&old, &id))
            {
                self.next_scan = Instant::now();
                return Ok(false);
            }
            moves.push((
                self.scope
                    .approved(&old)?
                    .to_str()
                    .ok_or("path")?
                    .to_owned(),
                opened.relative,
                opened.identity,
            ));
        }
        if moves.is_empty() {
            self.next_scan = Instant::now();
            #[cfg(windows)]
            {
                for path in self.follow_saves(&folder, &children)? {
                    self.queue(path, Source::Live, None);
                }
                self.folder_left(&folder.from)?;
            }
            return Ok(true);
        }
        let scope = &self.scope;
        let from = scope.approved(&folder.from)?.to_str().ok_or("path")?;
        let to = scope.approved(&folder.to)?.to_str().ok_or("path")?;
        let tree = folder_recovery::signature(scope, &folder.from, &folder.to, &children);
        let Ok(tree) = tree else {
            self.next_scan = Instant::now();
            return Ok(false);
        };
        if !folder.valid(scope)
            || self.lost.load(Ordering::Acquire)
            || moves.iter().any(|(old, new, _)| {
                !scope
                    .parent_identity(&scope.root().join(new))
                    .is_ok_and(|id| self.known_parent(&scope.root().join(old), &id))
            })
        {
            self.next_scan = Instant::now();
            return Ok(false);
        }
        let pending = match self
            .store
            .prepare_folder(self.epoch, from, to, &moves, tree)
        {
            Ok(pending) => pending,
            Err("stale" | "limited") if self.store.owns_epoch(self.epoch)? => {
                self.next_scan = Instant::now();
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        self.checkpoint_open = true;
        let mut live = std::collections::BTreeSet::new();
        for (old, new, _) in &moves {
            for name in [old, new] {
                let path = self.scope.root().join(name);
                // On Windows a save can still be waiting at the old place.
                if let Some(job) = self.pending.remove(&path)
                    && (cfg!(windows) || name == new)
                    && job.source == Source::Live
                {
                    live.insert(self.scope.root().join(new));
                }
                self.skipped.remove(&path);
                self.failed.remove(&path);
                self.recovery.remove(&path);
            }
        }
        let applied = self.apply_pending_folder(&pending)?;
        if applied {
            #[cfg(windows)]
            live.extend(self.follow_saves(&folder, &children)?);
            let scope = &self.scope;
            for (old, new, _) in &moves {
                let old = scope.root().join(old);
                let new = scope.root().join(new);
                // Carry the old verified stamp, never the new bytes. A
                // concurrent edit must still pass both digest checks.
                if let Some(stamp) = self.present.remove(&old) {
                    self.present.insert(new.clone(), stamp);
                }
                #[cfg(windows)]
                {
                    if let Some(id) = self.parents.remove(&old) {
                        self.parents.insert(new.clone(), id);
                    }
                    self.foreign.remove(&new);
                }
                let _ = scope.remember_parents(&new, &mut self.folders);
            }
            // Whatever did not arrive with the folder is no longer there.
            #[cfg(windows)]
            self.folder_left(&folder.from)?;
            self.folders.retain(|p, _| !p.starts_with(&folder.from));
            self.location_changed = true;
        } else {
            self.next_scan = Instant::now();
        }
        for path in children {
            // An earlier attempt queued it here before its save was known.
            #[cfg(windows)]
            if live.contains(&path)
                && self
                    .pending
                    .jobs
                    .get(&path)
                    .is_some_and(|job| job.source != Source::Live)
                && let Some(job) = self.pending.remove(&path)
            {
                self.cancel(job.intent)?;
            }
            if !self.pending.jobs.contains_key(&path) {
                let source = if live.contains(&path) {
                    Source::Live
                } else {
                    Source::Periodic
                };
                self.queue(path, source, None);
            }
        }
        Ok(applied)
    }
    /// New documents saved right before their folder moved. Their jobs wait at
    /// a place that no longer exists. Returns the new places of live saves.
    #[cfg(windows)]
    fn follow_saves(&mut self, folder: &FolderMove, children: &[PathBuf]) -> Result<Vec<PathBuf>> {
        let mut live = Vec::new();
        for path in children {
            if let Some(old) = folder.original(path)
                && let Some(job) = self.pending.remove(&old)
            {
                self.cancel(job.intent)?;
                if job.source == Source::Live {
                    live.push(path.clone());
                }
            }
        }
        Ok(live)
    }

    fn known_parent(&self, _file: &Path, _id: &str) -> bool {
        #[cfg(target_os = "macos")]
        {
            _file
                .parent()
                .and_then(|p| self.folders.get(p))
                .is_some_and(|s| s == _id)
        }
        #[cfg(windows)]
        {
            self.parents.get(_file).is_some_and(|s| s == _id)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            false
        }
    }
    fn remember(&mut self, path: &Path, now: crate::scope::Stamp) {
        #[cfg(target_os = "macos")]
        {
            let _ = self.scope.remember_parents(path, &mut self.folders);
        }
        #[cfg(windows)]
        {
            self.foreign.remove(path);
            self.parents.remove(path);
            if let Ok(id) = self.scope.parent_identity(path) {
                // Read the folders above only when this one is new here.
                if path.parent().and_then(|p| self.folders.get(p)) != Some(&id) {
                    let _ = self.scope.remember_parents(path, &mut self.folders);
                }
                self.parents.insert(path.to_owned(), id);
            }
        }
        self.present.insert(path.to_owned(), Some(now));
    }

    fn drain(&mut self, active: Option<&Path>) -> Result<()> {
        // Clear before polling. A concurrent enqueue can cost an extra
        // turn, but cannot have its wake hint erased after the last poll.
        #[cfg(windows)]
        self.notice_waiting.swap(false, Ordering::AcqRel);
        let started = Instant::now();
        self.backlog = false;
        let mut count = 0;
        while count < 64 {
            let Ok(event) = self.rx.try_recv() else {
                break;
            };
            #[cfg(windows)]
            {
                count += self
                    .notice_group(event, 64 - count)
                    .inspect_err(|_| self.lost.store(true, Ordering::Release))?;
            }
            #[cfg(not(windows))]
            {
                self.event(event)?;
                count += 1;
            }
            if count == 64 || started.elapsed() >= Duration::from_millis(5) {
                // Give other projects a turn. A result cannot commit while
                // older hints may still be waiting in this observer's inbox.
                self.backlog = true;
                break;
            }
        }
        #[cfg(target_os = "macos")]
        if active.is_none()
            && !self.backlog
            && !self.lost.load(Ordering::Acquire)
            && let Some(pairs) = &self.pairs
        {
            for event in pairs.directories() {
                self.folder_event(event)?;
            }
        }
        #[cfg(windows)]
        if active.is_none() && !self.backlog && !self.lost.load(Ordering::Acquire) {
            self.settle_folders()?;
            self.follow_looks();
        }
        if self.lost.swap(false, Ordering::AcqRel) {
            if let Some((hints, _, gaps)) = &mut self.shadow {
                hints.gap(Instant::now());
                *gaps += 1;
            }
            #[cfg(target_os = "macos")]
            if let Some(pairs) = &self.pairs {
                self.folders.clear();
                pairs.clear()
            }
            self.inspection = InspectionLease(Arc::new(AtomicBool::new(false)));
            self.ignore_before = Some(Instant::now());
            self.recovery.clear();
            self.skipped.clear();
            self.failed.clear();
            self.epoch = self.store.renew_epoch(self.epoch)?;
            self.pending = schedule::Pending::default();
            self.live_turns = 0;
            #[cfg(windows)]
            {
                self.parents.clear();
                self.folders.clear();
                self.left.clear();
                self.folder_moves.clear();
                self.rename_from = None;
                self.save_chain = None;
                self.fresh.clear();
                self.foreign.clear();
                self.looks.clear();
            }
            self.present.clear();
            self.recover()?;
        } else if Instant::now() >= self.next_scan && self.index.as_ref().is_none_or(|w| !w.busy())
        {
            self.scan(Source::Periodic, active)?
        } else if self.periodic.is_some() && !self.backlog && active.is_none() {
            self.advance_inventory(None)?;
        }
        if active.is_none() && !self.backlog {
            self.read_index()?;
        }
        Ok(())
    }
    /// Re-enumerate after a gap. The watcher is already active during enumeration.
    pub fn reconcile(&mut self) -> Result<()> {
        #[cfg(windows)]
        self.can_switch()?;
        self.drain(None)?;
        self.scan(Source::Recovery, None)?;
        while self.backlog
            || self.index.as_ref().is_some_and(|w| w.scanning)
            || !self.pending.jobs.is_empty()
        {
            self.tick(Duration::from_millis(100))?
        }
        self.close_checkpoint()
    }
    /// When to look at a file again whose change was not reported yet.
    fn next_look(&self) -> Option<Instant> {
        #[cfg(windows)]
        return self.looks.values().min().copied();
        #[cfg(not(windows))]
        None
    }
    fn next_check(&self) -> Instant {
        self.next_look()
            .map_or(self.next_scan, |look| look.min(self.next_scan))
    }
    /// Delay until the next local deadline. Hosts cap this to poll OS hints.
    pub fn next_wake(&self) -> Duration {
        #[cfg(windows)]
        if self.can_switch().is_err() {
            return Duration::ZERO;
        }
        if self.failure.is_some() {
            return Duration::ZERO;
        }
        if self.index.as_ref().is_some_and(|w| w.scanning) {
            return Duration::from_millis(4);
        }
        #[cfg(windows)]
        if self.notice_waiting.load(Ordering::Acquire) {
            return Duration::ZERO;
        }
        if self.backlog || self.periodic.is_some() {
            return Duration::ZERO;
        }
        let now = Instant::now();
        self.pending
            .next(now, self.live_turns >= 8, self.next_check())
            .0
            .saturating_duration_since(now)
    }
    /// Errors that may be demoted to a gap in one file once the selected
    /// folder is verified again: a value that could not be encoded, and a file
    /// that could not be opened or left the scope. Everything else stays fatal,
    /// like the lists in `tick` below: storage, decryption, a damaged index
    /// ("index"), key and integrity errors are never hidden.
    pub(crate) fn per_file(e: &str) -> bool {
        matches!(e, "encode" | "outside_scope" | "unavailable")
    }
    /// Runs on the background owner, never on a UI thread. Dropping it stops observation.
    /// Commits at most one version, see [`Self::take_saved`]. A host that
    /// follows many files uses [`Self::tick_batch`].
    pub fn tick(&mut self, wait: Duration) -> Result<()> {
        #[cfg(windows)]
        self.can_switch()?;
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        self.step(wait)
    }
    fn step(&mut self, wait: Duration) -> Result<()> {
        #[cfg(windows)]
        self.refilled.clear();
        self.drain(None)?;
        if self.backlog {
            return Ok(());
        }
        let (due, _) = self
            .pending
            .next(Instant::now(), self.live_turns >= 8, self.next_check());
        let timeout = if self.index.as_ref().is_some_and(|w| w.scanning) {
            wait.min(Duration::from_millis(4))
        } else if self.periodic.is_some() {
            Duration::ZERO
        } else {
            wait.min(due.saturating_duration_since(Instant::now()))
        };
        // The polling bound still applies to OS notices. A completed
        // analysis can now wake us sooner. Drain any intervening hints
        // before considering its result, including cancellation and gaps.
        #[cfg(windows)]
        let timeout = if self.pending.wait_for_reader(timeout) {
            self.drain(None)?;
            Duration::ZERO
        } else {
            timeout
        };
        if let Ok(event) = self.rx.recv_timeout(timeout) {
            #[cfg(windows)]
            self.notice_group(event, 64)
                .inspect_err(|_| self.lost.store(true, Ordering::Release))?;
            #[cfg(not(windows))]
            self.event(event)?;
            self.drain(None)?
        }
        if self.backlog {
            return Ok(());
        }
        let now = Instant::now();
        if self.pending.commit_due(now, self.grouping)
            && !(self.grouping && self.pending.let_late_files_join(now))
        {
            self.commit_ready()?;
            return self.close_checkpoint();
        }
        let (_, ready) = self
            .pending
            .next(Instant::now(), self.live_turns >= 8, self.next_check());
        let Some(path) = ready.map(Path::to_owned) else {
            return self.close_checkpoint();
        };
        let mut job = self.pending.remove(&path).unwrap();
        // First let the documents of a moved folder follow it. A version
        // recorded here earlier would cut them off from their histories.
        #[cfg(windows)]
        if let Some(next) = self
            .folder_moves
            .iter()
            .filter(|moved| path.starts_with(&moved.to) || path.starts_with(&moved.from))
            .map(|moved| moved.due)
            .max()
        {
            job.due = next.max(Instant::now() + Duration::from_millis(1));
            self.pending.insert_if_absent(path, job);
            return Ok(());
        }
        self.live_turns = if job.source.rescan() {
            0
        } else {
            self.live_turns.saturating_add(1)
        };
        let epoch = self.epoch;
        let claim = if job.intent.is_some() || job.first.is_some() {
            self.claim(&path, &mut job)
        } else {
            Ok(())
        };
        let outcome = claim.and_then(|()| self.observe(&path, &mut job));
        // A late startup notice needs the same guard as its recovery job.
        if self.epoch == epoch
            && job.source == Source::Recovery
            && self.recovery.contains_key(&path)
            && let Some(mut newer) = self.pending.remove(&path)
        {
            // A late startup hint may have arrived while the active job was
            // temporarily absent from the queue. It cannot prove a live date.
            newer.source = Source::Recovery;
            newer.received = None;
            #[cfg(any(windows, target_os = "macos"))]
            if newer.early.is_some() {
                newer.defer();
            }
            #[cfg(debug_assertions)]
            {
                newer.progress = Default::default();
            }
            self.pending.insert_if_absent(path.clone(), newer);
        }
        self.conclude(path, job, epoch, outcome)?;
        self.close_checkpoint()
    }
    /// Apply one finished observation: keep the job for another look, or
    /// retire its ticket.
    fn conclude(
        &mut self,
        path: PathBuf,
        mut job: Job,
        epoch: u64,
        outcome: Result<()>,
    ) -> Result<()> {
        // A notification delivered during the final drain may have replaced
        // this generation or invalidated all work. Never retry its old ticket.
        if self.epoch != epoch || self.pending.jobs.contains_key(&path) {
            return match outcome {
                Err(e @ ("storage" | "full" | "decrypt" | "key_unavailable" | "integrity")) => {
                    Err(e)
                }
                _ => Ok(()),
            };
        }
        #[cfg(windows)]
        if let Some(proof) = &mut job.replace {
            proof.remember(&self.refilled);
        }
        match outcome {
            Err("verified") => {
                job.due = Instant::now() + batch::HOLD;
                self.pending.insert_if_absent(path, job);
            }
            #[cfg(any(windows, target_os = "macos"))]
            Err(
                reason @ ("defer" | "damaged" | "limited" | "unreadable" | "mismatch" | "unstable"
                | "read" | "locked" | "unavailable" | "incomplete_sample"),
            ) if job.early.is_some() => {
                // A partial ZIP at the speculative deadline is not a failed save.
                if reason == "unstable" {
                    // No later callback may arrive. This stamp disproved the
                    // sampled generation, so it cannot date its replacement.
                    job.received = None;
                }
                // A large file changed while it was read: it is being written
                // right now. Look again no sooner than an ordinary retry.
                // Notices of other files also end a read, but prove nothing.
                let writing = reason == "unstable"
                    && job.worker.is_some()
                    && job.large_sample()
                    && !self.backlog;
                job.interrupted = match reason {
                    // A file renamed to a name without history keeps no
                    // sample: its next write must not count as a repair.
                    "unstable" | "incomplete_sample"
                        if job.replaced() && !self.present.contains_key(&path) =>
                    {
                        None
                    }
                    "unstable" | "incomplete_sample" => job.sample.take(),
                    "damaged" | "mismatch" if job.early == Some(Early::Package) => {
                        job.sample.take()
                    }
                    _ => None,
                };
                // A small package can pass both digest checks but lack a
                // readable body. Discard the speculative work as usual.
                // Start a fresh *metadata* check inside the remaining quiet
                // window, without making the fallback read before QUIET.
                #[cfg(windows)]
                let overlap = reason == "incomplete_sample"
                    && job.early == Some(Early::Package)
                    && job.worker.is_some()
                    && job.interrupted.is_some();
                job.defer();
                #[cfg(windows)]
                if overlap {
                    job.due = Instant::now();
                }
                if writing {
                    job.due = Instant::now() + Duration::from_secs(1);
                }
                self.pending.insert_if_absent(path, job);
            }
            Err("checking") => {
                #[cfg(windows)]
                let due = job.verification_due(Instant::now());
                #[cfg(windows)]
                let due = self
                    .witnesses
                    .due(&path, &job)
                    .map_or(due, |sample| due.min(sample));
                #[cfg(not(windows))]
                let due = Instant::now() + VERIFY;
                job.due = due;
                self.pending.insert_if_absent(path, job);
            }
            Err("reader_busy") => {
                job.due = Instant::now()
                    + if job.worker.is_some() {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(5)
                    };
                self.pending.insert_if_absent(path, job);
            }
            Err(e @ ("unstable" | "read" | "locked" | "unavailable"))
                if job.retry < 5 && !(Self::per_file(e) && self.known_unreadable(&path)) =>
            {
                // A lock can prevent even the very first scan sample.
                if !job.claimed {
                    match self.claim(&path, &mut job) {
                        Ok(()) => (),
                        Err("rescan") => {
                            self.lost.store(true, Ordering::Release);
                            return self.drain(None);
                        }
                        Err(e) => return Err(e),
                    }
                }
                self.store.retry_intent(epoch, job.intent.ok_or("stale")?)?;
                job.claimed = false;
                job.first = None;
                job.due = Instant::now() + Duration::from_secs(1 << job.retry);
                job.retry += 1;
                job.worker = None;
                self.pending.insert_if_absent(path, job);
            }
            Err("rescan" | "stale") if self.store.owns_epoch(epoch)? => {
                self.lost.store(true, Ordering::Release);
                self.drain(None)?;
            }
            Err(
                e @ ("full" | "storage" | "stale" | "key_unavailable" | "decrypt" | "integrity"),
            ) => {
                return Err(e);
            }
            Err(e) => {
                self.cancel(job.intent)?;
                self.recovery.remove(&path);
                // An invalid document is not a missing scan. Keep it under watch
                // without committing a stale baseline. I/O and scope errors still block.
                if matches!(e, "mismatch" | "damaged" | "limited")
                    && job.sample.is_some()
                    && (self.staged.is_some()
                        || self.session.is_some()
                        || self.skipped.contains_key(&path))
                {
                    if let Some(staged) = &mut self.staged {
                        staged.remove(&path);
                    }
                    let action = if self.staged.is_some() || job.source != Source::Live {
                        Action::Baseline
                    } else if self.skipped.contains_key(&path)
                        || self.present.get(&path).is_some_and(Option::is_some)
                    {
                        Action::Update
                    } else {
                        Action::Add
                    };
                    let size = job.sample.as_ref().ok_or("stale")?.len();
                    self.fallback(&path, action, job.sample);
                    self.present.remove(&path);
                    self.skipped.insert(path, size);
                } else if Self::per_file(e) && self.unreadable_document(&path)? {
                    // Counted as a document that cannot be opened. A change
                    // notice that still cannot open it adds no new block.
                } else if Self::per_file(e) && self.confirmed_gone(&path) {
                    // FSEvents can report stale metadata or content changes
                    // for a name just after it was renamed or deleted. Opening
                    // a missing name fails like a path outside the folder, so
                    // only proven absence in the unchanged parent ends the job.
                    // The rename or removal notice itself records the change.
                } else {
                    self.failed.insert(path, e);
                }
            }
            Ok(()) => {
                self.readable_again(&path);
                let recovered = self.skipped.remove(&path).is_some();
                if (recovered || job.source == Source::Live)
                    && let Some(stamp) = self.present.get(&path).and_then(Option::as_ref)
                {
                    let action = if recovered
                        && self.staged.is_none()
                        && job.source == Source::Live
                        && !job.detailed_change
                    {
                        Action::Recover
                    } else {
                        Action::Detailed
                    };
                    self.fallback(&path, action, Some(stamp.clone()));
                }
                self.recovery.remove(&path);
                self.cancel(job.intent)?
            }
        }
        Ok(())
    }
    fn prepare(&self, path: &Path, job: &mut Job) -> Result<()> {
        let Some((stamp, large)) = job.first.take() else {
            let file = self.scope.open(path)?;
            let size = file.file.metadata().map_err(|_| "read")?.len();
            let large = size >= hashing::THRESHOLD;
            // A document renamed to another name keeps the ordinary schedule.
            #[cfg(windows)]
            if job.replaced() && job.move_from.is_some() {
                return Err("defer");
            }
            // Only a package is read before the quiet period ends, which is
            // not worth it for a large one. Every other early sample just
            // looks at the metadata, whatever the size.
            #[cfg(any(windows, target_os = "macos"))]
            if job.early.is_some()
                && (large && (cfg!(target_os = "macos") || job.early == Some(Early::Package))
                    || job.retry > 0
                    || job
                        .interrupted
                        .as_ref()
                        .is_some_and(|prior| !prior.same_file(&file))
                    || !job.replaced()
                        && self
                            .present
                            .get(path)
                            .is_some_and(|old| old.as_ref().is_none_or(|s| !s.same_file(&file))))
            {
                return Err("defer");
            }
            #[cfg(any(windows, target_os = "macos"))]
            if job.early.is_some()
                && (size == 0
                    || job
                        .interrupted
                        .as_ref()
                        .is_some_and(|prior| prior.matches(&file)))
            {
                // A duplicate notice for a partial write is not a repair.
                // Keep the witness until the same file actually changes.
                job.sample = Some(file.into_stamp());
                return Err("incomplete_sample");
            }
            #[cfg(debug_assertions)]
            {
                job.progress.observed = Some(Instant::now());
            }
            job.first = Some((file.into_stamp(), large));
            return Err("checking");
        };
        let opened = self.scope.open(path)?;
        if !stamp.matches(&opened) {
            // Overwrite can precede its OS notice. Keep the first identity
            // to distinguish a later write from a replacement at this path.
            #[cfg(any(windows, target_os = "macos"))]
            if job.early.is_some() {
                job.sample = Some(stamp);
            }
            return Err("unstable");
        }
        #[cfg(debug_assertions)]
        let stable = Instant::now();
        // Don't search for other handles while enumerating existing files.
        let confirm_empty = job.source == Source::Live && job.retry < 5;
        #[cfg(windows)]
        self.guarded_read()?;
        match Worker::start(path.to_owned(), opened, large, confirm_empty) {
            Ok(worker) => {
                #[cfg(debug_assertions)]
                {
                    job.progress.stable = Some(stable);
                }
                job.sample = Some(stamp);
                job.worker = Some(worker);
            }
            Err("reader_busy") => job.first = Some((stamp, large)),
            Err(e) => return Err(e),
        }
        Err("reader_busy")
    }

    fn observe(&mut self, path: &Path, job: &mut Job) -> Result<()> {
        #[cfg(windows)]
        self.guarded_read()?;
        let epoch = self.epoch;
        #[cfg(any(windows, target_os = "macos"))]
        let replaced = job.replaced();
        let Some(worker) = job.worker.as_mut() else {
            #[cfg(windows)]
            if let Some(started) = self.read_claimed_version(path, job) {
                started?;
                if job.early == Some(Early::Version) {
                    self.start_due_directs();
                }
                return Err("reader_busy");
            }
            return self.prepare(path, job);
        };
        let Candidate {
            opened,
            hash,
            mut version,
        } = match worker.take()? {
            Phase::Initial(candidate) => candidate,
            Phase::Verified(opened, write) => {
                if self.shares_commit(job, &opened, &write) {
                    job.worker = None;
                    job.ready = Some(Box::new(batch::Ready { opened, write }));
                    return Err("verified");
                }
                return self.finish(path, job, opened, write);
            }
        };
        if !opened.unchanged(&self.scope.open(path)?) {
            return Err("unstable");
        }
        #[cfg(any(windows, target_os = "macos"))]
        if (job.early == Some(Early::Version) || replaced) && version.header_only {
            return Err("incomplete_sample");
        }
        let destination = self.store.head(&opened.relative)?;
        #[cfg(any(windows, target_os = "macos"))]
        if job.early.is_some()
            && !replaced
            && destination
                .as_ref()
                .is_some_and(|h| h.identity != opened.identity)
        {
            return Err("defer");
        }
        #[cfg(target_os = "macos")]
        let source = self.pairs.as_ref().and_then(|p| {
            p.source(
                job.queued,
                path,
                &opened,
                destination.as_ref().map(|h| h.identity.as_str()),
            )
            .and_then(|old| {
                if old == path {
                    Some(old)
                } else {
                    native_pairs::known(&self.present, &old)
                }
            })
        });
        // Neither a path nor identical bytes prove a move. Require the
        // previous volume/file ID, a free destination, and the same parent
        // directory at the source. Absence is rechecked before committing.
        #[cfg(windows)]
        let source = job
            .move_from
            .as_ref()
            .filter(|(old, stamp)| {
                job.source == Source::Live
                    && destination.is_none()
                    && self.present.get(old).is_some_and(Option::is_none)
                    && !self.pending.jobs.contains_key(old)
                    && stamp.matches(&opened)
            })
            .map(|(old, _)| old.clone());
        #[cfg(not(any(windows, target_os = "macos")))]
        let source: Option<PathBuf> = None;
        #[cfg(any(windows, target_os = "macos"))]
        if job.early.is_some() && source.is_some() {
            return Err("defer");
        }
        let source = source.filter(|_| self.staged.is_none());
        let replacement = self.automatic_replacement
            && source.as_deref() == Some(path)
            && self.present.contains_key(path);
        #[cfg(target_os = "macos")]
        let displaced = destination
            .as_ref()
            .filter(|_| replacement)
            .map(|head| head.identity.clone());
        #[cfg(target_os = "macos")]
        if source.is_none()
            && self.automatic_replacement
            && self.present.get(path).is_some_and(Option::is_some)
            && let Some(old) = destination.as_ref()
            && old.hash == hash
            && old.identity != opened.identity
            && self
                .pairs
                .as_ref()
                .is_some_and(|p| p.displaced_only(job.queued, path, &opened, &old.identity))
        {
            self.drain(Some(path))?;
            if self.epoch == epoch && !self.pending.jobs.contains_key(path) {
                if self.backlog || !opened.unchanged(&self.scope.open(path)?) {
                    return Err("unstable");
                }
                // No new bytes. Keep the immutable old head and do not rebind.
                // A later edit of this unproved identity starts a new baseline.
                self.remember(path, opened.stamp());
            }
            return Ok(());
        }
        let mut relocation = None;
        if let Some(old) = source.as_deref().filter(|old| *old != path)
            && self.present.contains_key(old)
            && let Ok(parent) = self.scope.parent_identity(old)
            && self.known_parent(old, &parent)
            && self
                .scope
                .moved_away(old, &parent, path, false)
                .unwrap_or(false)
            && let Some(name) = self.scope.approved(old)?.to_str()
            && let Some(h) = self.store.head(name)?
            && h.identity == opened.identity
            && (!cfg!(windows) || h.hash == hash)
        {
            relocation = Some((name.to_owned(), parent, h));
        }
        let moved_from = relocation.as_ref().map(|(name, _, _)| name.as_str());
        let head = relocation
            .as_ref()
            .map(|(_, _, h)| h)
            .or(destination.as_ref());
        let expected = head.and_then(|h| h.revision);
        if self.staged.is_none()
            && head.is_none()
            && job.source.rescan()
            && self.store.find_copy(&opened.relative, &hash)?
        {
            return Ok(());
        }
        let deleted = self.present.get(path).is_some_and(Option::is_none);
        #[cfg(windows)]
        let replacement = replacement
            || (job.source == Source::Live
                && job.replace.as_ref().is_some_and(|proof| {
                    destination
                        .as_ref()
                        .is_some_and(|h| h.identity == proof.old())
                        && proof.valid(self, path, &opened)
                }));
        // On Windows a replacement can be reported without a paired rename.
        // Rebind only the live, same-path, byte-identical head, never a missing
        // slot, an offline import, or a different file's earlier history.
        #[cfg(windows)]
        let replacement = replacement
            || (self.automatic_replacement
                && self.present.get(path).is_some_and(Option::is_some)
                && head.as_ref().is_some_and(|h| h.hash == hash)
                // Another folder can have taken the name meanwhile.
                && self
                    .scope
                    .parent_identity(path)
                    .is_ok_and(|parent| self.known_parent(path, &parent)));
        let previous = head.filter(|h| {
            replacement || moved_from.is_some() || (!deleted && h.identity == opened.identity)
        });
        if let Some(h) = previous
            && h.hash == hash
        {
            if h.identity != opened.identity || moved_from.is_some() {
                #[cfg(windows)]
                let seal = match moved_from {
                    None => self.prepare_seal(path, job.source, &opened),
                    Some(_) => None,
                };
                let write = Write {
                    #[cfg(windows)]
                    seal,
                    local_changes: None,
                    scene: None,
                    #[cfg(debug_assertions)]
                    analyzed: Instant::now(),
                    #[cfg(target_os = "macos")]
                    displaced,
                    expected,
                    epoch,
                    previous: Some(h.id),
                    moved: relocation.map(|(from, parent, _)| (from, parent)),
                    hash,
                    record: Value::Null,
                    tokens: None,
                };
                return worker.verify(opened, move |_, _, _| Ok(write));
            }
            self.drain(Some(path))?;
            if self.epoch == epoch && !self.pending.jobs.contains_key(path) {
                if self.backlog || !opened.unchanged(&self.scope.open(path)?) {
                    return Err("unstable");
                }
                if let Some(repair) = self.repair(path, job, (&opened.relative, opened.size)) {
                    self.store.save_repair(&repair)?
                }
                self.remember(path, opened.stamp());
            }
            return Ok(());
        }
        let linked = previous.is_some();
        #[cfg(windows)]
        let seal = match relocation {
            None => self.prepare_seal(path, job.source, &opened),
            Some(_) => None,
        };
        let (moved, mut basis) = match relocation {
            Some((from, proof, head)) => (Some((from, proof)), Some(head)),
            None => (None, if linked { destination } else { None }),
        };
        let key = self.key;
        let staged = self.staged.is_some();
        let source = if staged { Source::Recovery } else { job.source };
        version.extra.policy = self.store.detail_policy();
        // That list can be locked by a commit of its own thread. Only the
        // analysis of this file may wait for it, never the observer.
        let choices = (crate::registry::version_only(version.format)
            && self.file_options.is_none_or(|o| o.other))
        .then(|| self.ledger_path.clone());
        let capture = match crate::registry::format(path).filter(|_| self.staged.is_none()) {
            Some(ext @ ("kra" | "psd")) => {
                let token = match self.file_options {
                    None => self.store.capture()?,
                    Some(o) if o.files => {
                        let current = self.store.capture_generation()?;
                        (Some(&current) == self.capture_generation.as_ref()).then_some(current)
                    }
                    Some(_) => None,
                };
                token.map(|token| (ext, token))
            }
            _ => None,
        };
        #[cfg(windows)]
        self.guarded_read()?;
        worker.verify(opened, move |opened, stop, slot| {
            optional_analysis(&mut version, opened, choices, &key, source, stop);
            version.read_reserved(&opened.file, stop, slot);
            let (record, tokens) = measure(opened, &mut version, basis.as_ref(), source, &key)?;
            // Move the already loaded comparison into the pending write. Avoid
            // decrypting it again under the write lock, or pinning an extra
            // document per file in a staged recovery batch.
            if version.extra.paragraphs.is_some() && !staged {
                version.extra.prior_text = basis.as_mut().and_then(|head| head.tokens.take());
            }
            Ok(Write {
                #[cfg(windows)]
                seal,
                local_changes: Some(version.extra),
                scene: capture.map(|(ext, token)| {
                    (
                        token,
                        crate::store::scenes::extract(&opened.file, ext),
                        source.rescan(),
                    )
                }),
                #[cfg(debug_assertions)]
                analyzed: Instant::now(),
                #[cfg(target_os = "macos")]
                displaced,
                expected,
                epoch,
                previous: basis.map(|p| p.id),
                moved,
                hash,
                record,
                tokens,
            })
        })
    }

    fn finish(
        &mut self,
        path: &Path,
        job: &mut Job,
        opened: crate::scope::Kept,
        write: Write,
    ) -> Result<()> {
        // A readable ZIP directory alone cannot establish a completed save.
        // All five package readers return a comparison basis on success.
        #[cfg(any(windows, target_os = "macos"))]
        if job.early == Some(Early::Package) && write.tokens.is_none() {
            return Err("incomplete_sample");
        }
        self.drain(Some(path))?;
        if self.epoch != write.epoch || self.pending.jobs.contains_key(path) {
            return Ok(());
        }
        self.recheck(path, job, &opened, &write)?;
        if let Some(staged) = &mut self.staged {
            staged.insert(
                path.to_owned(),
                (opened.relative.clone(), opened.identity.clone(), write),
            );
            self.remember(path, opened.stamp());
            return Ok(());
        }
        let repair = self.repair(path, job, (&opened.relative, opened.size));
        let inserted =
            self.store
                .commit_verified(&write.entry(&opened, job.intent, repair.as_ref()))?;
        if !write.record.is_null() {
            self.start_delivery();
        }
        self.committed(path, job, opened, write, inserted)
    }

    /// The last look at a verified file, right before its commit.
    fn recheck(
        &self,
        path: &Path,
        job: &mut Job,
        opened: &crate::scope::Kept,
        write: &Write,
    ) -> Result<()> {
        let now = self.scope.open(path)?;
        if self.backlog || !opened.unchanged(&now) {
            return Err("unstable");
        }
        #[cfg(target_os = "macos")]
        if let Some(old) = write.displaced.as_deref()
            && (!self.automatic_replacement
                || self
                    .pairs
                    .as_ref()
                    .and_then(|p| p.source(job.queued, path, opened, Some(old)))
                    .as_deref()
                    != Some(path))
        {
            return Err("unstable");
        }
        #[cfg(windows)]
        if write.previous.is_some()
            && let Some(proof) = &job.replace
            && !proof.valid(self, path, &now)
        {
            // A failed proof cannot authorize this write or its retry.
            job.replace = None;
            // The document itself is unchanged, so it keeps the time of its
            // save and only takes two fresh samples.
            return Err(if job.replaced() { "defer" } else { "unstable" });
        }
        if let Some((name, proof)) = &write.moved
            && !self
                .scope
                .moved_away(&self.scope.root().join(name), proof, path, false)
                .unwrap_or(false)
        {
            return Err("unstable");
        }
        #[cfg(target_os = "macos")]
        if let Some((name, _)) = &write.moved
            && self
                .pairs
                .as_ref()
                .and_then(|pairs| pairs.source(job.queued, path, opened, None))
                .is_none_or(|old| !native_pairs::same(&old, &self.scope.root().join(name)))
        {
            return Err("unstable");
        }
        Ok(())
    }

    /// Follow-up of a durable commit. `inserted` is empty when only the file
    /// identity or place changed.
    fn committed(
        &mut self,
        path: &Path,
        job: &mut Job,
        opened: crate::scope::Kept,
        #[allow(unused_mut)] mut write: Write,
        inserted: Option<i64>,
    ) -> Result<()> {
        #[cfg(windows)]
        let seal = write.seal.take();
        if !write.record.is_null() {
            let live = write.record["observation"]["source"] == "local_snapshot";
            job.detailed_change = inserted.is_some() && write.previous.is_some() && live;
            self.last_insert = inserted;
            self.saved.extend(inserted.map(|row| Saved {
                row,
                received: job.received.filter(|_| live),
                generation: job.intent,
                source: if live { "local_snapshot" } else { "rescan" },
            }));
            if let (Some(id), Some((token, picture, rescan))) = (inserted, write.scene)
                && self.file_options.is_none_or(|o| o.files)
            {
                self.store
                    .captured(id, &write.hash, &token, picture, rescan)?;
            }
            #[cfg(debug_assertions)]
            {
                self.last_timing.extend(
                    inserted
                        .and_then(|id| job.progress.complete(id, job.received?, write.analyzed)),
                );
            }
        }
        job.intent = None;
        #[cfg(target_os = "macos")]
        if let Some((name, _)) = &write.moved
            && let Some(pairs) = &self.pairs
        {
            pairs.retire_move(&self.scope.root().join(name), path, &opened);
        }
        if let Some((name, _)) = write.moved {
            self.location_changed = true;
            #[cfg(windows)]
            self.parents.remove(&self.scope.root().join(&name));
            self.present.remove(&self.scope.root().join(name));
        }
        #[cfg(windows)]
        if let Some(seal) = seal {
            self.remember_sealed(path, opened, seal);
            return Ok(());
        }
        self.remember(path, opened.stamp());
        Ok(())
    }
}
/// The project database under the installed edition's records folder.
pub fn database_path(root: &Path) -> Result<PathBuf> {
    database_path_for(crate::edition::current()?, root)
}
/// [`database_path`] for an explicit edition instead of the installed one.
pub fn database_path_for(edition: &Edition, root: &Path) -> Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    }
    .ok_or("storage")?;
    database_path_in(root, records_folder(&base, edition))
}
/// `<base>/<edition folder>/records`. Each caller keeps its own base directory.
pub fn records_folder(base: &Path, edition: &Edition) -> PathBuf {
    base.join(edition.records_folder).join("records")
}
/// Create missing app data directories privately. Never change permissions
/// on existing folders, including the system's data directory.
pub fn create_records_dir(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(folder)
}

pub fn database_path_in(root: &Path, folder: PathBuf) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    let scope = Scope::new(root, &[])?;
    let root = scope.root().canonicalize().map_err(|_| "scope")?;
    let mut name = String::new();
    for b in Sha256::digest(root.as_os_str().as_encoded_bytes()) {
        write!(&mut name, "{b:02x}").unwrap();
    }
    create_records_dir(&folder).map_err(|_| "storage")?;
    if folder
        .canonicalize()
        .map_err(|_| "storage")?
        .starts_with(&root)
    {
        return Err("database_inside_root");
    }
    Ok(folder.join(name).with_extension("sqlite"))
}
pub fn history(root: &Path) -> Result<Vec<Value>> {
    let edition = crate::edition::current()?;
    let db = database_path_for(edition, root)?;
    if !db.exists() {
        return Ok(vec![]);
    }
    let key = crate::vault::project_key_in(edition, &db)?;
    let scope = Scope::new(root, &[])?;
    Store::open(&db, scope.root(), key)?.rows()
}

#[cfg(test)]
mod callback_tests {
    use super::*;
    use notify::event::Flag;

    #[cfg(all(windows, debug_assertions))]
    #[test]
    fn an_arrival_while_the_owner_is_busy_skips_the_next_idle_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &tmp.path().join("db"), &[], [37; 32]).unwrap();
        assert!(!t.next_wake().is_zero());
        let before = t.callback_stats().0;
        std::fs::write(root.join("arrived.tscn"), b"[gd_scene format=3]\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while t.callback_stats().0 == before {
            assert!(Instant::now() < deadline, "no native file notification");
            std::thread::sleep(Duration::from_millis(1));
        }
        // The owner has not called tick since the write. Checking the
        // deadline must not consume the notification or clear the hint.
        assert_eq!(t.next_wake(), Duration::ZERO);
        assert_eq!(t.next_wake(), Duration::ZERO);
        while t.next_wake().is_zero() {
            assert!(Instant::now() < deadline, "stale hint caused a busy loop");
            t.tick_batch(Duration::ZERO).unwrap();
        }
        assert!(t.pending() > 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_removal_among_adjacent_notices_ends_only_its_own_ticket() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &tmp.path().join("db"), &[], [37; 32]).unwrap();
        let (tx, rx) = mpsc::sync_channel(8);
        t.rx = rx;
        let write = EventKind::Modify(ModifyKind::Any);
        let file = root.join("a.tscn");
        let next = root.join("b.tscn");
        let hint = |kind, path: &Path| (Instant::now(), Event::new(kind).add_path(path.to_owned()));
        let first = hint(write, &file);
        tx.send(hint(write, &file)).unwrap();
        tx.send(hint(
            EventKind::Remove(notify::event::RemoveKind::File),
            &file,
        ))
        .unwrap();
        tx.send(hint(write, &next)).unwrap();
        assert_eq!(t.notice_group(first, 64).unwrap(), 4);
        assert_eq!(t.pending(), 1);
        assert!(t.pending.jobs[&next].intent.is_some());
        assert_eq!(t.store.queue_status().unwrap().pending, 1);
    }

    #[cfg(windows)]
    #[test]
    fn every_waiting_notice_of_a_burst_shares_one_admission() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &tmp.path().join("db"), &[], [37; 32]).unwrap();
        let (tx, rx) = mpsc::sync_channel(80);
        t.rx = rx;
        let write = EventKind::Modify(ModifyKind::Any);
        let hint = |n: usize| {
            let path = root.join(format!("{n}.tscn"));
            (Instant::now(), Event::new(write).add_path(path))
        };
        (1..70).for_each(|n| tx.send(hint(n)).unwrap());
        // One tick handles at most 64 notices. The rest stay in order.
        assert_eq!(t.notice_group(hint(0), 64).unwrap(), 64);
        assert_eq!(t.pending(), 64);
        assert_eq!(t.store.queue_status().unwrap().pending, 64);
        let next = t.rx.try_recv().unwrap();
        assert_eq!(next.1.paths, [root.join("64.tscn")]);
        assert_eq!(t.notice_group(next, 64).unwrap(), 6);
        assert_eq!(t.store.queue_status().unwrap().pending, 70);
    }

    /// Every save through a temporary name has a removal or a rename between
    /// two documents. One disk sync each would hold up the whole burst.
    #[cfg(windows)]
    #[test]
    fn documents_replaced_together_share_one_admission_too() {
        use notify::event::{CreateKind, RemoveKind};
        const FILES: usize = 12;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let doc = |n: usize| root.join(format!("{n}.tscn"));
        let scene = |n: usize| format!("[gd_scene format=3]\n[node name=\"{n}\"]\n");
        (0..FILES).for_each(|n| std::fs::write(doc(n), scene(0)).unwrap());
        let db = base.join("db");
        let mut t = Tracker::with_key(&root, &db, &[], [37; 32]).unwrap();
        t.reconcile().unwrap();
        // Only the notices below count, not the ones Windows sends.
        notify::Watcher::unwatch(&mut t._watcher, &root).unwrap();
        let (tx, rx) = mpsc::sync_channel(80);
        t.rx = rx;
        let name = |mode| EventKind::Modify(ModifyKind::Name(mode));
        for n in 0..FILES {
            let new = root.join(format!("{n}.tmp"));
            std::fs::write(&new, scene(1)).unwrap();
            std::fs::rename(&new, doc(n)).unwrap();
            for (kind, path) in [
                (EventKind::Create(CreateKind::Any), new.clone()),
                (EventKind::Modify(ModifyKind::Any), new.clone()),
                (EventKind::Remove(RemoveKind::Any), doc(n)),
                (name(RenameMode::From), new),
                (name(RenameMode::To), doc(n)),
            ] {
                tx.send((Instant::now(), Event::new(kind).add_path(path)))
                    .unwrap();
            }
        }
        // Frames of the write-ahead log that end a transaction.
        let commits = || {
            let log = std::fs::read(base.join("db-wal")).unwrap();
            let page = u32::from_be_bytes(log[8..12].try_into().unwrap()) as usize;
            log[32..]
                .chunks_exact(24 + page)
                .filter(|frame| frame[4..8] != [0; 4])
                .count()
        };
        let before = commits();
        while t.pending() < FILES {
            t.drain(None).unwrap();
        }
        let used = commits() - before;
        assert!(used <= 2, "{used} disk syncs for {FILES} saves");
        assert_eq!(t.store.queue_status().unwrap().pending, FILES as u64);
        for n in 0..FILES {
            let job = &t.pending.jobs[&doc(n)];
            assert!(job.intent.is_some() && job.replace.is_some(), "{n}");
        }
        // Deleting them all is one more, not one for each.
        let before = commits();
        for n in 0..FILES {
            std::fs::remove_file(doc(n)).unwrap();
            let gone = Event::new(EventKind::Remove(RemoveKind::Any)).add_path(doc(n));
            tx.send((Instant::now(), gone)).unwrap();
        }
        while t.pending() > 0 {
            t.drain(None).unwrap();
        }
        assert!(commits() - before <= 2);
        assert_eq!(t.store.queue_status().unwrap().pending, 0);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn next_notice_after_an_interrupted_sample_gets_its_own_deadline_and_marker() {
        for (name, mode, replace) in [
            ("draft.blend", Early::Version, false),
            ("draft.docx", Early::Package, false),
            ("draft.docx", Early::Package, true),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap().join("root");
            std::fs::create_dir(&root).unwrap();
            let mut t = Tracker::with_key(&root, &tmp.path().join("db"), &[], [25; 32]).unwrap();
            t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
            let file = root.join(name);
            let kind = EventKind::Create(notify::event::CreateKind::File);
            std::fs::write(&file, b"first").unwrap();
            t.schedule(
                file.clone(),
                Source::Live,
                None,
                Some((Instant::now() - QUIET, kind)),
            );
            t.tick(Duration::ZERO).unwrap();
            assert!(t.pending.jobs[&file].first.is_some());
            // The second write is visible on disk before the watcher delivers
            // its notice. Force the recheck now without relying on wall time.
            if replace {
                std::fs::rename(&file, root.join("backup")).unwrap();
            }
            std::fs::write(&file, b"second").unwrap();
            let mut first = t.pending.remove(&file).unwrap();
            first.due = Instant::now();
            t.pending.insert_if_absent(file.clone(), first);
            // Tests running beside this one can hold both reader slots, and
            // without a free one the recheck does not start.
            let end = Instant::now() + Duration::from_secs(20);
            while t.pending.jobs[&file].early.is_some() {
                assert!(Instant::now() < end, "the changed file was not noticed");
                t.tick(Duration::ZERO).unwrap();
            }
            let new = Instant::now();
            t.schedule(file.clone(), Source::Live, None, Some((new, kind)));
            let mut job = t.pending.remove(&file).unwrap();
            assert_eq!(job.received, Some(new));
            assert!(
                job.early == Some(mode),
                "{name} was delayed by the previous generation"
            );
            if replace {
                assert_eq!(t.prepare(&file, &mut job), Err("defer"));
            } else {
                assert_eq!(
                    job.due,
                    new + if mode == Early::Package {
                        PACKAGE_QUIET
                    } else {
                        QUIET - VERIFY
                    }
                );
                assert_eq!(t.prepare(&file, &mut job), Err("checking"));
            }
            assert!(t.rows().unwrap().is_empty());
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn duplicate_partial_notice_keeps_the_repair_witness() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &tmp.path().join("db"), &[], [26; 32]).unwrap();
        t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
        let file = root.join("draft.docx");
        let kind = EventKind::Create(notify::event::CreateKind::File);
        std::fs::write(&file, []).unwrap();
        for _ in 0..2 {
            t.schedule(
                file.clone(),
                Source::Live,
                None,
                Some((Instant::now() - PACKAGE_QUIET, kind)),
            );
            t.tick(Duration::ZERO).unwrap();
            assert!(t.pending.jobs[&file].interrupted.is_some());
        }
        std::fs::write(&file, b"changed").unwrap();
        let next = Instant::now();
        t.schedule(file.clone(), Source::Live, None, Some((next, kind)));
        let mut job = t.pending.remove(&file).unwrap();
        assert!(job.early == Some(Early::Package));
        assert_eq!(job.received, Some(next));
        assert_eq!(t.prepare(&file, &mut job), Err("checking"));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn bare_headers_wait_for_the_ordinary_sample() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &tmp.path().join("db"), &[], [27; 32]).unwrap();
        t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
        let kind = EventKind::Create(notify::event::CreateKind::File);
        for (name, bytes) in [
            ("frame.clip", &b"CSFCHUNK"[..]),
            ("art.ai", b"%PDF-1.7\n"),
            ("a.blend", b"\x1f\x8b\x08\0\0\0\0\0\0\0"),
            ("b.blend", b"\x28\xb5\x2f\xfd"),
            ("video.prproj", b"<PremiereData>\n"),
        ] {
            let file = root.join(name);
            std::fs::write(&file, bytes).unwrap();
            t.schedule(
                file.clone(),
                Source::Live,
                None,
                Some((Instant::now() - QUIET, kind)),
            );
            let mut job = t.pending.remove(&file).unwrap();
            assert_eq!(t.observe(&file, &mut job), Err("checking"));
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                assert!(Instant::now() < deadline);
                let result = t.observe(&file, &mut job);
                if result != Err("reader_busy") {
                    assert_eq!(result, Err("incomplete_sample"), "{name}");
                    break;
                }
                std::thread::yield_now();
            }
            assert!(t.rows().unwrap().is_empty());
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn small_version_headers_start_verification_inside_the_quiet_window() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [24; 32]).unwrap();
        let data = EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Content));
        let extensions = ["ai", "blend", "clip", "prproj", "dwg", "rpp"].into_iter();
        #[cfg(windows)]
        let extensions = extensions.chain(["psd", "tscn"]);
        for ext in extensions {
            let file = root.join(format!("draft.{ext}"));
            #[cfg(windows)]
            std::fs::write(&file, b"sample").unwrap();
            let at = Instant::now() - Duration::from_millis(200);
            t.schedule(file.clone(), Source::Live, None, Some((at, data)));
            let job = &t.pending.jobs[&file];
            assert_eq!(job.due + VERIFY, at + QUIET);
            t.schedule(
                file.clone(),
                Source::Live,
                None,
                Some((
                    Instant::now(),
                    EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
                )),
            );
            t.schedule(
                file.clone(),
                Source::Live,
                None,
                Some((Instant::now(), data)),
            );
            let job = &t.pending.jobs[&file];
            assert_eq!(job.due, job.queued + QUIET);
        }
        let path = root.join("big.blend");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(hashing::THRESHOLD)
            .unwrap();
        t.schedule(
            path.clone(),
            Source::Live,
            None,
            Some((Instant::now(), data)),
        );
        let mut job = t.pending.remove(&path).unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(t.prepare(&path, &mut job), Err("defer"));
        #[cfg(windows)]
        {
            // The size changes nothing about when the bytes may be read.
            assert_eq!(job.due, job.latest_notice + (QUIET - VERIFY));
            assert_eq!(t.prepare(&path, &mut job), Err("checking"));
            assert!(matches!(job.first, Some((_, true))));
            let read = job.verification_due(job.due);
            assert_eq!(read, job.due + VERIFY);
            assert!(read >= job.latest_notice + QUIET);
        }
        job.defer();
        assert_eq!(job.due, job.queued + QUIET);
    }

    /// A live save of a large file whose first sample was taken in time.
    #[cfg(windows)]
    fn large_sampled(t: &mut Tracker, path: &Path, end: u8) -> Job {
        use std::io::{Seek, SeekFrom, Write};
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(b"BLENDER-v300 synthetic").unwrap();
        file.set_len(hashing::THRESHOLD).unwrap();
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(&[end]).unwrap();
        drop(file);
        let kind = EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Content));
        t.schedule(
            path.to_owned(),
            Source::Live,
            None,
            Some((Instant::now() - QUIET, kind)),
        );
        let mut job = t.pending.remove(path).unwrap();
        assert_eq!(t.observe(path, &mut job), Err("checking"));
        job
    }
    #[cfg(windows)]
    fn large_tracker(tmp: &tempfile::TempDir) -> (Tracker, PathBuf) {
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [25; 32]).unwrap();
        // Only the notices given by the test count.
        t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
        (t, root.join("big.blend"))
    }

    #[cfg(windows)]
    #[test]
    fn a_large_file_with_an_empty_end_waits_for_the_ordinary_sample() {
        for (end, early) in [(0, Err("incomplete_sample")), (1, Ok(()))] {
            let tmp = tempfile::tempdir().unwrap();
            let (mut t, path) = large_tracker(&tmp);
            let mut job = large_sampled(&mut t, &path, end);
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                assert!(Instant::now() < deadline);
                let result = t.observe(&path, &mut job);
                if result != Err("reader_busy") {
                    assert_eq!(result, early, "end={end}");
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(t.rows().unwrap().len(), usize::from(end));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_large_file_caught_being_written_is_left_alone_for_a_second() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, path) = large_tracker(&tmp);
        let mut job = large_sampled(&mut t, &path, 1);
        let deadline = Instant::now() + Duration::from_secs(30);
        while job.worker.is_none() {
            assert!(Instant::now() < deadline);
            assert_eq!(t.prepare(&path, &mut job), Err("reader_busy"));
        }
        let epoch = t.epoch;
        let seen = Instant::now();
        t.conclude(path.clone(), job, epoch, Err("unstable"))
            .unwrap();
        let job = &t.pending.jobs[&path];
        assert!(job.due >= seen + Duration::from_secs(1));
        assert!(job.early.is_none() && job.worker.is_none() && job.first.is_none());

        // Notices of other files interrupted it: nothing proves a writer.
        t.pending.remove(&path).unwrap();
        let mut job = large_sampled(&mut t, &path, 1);
        while job.worker.is_none() {
            assert!(Instant::now() < deadline);
            assert_eq!(t.prepare(&path, &mut job), Err("reader_busy"));
        }
        t.backlog = true;
        let seen = Instant::now();
        t.conclude(path.clone(), job, epoch, Err("unstable"))
            .unwrap();
        assert!(t.pending.jobs[&path].due < seen + Duration::from_secs(1));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn package_quiet_time_counts_from_latest_callback_even_when_the_owner_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [24; 32]).unwrap();
        let file = root.join("draft.docx");
        let at = Instant::now() - Duration::from_millis(120);
        let later = at + Duration::from_millis(50);
        for event in [at, later] {
            t.schedule(
                file.clone(),
                Source::Live,
                None,
                Some((event, EventKind::Create(notify::event::CreateKind::File))),
            );
        }
        let job = &t.pending.jobs[&file];
        // Both callbacks were already queued before the first metadata
        // lookup. Windows cannot prove that they refer to the same save.
        #[cfg(windows)]
        assert_eq!(job.received, Some(later));
        #[cfg(target_os = "macos")]
        assert_eq!(job.received, Some(at));
        assert_eq!(job.due, later + PACKAGE_QUIET);
        // With a callback 200 ms into the 500 ms interval, leave time
        // for both reads and a commit after the full verification gap.
        let next_write = later + Duration::from_millis(300);
        assert!(job.due + VERIFY < next_write);
    }

    #[cfg(windows)]
    #[test]
    fn version_overlap_uses_only_a_matching_admission_and_keeps_both_deadlines() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [29; 32]).unwrap();
        let file = root.join("draft.blend");
        std::fs::write(&file, b"first").unwrap();
        let kind = EventKind::Modify(ModifyKind::Any);
        let first = Instant::now();
        t.schedule(file.clone(), Source::Live, None, Some((first, kind)));
        let latest = Instant::now();
        t.schedule(file.clone(), Source::Live, None, Some((latest, kind)));
        let mut job = t.pending.remove(&file).unwrap();
        assert_eq!(t.prepare(&file, &mut job), Err("checking"));
        // Use a synthetic dispatch clock, not scheduler-dependent sleeps.
        job.queued = latest + Duration::from_millis(50);
        let observed = job.due + Duration::from_millis(130);
        assert_eq!(job.verification_due(observed), latest + QUIET);
        assert!(job.verification_due(observed) >= job.queued + VERIFY);
        assert!(job.verification_due(observed) < observed + VERIFY);

        // A notice handled late cannot stand in for a sample we never took.
        job.queued = observed - Duration::from_millis(40);
        assert_eq!(job.verification_due(observed), job.queued + VERIFY);
        job.interrupted = job.admission.clone();
        assert_eq!(job.verification_due(observed), observed + VERIFY);
        job.interrupted = None;
        std::fs::write(&file, b"longer data").unwrap();
        job.first = Some((t.scope.open(&file).unwrap().into_stamp(), false));
        assert_eq!(job.verification_due(observed), observed + VERIFY);
        assert!(t.rows().unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn fallback_counts_only_unchanged_queue_time_and_requires_fresh_samples() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [30; 32]).unwrap();
        let file = root.join("draft.xlsx");
        std::fs::write(&file, b"partial").unwrap();
        let kind = EventKind::Modify(ModifyKind::Any);
        let latest = Instant::now() - Duration::from_millis(175);
        t.schedule(file.clone(), Source::Live, None, Some((latest, kind)));
        let mut job = t.pending.remove(&file).unwrap();
        job.interrupted = job.admission.clone();
        job.defer();
        job.due = Instant::now();
        assert_eq!(t.prepare(&file, &mut job), Err("checking"));
        let observed = latest + Duration::from_millis(380);
        assert_eq!(job.verification_due(observed), latest + QUIET);
        let late = latest + Duration::from_millis(640);
        assert_eq!(job.verification_due(late), late + VERIFY);
        // A silent edit before the fresh sample cannot use the old deadline.
        std::fs::write(&file, b"longer and different").unwrap();
        job.first = None;
        assert_eq!(t.prepare(&file, &mut job), Err("checking"));
        assert!(job.verification_due(observed) >= job.queued + QUIET);
        job.admission = None;
        job.first = job.interrupted.clone().map(|stamp| (stamp, false));
        assert!(job.verification_due(observed) >= job.queued + QUIET);
    }

    #[cfg(windows)]
    #[test]
    fn a_verified_package_burst_keeps_the_first_notice_and_latest_quiet_deadline() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [25; 32]).unwrap();
        let file = root.join("draft.docx");
        std::fs::write(&file, b"unchanged package").unwrap();
        let kind = EventKind::Create(notify::event::CreateKind::File);
        let first = Instant::now() - Duration::from_millis(50);
        t.schedule(file.clone(), Source::Live, None, Some((first, kind)));
        let latest = Instant::now();
        t.schedule(file.clone(), Source::Live, None, Some((latest, kind)));
        let job = &t.pending.jobs[&file];
        assert_eq!(job.received, Some(first));
        assert_eq!(job.due, latest + PACKAGE_QUIET);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn early_package_reads_stay_with_small_live_packages_only() {
        use notify::event::{DataChange, MetadataKind};
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir(&root).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("db"), &[], [30; 32]).unwrap();
        let data = EventKind::Modify(ModifyKind::Data(DataChange::Content));
        let meta = EventKind::Modify(ModifyKind::Metadata(MetadataKind::Extended));
        let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Any));
        let send = |t: &mut Tracker, path: &Path, kind| {
            t.schedule(
                path.to_owned(),
                Source::Live,
                None,
                Some((Instant::now(), kind)),
            );
        };
        let file = root.join("draft.DOCX");
        for kind in [meta, data] {
            let at = Instant::now();
            t.schedule(file.clone(), Source::Live, None, Some((at, kind)));
            let job = &t.pending.jobs[&file];
            assert!(job.early == Some(Early::Package));
            assert_eq!(job.due, at + PACKAGE_QUIET);
        }
        for kind in [rename, meta, data] {
            send(&mut t, &file, kind);
            let job = &t.pending.jobs[&file];
            assert!(job.early.is_none());
            assert_eq!(job.due, job.queued + QUIET);
        }
        for (name, source) in [("a.pptx", Source::Recovery), ("b.kra", Source::Periodic)] {
            let path = root.join(name);
            t.queue(path.clone(), source, None);
            assert!(t.pending.jobs[&path].early.is_none());
        }
        let scene = root.join("scene.tscn");
        send(&mut t, &scene, data);
        assert!(t.pending.jobs[&scene].early.is_none());
        for size in [0, hashing::THRESHOLD - 1, hashing::THRESHOLD] {
            let path = root.join(format!("draft{size}.xlsx"));
            fs::File::create(&path).unwrap().set_len(size).unwrap();
            send(&mut t, &path, data);
            let mut job = t.pending.remove(&path).unwrap();
            assert!(job.early == Some(Early::Package));
            let result = t.prepare(&path, &mut job);
            if size == 0 {
                assert_eq!(result, Err("incomplete_sample"));
                assert!(job.sample.is_some());
            } else if size == hashing::THRESHOLD - 1 {
                assert_eq!(result, Err("checking"));
            } else {
                assert_eq!(result, Err("defer"));
            }
            job.defer();
            assert!(job.first.is_none() && job.worker.is_none() && job.early.is_none());
            assert_eq!(job.due, job.queued + QUIET);
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn an_early_child_removal_blocks_partial_directory_confirmation() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("root");
        let from = root.join("before");
        let to = root.join("after");
        fs::create_dir_all(&from).unwrap();
        for name in ["a.tscn", "b.tscn"] {
            fs::write(
                from.join(name),
                "[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
            )
            .unwrap();
        }
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [1; 32]).unwrap();
        t.reconcile().unwrap();
        #[cfg(target_os = "macos")]
        let inode = t.folders[&from]
            .rsplit_once(':')
            .unwrap()
            .1
            .parse()
            .unwrap();
        t.present.insert(from.join("b.tscn"), None);
        fs::rename(&from, &to).unwrap();
        #[cfg(windows)]
        t.folder_moved(from, to).unwrap();
        #[cfg(target_os = "macos")]
        t.folder_event(native_pairs::Directory {
            from,
            to,
            inode,
            at: Instant::now(),
        })
        .unwrap();
        assert!(!t.location_changed());
        assert!(
            t.rows()
                .unwrap()
                .iter()
                .all(|r| r.get("currentRelative").is_none())
        );
    }
    #[test]
    fn failed_rescan_oversized_and_full_callbacks_all_force_recovery() {
        let (tx, rx) = mpsc::sync_channel(1);
        let lost = AtomicBool::new(false);
        let now = Instant::now();
        let normal = Event::default().add_path("test.docx".into());
        let huge = Event {
            paths: vec!["test.docx".into(); 65],
            ..Default::default()
        };
        let short = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path("a.tmp".into());
        for event in [
            Err(notify::Error::generic("test")),
            Ok(normal.clone().set_flag(Flag::Rescan)),
            Ok(huge),
            Ok(short.clone()),
            Ok(short.add_path("b".into()).add_path("c".into())),
            Ok(Event::default()),
        ] {
            enqueue(&tx, &lost, now, event);
            assert!(lost.swap(false, Ordering::AcqRel));
            assert!(rx.try_recv().is_err());
        }
        enqueue(&tx, &lost, now, Ok(normal.clone()));
        assert!(!lost.load(Ordering::Acquire));
        enqueue(&tx, &lost, now, Ok(normal));
        assert!(lost.load(Ordering::Acquire));
        assert_eq!(rx.try_recv().unwrap().0, now);
    }
}

/// Hosts that inject keys scan without the streaming index. Unreadable
/// documents must be reported the same way there.
#[cfg(all(test, any(windows, target_os = "macos")))]
mod unreadable_tests {
    use super::*;
    use std::fs;

    const SCENE: &[u8] = b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n";

    fn folder() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir(&root).unwrap();
        (temp, base, root)
    }
    fn pump_until(t: &mut Tracker, done: impl Fn(&Tracker) -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while !done(t) {
            assert!(Instant::now() < end, "{:?} {:?}", t.issues(), t.failed);
            t.tick(Duration::from_millis(6)).unwrap();
        }
    }

    #[test]
    fn hard_linked_document_is_a_gap_without_the_streaming_index() {
        let (_temp, base, root) = folder();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        fs::write(base.join("outside.tscn"), SCENE).unwrap();
        fs::hard_link(base.join("outside.tscn"), root.join("linked.tscn")).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        assert!(t.issues().is_empty(), "{:?}", t.issues());
        let unreadable = t.unreadable();
        assert_eq!(unreadable.total, 1);
        assert_eq!(unreadable.files, [Path::new("linked.tscn")]);
        assert!(!t.checkpoint_open);
        // Linked after the pass: the job counts it instead of blocking.
        fs::hard_link(base.join("outside.tscn"), root.join("late.tscn")).unwrap();
        pump_until(&mut t, |t| t.unreadable().total == 2);
        pump_until(&mut t, |t| t.pending.jobs.is_empty() && !t.checkpoint_open);
        assert!(t.issues().is_empty(), "{:?}", t.issues());
        // The periodic pass lists both as gaps and keeps the project open.
        t.next_scan = Instant::now();
        t.tick(Duration::ZERO).unwrap();
        pump_until(&mut t, |t| {
            t.periodic.is_none() && t.pending.jobs.is_empty() && !t.checkpoint_open
        });
        assert!(t.issues().is_empty(), "{:?}", t.issues());
        assert_eq!(t.unreadable().total, 2);
    }

    #[test]
    fn only_unreadable_documents_block_without_the_streaming_index() {
        let (_temp, base, root) = folder();
        for name in ["one.tscn", "two.tscn"] {
            fs::write(base.join(name), SCENE).unwrap();
            fs::hard_link(base.join(name), root.join(name)).unwrap();
        }
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        assert_eq!(t.issues(), ["unopenable"]);
        assert_eq!(t.unreadable().total, 2);
        assert!(t.checkpoint_open);
        t.close_checkpoint().unwrap();
        assert!(t.checkpoint_open);
        // Deleting them leaves nothing that could block the project.
        fs::remove_file(root.join("one.tscn")).unwrap();
        fs::remove_file(root.join("two.tscn")).unwrap();
        pump_until(&mut t, |t| t.unreadable().total == 0);
        assert!(t.issues().is_empty(), "{:?}", t.issues());
        // A new readable document is recorded and the checkpoint closes.
        fs::write(root.join("three.tscn"), SCENE).unwrap();
        pump_until(&mut t, |t| t.pending.jobs.is_empty() && !t.checkpoint_open);
        assert!(t.issues().is_empty(), "{:?}", t.issues());
    }

    #[test]
    fn readable_document_clears_the_all_unreadable_block() {
        let (_temp, base, root) = folder();
        for name in ["one.tscn", "two.tscn"] {
            fs::write(base.join(name), SCENE).unwrap();
            fs::hard_link(base.join(name), root.join(name)).unwrap();
        }
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        assert_eq!(t.issues(), ["unopenable"]);
        // A readable copy appears. The folder as a whole is readable.
        fs::write(root.join("three.tscn"), SCENE).unwrap();
        pump_until(&mut t, |t| t.issues().is_empty());
        pump_until(&mut t, |t| t.pending.jobs.is_empty() && !t.checkpoint_open);
        assert_eq!(t.unreadable().total, 2);
    }

    #[test]
    fn folder_gaps_use_folder_codes_not_the_file_code() {
        let (_temp, base, root) = folder();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        assert!(t.issues().is_empty(), "{:?}", t.issues());
        t.incomplete = true;
        assert_eq!(t.pass_issues(), [FOLDER_UNAVAILABLE]);
        t.network = true;
        assert_eq!(t.pass_issues(), [crate::scope::NETWORK]);
        // A file that failed after reader retries keeps the file code.
        t.failed.insert(root.join("draft.tscn"), "unavailable");
        assert_eq!(t.issues(), ["unavailable", "network_folder"]);
        // A complete pass clears both folder codes.
        t.failed.clear();
        t.reconcile().unwrap();
        assert!(t.pass_issues().is_empty(), "{:?}", t.pass_issues());
    }

    #[test]
    fn network_subfolder_is_reported_by_every_pass() {
        use crate::scope::{NETWORK, inject};
        let (_temp, base, root) = folder();
        let share = root.join("share");
        fs::create_dir(&share).unwrap();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        fs::write(share.join("one.tscn"), SCENE).unwrap();
        // A full pass without the streaming index.
        let guard = inject::network_folder(&share);
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        assert_eq!(t.issues(), [NETWORK]);
        assert!(t.file_issues().is_empty());
        let periodic = |t: &mut Tracker| {
            t.next_scan = Instant::now();
            t.tick(Duration::ZERO).unwrap();
            pump_until(t, |t| t.periodic.is_none());
        };
        // Once the folder can be listed, a complete periodic pass clears it,
        // and the next one that cannot list it reports it again.
        drop(guard);
        periodic(&mut t);
        assert!(t.pass_issues().is_empty(), "{:?}", t.pass_issues());
        let guard = inject::network_folder(&share);
        periodic(&mut t);
        assert_eq!(t.pass_issues(), [NETWORK]);
        drop(guard);
        drop(t);

        // The streaming index reports it the same way.
        let guard = inject::network_folder(&share);
        let scope = Scope::new(&root, &[]).unwrap();
        let mut t = Tracker::start_selected_using(
            &root,
            &base.join("index.sqlite"),
            &[],
            &scope.root_identity().unwrap(),
            |_| Ok([6; 32]),
        )
        .unwrap();
        t.prepare_recording().unwrap();
        pump_until(&mut t, |t| !t.pass_issues().is_empty());
        assert_eq!(t.issues(), [NETWORK]);
        assert_eq!(t.inventory().unwrap()["incomplete"], true);
        assert!(!t.prepared());
        drop(guard);
        t.reconcile().unwrap();
        pump_until(&mut t, Tracker::prepared);
        assert!(t.issues().is_empty(), "{:?}", t.issues());
    }

    #[test]
    fn failed_and_unreadable_never_count_the_same_file() {
        let (_temp, base, root) = folder();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        let late = root.join("late.tscn");
        let damaged = root.join("damaged.tscn");
        // A job failed on a file before a pass listed it as unreadable.
        t.failed.insert(late.clone(), "outside_scope");
        t.failed.insert(damaged.clone(), "read");
        t.scan_unreadable.extend([late.clone(), damaged.clone()]);
        t.finish_pass(3, false);
        // The pass gap replaces the file block. Other failures still block
        // and are reported once, with their own code.
        assert_eq!(t.file_issues(), ["read"]);
        let unreadable = t.unreadable();
        assert_eq!(unreadable.total, 1);
        assert_eq!(unreadable.files, [Path::new("late.tscn")]);
        assert!(!t.unopenable);
    }

    /// R3: only a name proven missing from its unchanged parent may end a
    /// failed job quietly. A path through a link, an excluded folder and a
    /// replaced root folder still keep "outside_scope".
    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_proven_missing_name_ends_a_failed_job() {
        let (_temp, base, root) = folder();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        fs::create_dir(base.join("elsewhere")).unwrap();
        fs::write(base.join("elsewhere/real.tscn"), SCENE).unwrap();
        fs::create_dir(root.join("links")).unwrap();
        let links = root.join("links");
        std::os::unix::fs::symlink(base.join("elsewhere"), links.join("out")).unwrap();
        std::os::unix::fs::symlink(base.join("elsewhere/real.tscn"), links.join("alias.tscn"))
            .unwrap();
        fs::create_dir(root.join("private")).unwrap();
        let exclusions = [PathBuf::from("private")];
        let mut t = Tracker::with_key(&root, &base.join("log"), &exclusions, [5; 32]).unwrap();
        // Inject only the two notices below. macOS can deliver late events
        // for the symlinks created during fixture setup.
        let (_tx, rx) = mpsc::sync_channel(1);
        t.rx = rx;
        t.pairs = None;
        t.lost = Arc::new(AtomicBool::new(false));
        t.reconcile().unwrap();
        let renamed = root.join("renamed.tscn");
        let escaped = links.join("out/gone.tscn");
        assert!(t.confirmed_gone(&renamed));
        assert!(!t.confirmed_gone(&root.join("draft.tscn")));
        assert!(!t.confirmed_gone(&escaped));
        // A link holds its name, but does not hide other names beside it.
        assert!(!t.confirmed_gone(&links.join("alias.tscn")));
        assert!(!t.confirmed_gone(&links.join("ALIAS.tscn")));
        assert!(t.confirmed_gone(&links.join("gone.tscn")));
        assert!(!t.confirmed_gone(&root.join("private/gone.tscn")));

        // A notice for a name that is gone ends quietly. A path behind a link
        // that leads outside the folder still blocks with its own code.
        for path in [&renamed, &escaped] {
            t.queue(path.clone(), Source::Live, None);
        }
        pump_until(&mut t, |t| t.pending.jobs.is_empty());
        assert_eq!(t.file_issues(), ["outside_scope"]);
        assert!(t.failed.contains_key(&escaped));

        // A replaced root folder is never taken as proof that a name is gone.
        fs::rename(&root, base.join("old")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(!t.confirmed_gone(&renamed));
    }

    /// R3: the streaming index never lists a gone name again, so the end of
    /// its complete pass must drop a failure for that name. A failure behind
    /// a link that leads outside the folder stays.
    #[cfg(target_os = "macos")]
    #[test]
    fn streaming_pass_forgets_failures_for_gone_names() {
        let (_temp, base, root) = folder();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        fs::create_dir(base.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(base.join("elsewhere"), root.join("out")).unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        let mut t = Tracker::start_selected_using(
            &root,
            &base.join("index.sqlite"),
            &[],
            &scope.root_identity().unwrap(),
            |_| Ok([6; 32]),
        )
        .unwrap();
        t.prepare_recording().unwrap();
        pump_until(&mut t, Tracker::prepared);
        let gone = root.join("renamed.tscn");
        let escaped = root.join("out/gone.tscn");
        // Failures recorded while absence could not be proven yet.
        t.failed.insert(gone.clone(), "outside_scope");
        t.failed.insert(escaped.clone(), "outside_scope");
        t.next_scan = Instant::now();
        t.tick(Duration::ZERO).unwrap();
        pump_until(&mut t, |t| !t.failed.contains_key(&gone));
        pump_until(&mut t, |t| t.index.as_ref().is_some_and(|w| !w.scanning));
        assert_eq!(t.file_issues(), ["outside_scope"]);
        assert!(t.failed.contains_key(&escaped));
    }

    // Windows may refuse to move a folder while the tracker holds it open.
    #[cfg(target_os = "macos")]
    #[test]
    fn replaced_folder_is_never_demoted_to_a_file_gap() {
        let (_temp, base, root) = folder();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        let mut t = Tracker::with_key(&root, &base.join("log"), &[], [5; 32]).unwrap();
        t.reconcile().unwrap();
        fs::rename(&root, base.join("old")).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("draft.tscn"), SCENE).unwrap();
        // The folder error is reported as it is, not as one file.
        assert_eq!(
            t.unreadable_document(&root.join("draft.tscn")),
            Err("outside_scope")
        );
        assert_eq!(t.unreadable().total, 0);
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[path = "watch_preservation.rs"]
mod preservation;
