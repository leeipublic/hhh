//! An admission covers both passes over a single handle and any child reader.
//! Completed results and cancelled, blocked reads keep their permit until dropped.
use super::{Candidate, Result, Write};
use crate::{
    reader::{self, Slot},
    scope::Opened,
    version::Version,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

pub(crate) const THRESHOLD: u64 = 8 * 1024 * 1024;
// One outstanding large recording job leaves the other lane available
// for small files. The actual I/O limit also covers imports and catalog
// reads and is released between passes even if no one polls the result.
static BIG_RECORDING: AtomicBool = AtomicBool::new(false);

pub(crate) struct Permit {
    slot: Slot,
    big: bool,
}
impl Permit {
    pub(crate) fn reserve(big: bool) -> Result<Arc<Self>> {
        Self::admit(Slot::reserve()?, big)
    }
    fn admit(slot: Slot, big: bool) -> Result<Arc<Self>> {
        if big && slot.is_recording() {
            BIG_RECORDING
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| "reader_busy")?;
        }
        Ok(Arc::new(Self { slot, big }))
    }
    pub(super) fn available(big: bool) -> bool {
        Slot::recording_available() && (!big || !BIG_RECORDING.load(Ordering::Acquire))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        if self.big && self.slot.is_recording() {
            BIG_RECORDING.store(false, Ordering::Release);
        }
    }
}

pub(crate) struct Task<T> {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<T>>>,
    _permit: Arc<Permit>,
}
impl<T: Send + 'static> Task<T> {
    pub(crate) fn launch(
        permit: Arc<Permit>,
        run: impl FnOnce(&AtomicBool, &Slot) -> Result<T> + Send + 'static,
    ) -> Result<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let held = permit.clone();
        let thread = thread::Builder::new()
            .name("hhh-analysis".into())
            .spawn(move || {
                reader::with_cancellation(&stop, || {
                    let _io = held
                        .big
                        .then(|| reader::Execution::large(&stop))
                        .transpose()?;
                    let value = run(&stop, &held.slot)?;
                    if stop.load(Ordering::Acquire) {
                        return Err("cancelled");
                    }
                    Ok(value)
                })
            })
            .map_err(|_| "unavailable")?;
        #[cfg(windows)]
        super::dispatch::align(&thread);
        Ok(Self {
            cancel,
            thread: Some(thread),
            _permit: permit,
        })
    }
    pub(crate) fn ready(&self) -> bool {
        self.thread.as_ref().is_some_and(JoinHandle::is_finished)
    }
    pub(crate) fn take(&mut self) -> Result<T> {
        if !self.ready() {
            return Err("reader_busy");
        }
        self.thread
            .take()
            .ok_or("unavailable")?
            .join()
            .map_err(|_| "unavailable")?
    }
}
impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub(super) enum Phase {
    Initial(Candidate),
    Verified(crate::scope::Kept, Write),
}
// A burst of small Windows saves used to create and join a new OS thread
// for each digest pass. The process-wide permits already bound the entire
// two-pass lifetime (including cancelled reads and undelivered results).
// Reuse at most two threads without admitting any additional work.
#[cfg(windows)]
mod windows {
    use super::*;
    use std::sync::{Condvar, Mutex, mpsc};
    use std::time::Duration;

    type Work = Box<dyn FnOnce() + Send>;
    fn submit(work: Work) -> Result<()> {
        static QUEUE: Mutex<Option<mpsc::SyncSender<Work>>> = Mutex::new(None);
        let mut queue = QUEUE.lock().unwrap();
        // Leave the queue uninitialized if an OS thread cannot be created.
        // The next admission can then retry, just as the per-pass reader did.
        if queue.is_none() {
            let (tx, rx) = mpsc::sync_channel::<Work>(2);
            let rx = Arc::new(Mutex::new(rx));
            for _ in 0..2 {
                let rx = rx.clone();
                let reader = thread::Builder::new()
                    .name("hhh-live-analysis".into())
                    .spawn(move || {
                        loop {
                            // Never hold the shared receiver across the analysis.
                            let next = rx.lock().unwrap().recv();
                            let Ok(work) = next else { return };
                            work();
                        }
                    })
                    .map_err(|_| "unavailable")?;
                super::super::dispatch::align(&reader);
            }
            *queue = Some(tx);
        }
        queue
            .as_ref()
            .ok_or("unavailable")?
            .try_send(work)
            .map_err(|_| "unavailable")
    }

    static GATE: Mutex<()> = Mutex::new(());
    static DONE: Condvar = Condvar::new();

    pub(in crate::watch) struct Worker {
        cancel: Arc<AtomicBool>,
        result: Arc<Mutex<Option<Result<Phase>>>>,
        pub(super) _permit: Arc<Permit>,
    }

    impl Worker {
        pub(super) fn launch(
            permit: Arc<Permit>,
            run: impl FnOnce(&AtomicBool, &Slot) -> Result<Phase> + Send + 'static,
        ) -> Result<Self> {
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            let held = permit.clone();
            let result = Arc::new(Mutex::new(None));
            let output = result.clone();
            let aligned = super::super::dispatch::adjusted();
            submit(Box::new(move || {
                super::super::dispatch::reader(aligned);
                let read = || {
                    reader::with_cancellation(&stop, || {
                        if stop.load(Ordering::Acquire) {
                            return Err("cancelled");
                        }
                        let _io = held
                            .big
                            .then(|| reader::Execution::large(&stop))
                            .transpose()?;
                        let value = run(&stop, &held.slot)?;
                        if stop.load(Ordering::Acquire) {
                            return Err("cancelled");
                        }
                        Ok(value)
                    })
                };
                // A panicking reader must not poison other projects or cause
                // the next invocation to inherit its priority or cancellation.
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
                    .unwrap_or(Err("unavailable"));
                let _gate = GATE.lock().unwrap();
                *output.lock().unwrap() = Some(done);
                DONE.notify_all();
            }))?;
            Ok(Self {
                cancel,
                result,
                _permit: permit,
            })
        }
        pub(in crate::watch) fn ready(&self) -> bool {
            self.result.lock().unwrap().is_some()
        }
        pub(in crate::watch) fn take(&mut self) -> Result<Phase> {
            self.result.lock().unwrap().take().ok_or("reader_busy")?
        }
        /// A verified result that suits the caller. Anything else stays, to
        /// be taken in its turn.
        pub(in crate::watch) fn take_if(
            &self,
            suits: impl FnOnce(&crate::scope::Kept, &Write) -> bool,
        ) -> Option<(crate::scope::Kept, Write)> {
            let mut result = self.result.lock().unwrap();
            if !matches!(&*result, Some(Ok(Phase::Verified(o, w))) if suits(o, w)) {
                return None;
            }
            match result.take() {
                Some(Ok(Phase::Verified(opened, write))) => Some((opened, write)),
                _ => None,
            }
        }
        pub(in crate::watch) fn wait(timeout: Duration, mut pending: impl FnMut() -> bool) {
            drop(DONE.wait_timeout_while(GATE.lock().unwrap(), timeout, |_| pending()));
        }
    }

    impl Drop for Worker {
        fn drop(&mut self) {
            self.cancel.store(true, Ordering::Release);
        }
    }
}
#[cfg(windows)]
pub(super) use windows::Worker;
#[cfg(not(windows))]
pub(super) type Worker = Task<Phase>;
#[cfg(windows)]
fn empty_end(mut file: &std::fs::File) -> Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut end = [0; 4096];
    file.seek(SeekFrom::End(-(end.len() as i64)))
        .and_then(|_| file.read_exact(&mut end))
        .map_err(|_| "read")?;
    Ok(end.iter().all(|byte| *byte == 0))
}
impl Worker {
    pub(super) fn start(
        path: PathBuf,
        opened: Opened,
        large: bool,
        _confirm_empty: bool,
    ) -> Result<Self> {
        Self::launch(Permit::admit(Slot::recording()?, large)?, move |stop, _| {
            // Keep the handle query off the observer. A writer can pause
            // past QUIET after truncating, then fill without another notice.
            #[cfg(windows)]
            if _confirm_empty && opened.size == 0 && !opened.confirm_empty(&path) {
                return Err("unstable");
            }
            Self::initial(&path, opened, large, stop).map(Phase::Initial)
        })
    }

    fn initial(
        path: &std::path::Path,
        opened: Opened,
        _large: bool,
        stop: &AtomicBool,
    ) -> Result<Candidate> {
        #[allow(unused_mut)]
        let mut version = Version::inspect(path, &opened.file).map_err(|e| match e {
            "damaged" | "limited" | "mismatch" => e,
            _ => "unreadable",
        })?;
        // Space can be reserved first and filled later without a notice.
        // An empty end is no more finished than a bare header.
        #[cfg(windows)]
        if _large && empty_end(&opened.file)? {
            version.header_only = true;
        }
        let hash = crate::export::digest_until(&opened.file, || stop.load(Ordering::Acquire))?;
        Ok(Candidate {
            opened,
            hash,
            version,
        })
    }

    /// A small version with a known predecessor can use the same permit for
    /// both passes without waiting for the owner in between.
    #[cfg(windows)]
    pub(super) fn linked(
        path: PathBuf,
        opened: Opened,
        same_file_hash: Option<String>,
        build: impl FnOnce(&Opened, Version, String, &AtomicBool, &Slot) -> Result<Write>
        + Send
        + 'static,
    ) -> Result<Self> {
        Self::launch(
            Permit::admit(Slot::recording()?, false)?,
            move |stop, slot| {
                let candidate = Self::initial(&path, opened, false, stop)?;
                // Unchanged bytes in the same file are neither a new version
                // nor an identity rebind. Leave any repair to the owner.
                if same_file_hash.as_ref() == Some(&candidate.hash) {
                    return Ok(Phase::Initial(candidate));
                }
                let Candidate {
                    opened,
                    hash,
                    version,
                } = candidate;
                opened.confirm_sample(&path).map_err(|_| "unstable")?;
                if version.header_only {
                    return Err("incomplete_sample");
                }
                let write = build(&opened, version, hash, stop, slot)?;
                Self::verified(opened, write, stop)
            },
        )
    }

    pub(super) fn verify(
        &mut self,
        opened: Opened,
        build: impl FnOnce(&Opened, &AtomicBool, &Slot) -> Result<Write> + Send + 'static,
    ) -> Result<()> {
        *self = Self::launch(self._permit.clone(), move |stop, slot| {
            let write = build(&opened, stop, slot)?;
            Self::verified(opened, write, stop)
        })?;
        Err("reader_busy")
    }

    fn verified(opened: Opened, write: Write, stop: &AtomicBool) -> Result<Phase> {
        #[cfg(windows)]
        let mut write = write;
        let hash = crate::export::digest_until(&opened.file, || stop.load(Ordering::Acquire))?;
        if hash != write.hash {
            return Err("unstable");
        }
        #[cfg(windows)]
        if let Some(seal) = &mut write.seal {
            seal.confirm(&opened)?;
        }
        #[cfg(windows)]
        let opened = crate::scope::Kept::new(opened, write.seal.is_some());
        Ok(Phase::Verified(opened, write))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::Tracker;
    use std::{
        fs,
        io::{Seek, SeekFrom, Write},
        time::{Duration, Instant},
    };

    #[cfg(windows)]
    #[test]
    fn cancelled_worker_holds_its_slot_until_the_reader_really_stops() {
        let deadline = Instant::now() + Duration::from_secs(30);
        let reserve = || loop {
            if let Ok(permit) = Permit::reserve(false) {
                break permit;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        };
        let permit = reserve();
        let witness = Arc::downgrade(&permit);
        let (ready, started) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel();
        let (report, result) = std::sync::mpsc::channel();
        let first = Worker::launch(permit, move |_, _| {
            ready.send(()).unwrap();
            stopped.recv_timeout(Duration::from_secs(10)).unwrap();
            report.send(reader::cancelled()).unwrap();
            Err("cancelled")
        })
        .unwrap();
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(first);
        assert!(witness.upgrade().is_some());
        stop.send(()).unwrap();
        assert!(result.recv_timeout(Duration::from_secs(10)).unwrap());
        while witness.upgrade().is_some() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        #[cfg(panic = "unwind")]
        {
            let mut failed = Worker::launch(reserve(), |_, _| panic!("reader test")).unwrap();
            Worker::wait(Duration::from_secs(10), || !failed.ready());
            assert!(matches!(failed.take(), Err("unavailable")));
        }
        let mut next = Worker::launch(reserve(), |_, _| {
            assert!(!reader::cancelled());
            Err("fresh")
        })
        .unwrap();
        Worker::wait(Duration::from_secs(10), || !next.ready());
        assert!(matches!(next.take(), Err("fresh")));
    }

    /// A reader that raises itself only once it runs has already waited
    /// behind every busy program, twice for each file.
    #[cfg(windows)]
    #[test]
    fn readers_of_a_background_host_wait_for_work_with_its_priority() {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
        let name = "readers_of_a_background_host_wait_for_work_with_its_priority";
        if std::env::var_os("HHH_TEST_BACKGROUND").is_none() {
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--test-threads=1"])
                .env("HHH_TEST_BACKGROUND", "1")
                .creation_flags(BELOW_NORMAL_PRIORITY_CLASS)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        // The priority of the thread that did the work, during and after it.
        let look = || {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut worker = Worker::launch(Permit::reserve(false).unwrap(), move |_, _| {
                // SAFETY: only query the current thread.
                let seen = unsafe { (GetCurrentThreadId(), GetThreadPriority(GetCurrentThread())) };
                tx.send(seen).unwrap();
                Err("seen")
            })
            .unwrap();
            Worker::wait(Duration::from_secs(10), || !worker.ready());
            assert!(matches!(worker.take(), Err("seen")));
            let (id, during) = rx.recv().unwrap();
            // SAFETY: a handle to a thread that never ends, closed right here.
            unsafe {
                let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, id);
                assert!(!thread.is_null());
                let after = GetThreadPriority(thread);
                CloseHandle(thread);
                (during, after)
            }
        };
        let raised = (THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_HIGHEST);
        for _ in 0..4 {
            assert_eq!(crate::watch::run_observer(look), raised);
        }
        // Work for anyone else is not raised by what a thread did before.
        for _ in 0..4 {
            assert_eq!(look(), (THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_NORMAL));
        }
    }

    /// The digest reports the same failure as "read", which is tried again.
    #[cfg(windows)]
    #[test]
    fn a_failed_look_at_the_end_is_tried_again() {
        let file = tempfile::tempfile().unwrap();
        file.set_len(100).unwrap();
        assert_eq!(super::empty_end(&file), Err("read"));
    }

    #[test]
    fn cancellation_is_checked_between_digest_blocks() {
        let file = tempfile::tempfile().unwrap();
        file.set_len(THRESHOLD).unwrap();
        let polls = std::cell::Cell::new(0);
        assert_eq!(
            crate::export::digest_until(&file, || {
                polls.set(polls.get() + 1);
                polls.get() == 2
            }),
            Err("cancelled")
        );
        assert_eq!(polls.get(), 2);
    }

    #[test]
    fn gap_discards_worker_and_final_hash_rejects_same_stamp_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("root");
        fs::create_dir(&root).unwrap();
        let path = root.join("sparse.blend");
        fs::write(&path, b"BLENDER-v300\n").unwrap();
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.set_len(THRESHOLD).unwrap();
        let time = file.metadata().unwrap().modified().unwrap();
        let mut owner = Tracker::with_key(&root, &dir.path().join("db"), &[], [78; 32]).unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        let begin = |t: &mut Tracker| {
            while t.pending.jobs[&path].worker.is_none() {
                assert!(Instant::now() < end);
                t.tick(Duration::from_millis(20)).unwrap();
            }
        };
        begin(&mut owner);
        let epoch = owner.epoch;
        owner.lost.store(true, Ordering::Release);
        owner.drain(None).unwrap();
        assert_ne!(owner.epoch, epoch);
        assert!(owner.pending.jobs[&path].worker.is_none());
        assert!(owner.rows().unwrap().is_empty());
        begin(&mut owner);
        let mut job = owner.pending.remove(&path).unwrap();
        let wait = |j: &crate::watch::Job| {
            while !j.worker.as_ref().unwrap().ready() {
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&job);
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(&[1]).unwrap();
        file.set_modified(time).unwrap();
        // Bypass notification delivery deliberately. Neither metadata nor
        // the initial digest alone can detect this replacement of one byte.
        assert_eq!(owner.observe(&path, &mut job), Err("reader_busy"));
        wait(&job);
        assert_eq!(owner.observe(&path, &mut job), Err("unstable"));
        assert!(owner.rows().unwrap().is_empty());
        drop(job);
        owner.reconcile().unwrap();
        assert_eq!(owner.rows().unwrap().len(), 1);
        assert_eq!(
            owner.store.head("sparse.blend").unwrap().unwrap().hash,
            crate::export::digest(&file).unwrap()
        );
    }
}
