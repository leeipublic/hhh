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
static BIG: AtomicBool = AtomicBool::new(false);

pub(crate) struct Permit {
    slot: Slot,
    big: bool,
}
impl Permit {
    pub(crate) fn reserve(big: bool) -> Result<Arc<Self>> {
        let slot = Slot::reserve()?;
        if big {
            BIG.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| "reader_busy")?;
        }
        Ok(Arc::new(Self { slot, big }))
    }
    pub(super) fn available(big: bool) -> bool {
        reader::ReaderJob::available() && (!big || !BIG.load(Ordering::Acquire))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        if self.big {
            BIG.store(false, Ordering::Release);
        }
    }
}

pub(crate) struct Task<T> {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<T>>>,
    permit: Arc<Permit>,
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
            permit,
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
    Verified(Opened, Write),
}
pub(super) type Worker = Task<Phase>;
impl Worker {
    pub(super) fn start(path: PathBuf, opened: Opened, large: bool) -> Result<Self> {
        Self::launch(Permit::reserve(large)?, move |stop, _| {
            let version = Version::inspect(&path, &opened.file).map_err(|e| match e {
                "damaged" | "limited" | "mismatch" => e,
                _ => "unreadable",
            })?;
            let hash = crate::export::digest_until(&opened.file, || stop.load(Ordering::Acquire))?;
            Ok(Phase::Initial(Candidate {
                opened,
                hash,
                version,
            }))
        })
    }
    pub(super) fn verify(
        &mut self,
        opened: Opened,
        build: impl FnOnce(&Opened, &AtomicBool, &Slot) -> Result<Write> + Send + 'static,
    ) -> Result<()> {
        *self = Self::launch(self.permit.clone(), move |stop, slot| {
            let write = build(&opened, stop, slot)?;
            let hash = crate::export::digest_until(&opened.file, || stop.load(Ordering::Acquire))?;
            if hash != write.hash {
                return Err("unstable");
            }
            Ok(Phase::Verified(opened, write))
        })?;
        Err("reader_busy")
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
