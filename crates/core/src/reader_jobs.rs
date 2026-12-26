//! Bound queued work separately from active decoders. Each result and cancellation flag
//! belongs exclusively to its originating observer job or import item.
use super::{Basis, Result, analyze_reserved, with_cancellation};
use std::{
    fs::File,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
};

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
// Completed but uncollected jobs count against their own lane only.
// No lane must wait for a consumer on another observer's event loop.
static RECORDING: AtomicUsize = AtomicUsize::new(0);
static INVENTORY: AtomicUsize = AtomicUsize::new(0);
static DETAIL: AtomicUsize = AtomicUsize::new(0);
pub(crate) struct Slot(&'static AtomicUsize);

impl Slot {
    pub(crate) fn reserve() -> Result<Self> {
        Self::claim(&ACTIVE, 2)
    }
    pub(crate) fn recording() -> Result<Self> {
        Self::claim(&RECORDING, 2)
    }
    pub(crate) fn recording_available() -> bool {
        RECORDING.load(Ordering::Acquire) < 2
    }
    pub(crate) fn inventory() -> Result<Self> {
        Self::claim(&INVENTORY, 2)
    }
    pub(crate) fn detail() -> Result<Self> {
        Self::claim(&DETAIL, 1)
    }
    fn claim(pool: &'static AtomicUsize, limit: usize) -> Result<Self> {
        pool.try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < limit).then_some(n + 1)
        })
        .map_err(|_| "reader_busy")?;
        Ok(Self(pool))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

// Only admitted workers enter this queue. Never hold an execution permit
// across a join, a second admission, or delivery of a completed result.
#[derive(Default)]
struct Queue {
    running: usize,
    next: usize,
    waiting: std::collections::VecDeque<usize>,
}
static QUEUE: std::sync::LazyLock<std::sync::Mutex<Queue>> =
    std::sync::LazyLock::new(Default::default);
static READY: std::sync::Condvar = std::sync::Condvar::new();

pub(super) struct Execution(());
impl Execution {
    pub(super) fn acquire(stop: &AtomicBool) -> Result<Self> {
        let mut q = QUEUE.lock().unwrap();
        let ticket = q.next;
        q.next = ticket.wrapping_add(1);
        q.waiting.push_back(ticket);
        loop {
            if stop.load(Ordering::Acquire) {
                q.waiting.retain(|&id| id != ticket);
                READY.notify_all();
                return Err("cancelled");
            }
            if q.running < 2 && q.waiting.front() == Some(&ticket) {
                q.waiting.pop_front();
                q.running += 1;
                READY.notify_all();
                return Ok(Self(()));
            }
            // Cancellation flags may be raised without a wake-up.
            q = READY
                .wait_timeout(q, std::time::Duration::from_millis(10))
                .unwrap()
                .0;
        }
    }
}
impl Drop for Execution {
    fn drop(&mut self) {
        QUEUE.lock().unwrap().running -= 1;
        READY.notify_all();
    }
}

pub(crate) struct ReaderJob {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Basis>>>,
    // Bound buffered, completed results as well as running subprocesses.
    _slot: Arc<Slot>,
}

impl ReaderJob {
    pub(crate) fn available() -> bool {
        ACTIVE.load(Ordering::Acquire) < 2
    }

    pub(crate) fn launch(format: &'static str, file: &File) -> Result<Self> {
        let file = file.try_clone().map_err(|_| "unavailable")?;
        Self::spawn(move |stop, slot| analyze_reserved(format, &file, stop, slot))
    }
    fn spawn(
        run: impl FnOnce(&AtomicBool, &Slot) -> Result<Basis> + Send + 'static,
    ) -> Result<Self> {
        let slot = Arc::new(Slot::reserve()?);
        let permit = slot.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let thread = thread::Builder::new()
            .name("hhh-reader".into())
            .spawn(move || with_cancellation(&stop, || run(&stop, &permit)))
            .map_err(|_| "unavailable")?;
        Ok(Self {
            cancel,
            thread: Some(thread),
            _slot: slot,
        })
    }

    pub(crate) fn ready(&self) -> bool {
        self.thread.as_ref().is_some_and(JoinHandle::is_finished)
    }

    pub(crate) fn finish(mut self) -> Result<Basis> {
        self.thread
            .take()
            .ok_or("unavailable")?
            .join()
            .map_err(|_| "unavailable")?
    }
}

impl Drop for ReaderJob {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.cancel.store(true, Ordering::Release);
            // The supervisor kills and reaps the child before releasing its slot.
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    #[test]
    fn reader_slots_are_shared_and_dropping_a_job_cancels_it() {
        // Other unit tests can admit watch workers concurrently. Exercise
        // exact global capacity in an isolated copy of the test binary.
        const MARKER: &str = "HHH_SLOT_TEST_ONLY";
        if std::env::var_os(MARKER).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "reader::jobs::tests::reader_slots_are_shared_and_dropping_a_job_cancels_it",
                ])
                .env(MARKER, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        check_execution_limit();
        let (tx, rx) = mpsc::channel();
        let hold = move |stop: &AtomicBool, _: &Slot| {
            while !stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(1));
            }
            tx.send(()).unwrap();
            Err("cancelled")
        };
        let a = ReaderJob::spawn(hold.clone()).unwrap();
        let b = ReaderJob::spawn(hold.clone()).unwrap();
        assert!(!a.ready());
        assert!(!b.ready());
        assert!(matches!(ReaderJob::spawn(hold.clone()), Err("reader_busy")));
        drop(a);
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let c = ReaderJob::spawn(|_, _| Err("limited")).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while !c.ready() && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(c.ready());
        assert!(matches!(c.finish(), Err("limited")));
        drop(b);
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ACTIVE.load(Ordering::Acquire), 0);
        // Both leases are occupied. The second child receives no explicit
        // cancellation: only the supervisor's shorter test deadline ends it.
        let held = Slot::reserve().unwrap();
        let timeout = ReaderJob::spawn(|stop, _| {
            super::super::supervise_for(stuck_child(), stop, Duration::from_millis(150))
        })
        .unwrap();
        assert!(!ReaderJob::available());
        let started = Instant::now();
        assert!(matches!(timeout.finish(), Err("limited")));
        assert!(started.elapsed() < Duration::from_secs(5));
        let recovered = Slot::reserve().unwrap();
        let file = tempfile::tempfile().unwrap();
        use std::io::Write;
        (&file)
            .write_all(b"[gd_scene format=3]\n[node name=\"Root\" type=\"Node\"]\n")
            .unwrap();
        assert!(matches!(
            analyze_reserved("tscn", &file, &AtomicBool::new(false), &recovered),
            Ok(Basis::Tscn(1))
        ));
        drop((recovered, held));
        assert_eq!(ACTIVE.load(Ordering::Acquire), 0);
    }
    fn check_execution_limit() {
        let stop = Arc::new(AtomicBool::new(false));
        let running = [
            Execution::acquire(&stop).unwrap(),
            Execution::acquire(&stop).unwrap(),
        ];
        let flag = stop.clone();
        let waiting = thread::spawn(move || Execution::acquire(&flag));
        let deadline = Instant::now() + Duration::from_secs(2);
        while QUEUE.lock().unwrap().waiting.is_empty() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        stop.store(true, Ordering::Release);
        assert!(matches!(waiting.join().unwrap(), Err("cancelled")));
        assert!(QUEUE.lock().unwrap().waiting.is_empty());
        drop(running);
        assert_eq!(QUEUE.lock().unwrap().running, 0);
    }

    #[test]
    fn supervisor_cancels_a_real_child_and_closes_its_pipe() {
        // Run this single test in a child, with no shell or external helper.
        const MARKER: &str = "HHH_TEST_READER_CHILD";
        if std::env::var_os(MARKER).is_some() {
            std::thread::sleep(Duration::from_secs(15));
            return;
        }
        let child = stuck_child();
        let start = Instant::now();
        let stop = AtomicBool::new(true);
        assert!(matches!(
            super::super::supervise(child, &stop),
            Err("cancelled")
        ));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    fn stuck_child() -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "reader::jobs::tests::supervisor_cancels_a_real_child_and_closes_its_pipe",
            ])
            .env("HHH_TEST_READER_CHILD", "1")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }
}
