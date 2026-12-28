//! A path index for local pages and exact deadline indexes for dispatch.
//! Superseding an event removes its previous deadline immediately.
use super::{Instant, Job, Path, PathBuf, Source, batch};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

type Deadline = (Instant, PathBuf);
#[derive(Default)]
struct Lane {
    local: BTreeSet<Deadline>,
    small: BTreeSet<Deadline>,
    large: BTreeSet<Deadline>,
}
#[derive(Default)]
pub(super) struct Pending {
    pub(super) jobs: BTreeMap<PathBuf, Job>,
    live: Lane,
    scans: Lane,
    // At most two jobs, including at most one large file, hold slots process-wide.
    reading: BTreeSet<Deadline>,
    // Verified results waiting for a shared commit, in the order they were
    // verified. They hold no reader slot, and a newer notice replaces them
    // like any other job.
    ready: BTreeSet<Deadline>,
    // Set once per shared commit, see let_late_files_join.
    pub(super) extended: Option<Instant>,
}

impl Pending {
    fn index(&mut self, job: &Job) -> &mut BTreeSet<Deadline> {
        if job.worker.is_some() {
            return &mut self.reading;
        }
        if job.ready.is_some() {
            return &mut self.ready;
        }
        let lane = if job.source.rescan() {
            &mut self.scans
        } else {
            &mut self.live
        };
        if matches!(job.first, Some((_, true))) {
            &mut lane.large
        } else if job.first.is_some() {
            &mut lane.small
        } else {
            &mut lane.local
        }
    }
    pub(super) fn remove(&mut self, path: &Path) -> Option<Job> {
        let job = self.jobs.remove(path)?;
        let removed = self.index(&job).remove(&(job.due, path.to_owned()));
        debug_assert!(removed);
        Some(job)
    }
    pub(super) fn insert_if_absent(&mut self, path: PathBuf, job: Job) {
        if !self.jobs.contains_key(&path) {
            if job.ready.is_some() && self.ready.is_empty() {
                self.extended = None;
            }
            self.index(&job).insert((job.due, path.clone()));
            self.jobs.insert(path, job);
        }
    }
    #[cfg(windows)]
    pub(super) fn wait_for_reader(&self, timeout: Duration) -> bool {
        if timeout.is_zero() || self.reading.is_empty() {
            return false;
        }
        super::Worker::wait(timeout, || {
            self.reading.iter().all(|(_, path)| {
                self.jobs[path]
                    .worker
                    .as_ref()
                    .is_some_and(|worker| !worker.ready())
            })
        });
        true
    }

    /// A large file commits on its own, so nobody waits for its reader.
    fn can_join(job: &Job) -> bool {
        job.source == Source::Live && !(cfg!(windows) && job.large_sample())
    }

    /// Whether verified results must be committed now. While more live files
    /// of the same burst are being read or about to be, wait for them, but
    /// never past the shared deadline or the bound on what is held.
    pub(super) fn commit_due(&self, now: Instant, grouping: bool) -> bool {
        let Some(deadline) = self.hold_ends() else {
            return false;
        };
        let held: Vec<_> = self
            .ready
            .iter()
            .filter_map(|(_, path)| self.jobs[path].ready.as_deref())
            .collect();
        let joining = || {
            self.reading
                .iter()
                .any(|(_, path)| Self::can_join(&self.jobs[path]))
                || self
                    .live
                    .small
                    .first()
                    .is_some_and(|(due, _)| *due <= now + batch::JOIN)
        };
        !grouping || deadline <= now || batch::full(&held) || !joining()
    }
    /// The deadline of the first result, or the one extension of it.
    fn hold_ends(&self) -> Option<Instant> {
        let (first, _) = self.ready.first()?;
        Some(self.extended.map_or(*first, |end| end.max(*first)))
    }
    /// One slow call of the system can stop the observer far past the
    /// deadline. Live files whose turn came before it were never started, and
    /// finished readers were not collected. Without them the commit would
    /// block the observer once more, and they could be overwritten meanwhile.
    /// Let them join, once and briefly. A burst that only waits for a free
    /// reader is no such stall: the verified files must not wait longer.
    pub(super) fn let_late_files_join(&mut self, now: Instant) -> bool {
        let Some(&(end, _)) = self.ready.first() else {
            return false;
        };
        if self.extended.is_some() || end + batch::STALL > now {
            return false;
        }
        let kept_from_turn = self.live.small.first().is_some_and(|(due, _)| *due <= end);
        let finished = || {
            self.reading.iter().any(|(_, path)| {
                let job = &self.jobs[path];
                Self::can_join(job) && job.worker.as_ref().is_some_and(|w| w.ready())
            })
        };
        if !kept_from_turn && !finished() {
            return false;
        }
        self.extended = Some(now + batch::STALL / 2);
        !self.commit_due(now, true)
    }
    /// Every verified result, oldest first, or only the oldest.
    pub(super) fn take_ready(&mut self, all: bool) -> Vec<(PathBuf, Job)> {
        let limit = if all { usize::MAX } else { 1 };
        let paths: Vec<_> = self.ready.iter().take(limit).map(|x| x.1.clone()).collect();
        paths
            .into_iter()
            .filter_map(|path| self.remove(&path).map(|job| (path, job)))
            .collect()
    }
    /// The files with a verified result, in the order they were verified.
    #[cfg(windows)]
    pub(super) fn held(&self) -> Vec<PathBuf> {
        self.ready.iter().map(|(_, path)| path.clone()).collect()
    }
    #[cfg(windows)]
    pub(super) fn holds_any(&self) -> bool {
        !self.ready.is_empty()
    }
    #[cfg(windows)]
    pub(super) fn linked_deadline(&self) -> Option<Instant> {
        let reader = self.live.small.first().and_then(|(due, path)| {
            let job = &self.jobs[path];
            (job.claimed && (job.replace.is_some() || Self::direct(job, path))).then_some(*due)
        });
        reader
            .into_iter()
            .chain(self.claimed_metadata().map(|item| item.0))
            .min()
    }
    #[cfg(windows)]
    pub(super) fn claimed_metadata(&self) -> Option<(Instant, &Path)> {
        self.live.local.iter().take(16).find_map(|(due, path)| {
            let job = &self.jobs[path];
            (job.claimed && job.replaced() && job.replace.is_some())
                .then_some((*due, path.as_path()))
        })
    }
    #[cfg(windows)]
    fn direct(job: &Job, path: &Path) -> bool {
        job.early == Some(super::Early::Version)
            && job.replace.is_none()
            && super::Tracker::direct_reader(job, path)
    }
    #[cfg(windows)]
    pub(super) fn direct_due(&self, now: Instant) -> bool {
        self.live.small.first().is_some_and(|(due, path)| {
            let job = &self.jobs[path];
            *due <= now && job.claimed && Self::direct(job, path)
        })
    }
    #[cfg(windows)]
    pub(super) fn another_replacement(&self, now: Instant, group: &[batch::Held]) -> bool {
        if !self
            .live
            .small
            .first()
            .is_some_and(|(due, path)| *due <= now && self.jobs[path].replace.is_some())
        {
            return false;
        }
        self.room_with_group(group)
    }
    #[cfg(windows)]
    pub(super) fn room_with_group(&self, group: &[batch::Held]) -> bool {
        let held: Vec<_> = self
            .ready
            .iter()
            .filter_map(|(_, path)| self.jobs[path].ready.as_deref())
            .collect();
        !batch::full_with_group(&held, group)
    }
    #[cfg(windows)]
    pub(super) fn being_read(&self) -> Vec<PathBuf> {
        self.reading.iter().map(|(_, path)| path.clone()).collect()
    }
    #[cfg(windows)]
    pub(super) fn sealed(&self, path: &Path) -> Option<&super::seal::Seal> {
        self.jobs.get(path)?.ready.as_ref()?.write.seal.as_ref()
    }
    /// Live files whose first look is due by `until` and still needs a claim.
    pub(super) fn unclaimed(&self, until: Instant) -> impl Iterator<Item = (&Path, i64)> {
        self.live
            .local
            .iter()
            .take_while(move |(due, _)| *due <= until)
            .filter_map(|(_, path)| {
                let job = &self.jobs[path];
                job.intent
                    .filter(|_| !job.claimed)
                    .map(|seq| (path.as_path(), seq))
            })
    }

    /// Whether a large live file that is due lets small ones go first. Never
    /// past the time an ordinary sample would have let it start, and no
    /// other large file may take its turn meanwhile.
    #[cfg(windows)]
    fn small_files_first(&self, now: Instant) -> bool {
        let due = |lane: &BTreeSet<Deadline>| lane.first().is_some_and(|(due, _)| *due <= now);
        due(&self.live.large)
            && due(&self.live.small)
            && super::hashing::Permit::available(false)
            && self.live.large.first().is_some_and(|(_, path)| {
                now < self.jobs[path].latest_notice + super::QUIET + super::VERIFY
            })
    }
    #[cfg(not(windows))]
    fn small_files_first(&self, _: Instant) -> bool {
        false
    }

    // Returns the next wake-up and, if due, the runnable path. Each lane
    // contributes only its first deadline even when all child slots are busy.
    pub(super) fn next<'a>(
        &'a self,
        now: Instant,
        scan_first: bool,
        scan_due: Instant,
    ) -> (Instant, Option<&'a Path>) {
        let mut wake = scan_due;
        if let Some(end) = self.hold_ends() {
            wake = wake.min(if self.commit_due(now, true) { now } else { end });
        }
        let mut best = None;
        let mut consider = |item: &'a Deadline, waiting: bool, scan: bool| {
            wake = wake.min(item.0);
            if item.0 <= now {
                let key = (waiting, scan != scan_first, item.0, item.1.as_path());
                if best.is_none_or(|other| key < other) {
                    best = Some(key);
                }
            }
        };
        let mut polling = false;
        for item in &self.reading {
            let job = &self.jobs[&item.1];
            if job.worker.as_ref().is_some_and(|task| task.ready()) {
                consider(item, false, job.source.rescan());
            } else {
                polling = true;
            }
        }
        let held = self.small_files_first(now);
        for (scan, lane) in [(false, &self.live), (true, &self.scans)] {
            if let Some(item) = lane.local.first() {
                consider(item, true, scan);
            }
            if let Some(item) = lane.large.first()
                && !held
            {
                if super::hashing::Permit::available(true) {
                    consider(item, true, scan);
                } else {
                    polling = true;
                }
            }
            if let Some(item) = lane.small.first() {
                if super::hashing::Permit::available(false) {
                    consider(item, true, scan);
                } else {
                    polling = true;
                }
            }
        }
        if polling {
            wake = wake.min(now + Duration::from_millis(5));
        }
        (wake, best.map(|key| key.3))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::{BURST, INTERVAL, Source, Tracker};
    #[cfg(windows)]
    use crate::watch::{QUIET, VERIFY};
    use std::fs;

    fn job(source: Source, due: Instant) -> Job {
        Job {
            sample: None,
            detailed_change: false,
            received: None,
            #[cfg(windows)]
            move_from: None,
            #[cfg(windows)]
            replace: None,
            #[cfg(windows)]
            admission: None,
            #[cfg(windows)]
            latest_notice: Instant::now(),
            #[cfg(debug_assertions)]
            progress: Default::default(),
            #[cfg(any(windows, target_os = "macos"))]
            queued: Instant::now(),
            #[cfg(any(windows, target_os = "macos"))]
            early: None,
            #[cfg(any(windows, target_os = "macos"))]
            interrupted: None,
            first: None,
            worker: None,
            ready: None,
            due,
            claimed: false,
            claimed_ahead: false,
            retry: 0,
            source,

            intent: None,
        }
    }
    #[test]
    fn deadlines_retire_on_replacement_and_fairness_overrides_live_priority() {
        let mut pending = Pending::default();
        let now = Instant::now();
        let live = PathBuf::from("live.docx");
        for index in 0..8192 {
            let due = now + Duration::from_millis(index);
            pending.insert_if_absent(
                format!("{index:05}.docx").into(),
                job(Source::Periodic, due),
            );
        }
        pending.insert_if_absent(live.clone(), job(Source::Live, now));
        assert_eq!(
            pending.next(now, false, now + INTERVAL).1,
            Some(live.as_path())
        );
        assert_eq!(
            pending.next(now, true, now + INTERVAL).1,
            Some(Path::new("00000.docx"))
        );
        pending.remove(Path::new("00000.docx")).unwrap();
        for index in 1..=1024 {
            let mut task = pending.remove(&live).unwrap();
            task.due = now + Duration::from_millis(index);
            pending.insert_if_absent(live.clone(), task);
        }
        assert_eq!(pending.live.local.len(), 1);
        assert_eq!(pending.scans.local.len(), 8191);
        assert_eq!(
            pending.next(now, false, now + INTERVAL),
            (now + Duration::from_millis(1), None)
        );
    }

    /// Another test can hold the reader slots, so ask until one is free.
    #[cfg(windows)]
    #[test]
    fn small_live_files_go_before_a_large_one_but_not_for_long() {
        let tmp = tempfile::tempdir().unwrap();
        let (t, file) = tracked(&tmp);
        let now = Instant::now();
        let (small, large) = (Path::new("b.tscn"), Path::new("a.blend"));
        let ordinary = QUIET + VERIFY;
        // The bound counts from the notice. A file that already waited for
        // an ordinary sample is not held again, however recently it was due.
        for (age, late, expected) in [
            (ordinary - VERIFY / 2, VERIFY / 2, small),
            (ordinary, VERIFY, large),
            (ordinary, Duration::from_millis(1), large),
        ] {
            let mut pending = Pending::default();
            // A large file found by a scan must not use the held one's turn.
            for (path, source, due, big) in [
                (large, Source::Live, now - late, true),
                (
                    Path::new("scan.blend"),
                    Source::Periodic,
                    now - VERIFY,
                    true,
                ),
                (small, Source::Live, now, false),
            ] {
                let mut job = job(source, due);
                job.latest_notice = now - age;
                job.first = Some((t.scope.open(&file).unwrap().into_stamp(), big));
                pending.insert_if_absent(path.to_owned(), job);
            }
            if expected == small {
                assert_ne!(
                    pending.next(now, true, now + INTERVAL).1,
                    Some(Path::new("scan.blend"))
                );
            }
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                assert!(Instant::now() < end, "{expected:?}");
                match pending.next(now, false, now + INTERVAL).1 {
                    Some(path) if path == expected => break,
                    Some(path) => assert_eq!(path, small, "a large file went first"),
                    None => {}
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn only_a_periodic_check_can_skip_verified_stamps_and_yield_to_live() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("root");
        fs::create_dir(&root).unwrap();
        let file = root.join("a.tscn");
        fs::write(
            &file,
            "[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
        )
        .unwrap();
        let mut tracker = Tracker::with_key(&root, &tmp.path().join("db"), &[], [12; 32]).unwrap();
        tracker.queue(file.clone(), Source::Live, None);
        assert_eq!(tracker.pending.jobs[&file].source, Source::Recovery);
        tracker.reconcile().unwrap();
        assert_eq!(
            tracker.rows().unwrap()[0]["record"]["observation"]["source"],
            "rescan"
        );
        tracker.scan(Source::Periodic, None).unwrap();
        assert_eq!(tracker.pending(), 0);
        tracker.scan(Source::Recovery, None).unwrap();
        assert_eq!(tracker.pending(), 1);
        tracker.reconcile().unwrap();
        fs::write(
            &file,
            "[gd_scene format=3]\n[node name=\"Longer\" type=\"Node\"]\n",
        )
        .unwrap();
        tracker.scan(Source::Periodic, Some(&file)).unwrap();
        assert_eq!(tracker.pending(), 0);
        tracker.scan(Source::Periodic, None).unwrap();
        assert_eq!(tracker.pending.jobs[&file].source, Source::Periodic);
        tracker.queue(file.clone(), Source::Live, None);
        let due = tracker.pending.jobs[&file].due;
        tracker.scan(Source::Periodic, None).unwrap();
        assert_eq!(tracker.pending.jobs[&file].due, due);
        assert_eq!(tracker.pending.jobs[&file].source, Source::Live);
        tracker.reconcile().unwrap();
        let rows = tracker.rows().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["record"]["observation"]["source"], "local_snapshot");
    }

    fn tracked(tmp: &tempfile::TempDir) -> (Tracker, PathBuf) {
        let root = tmp.path().canonicalize().unwrap().join("root");
        fs::create_dir(&root).unwrap();
        let file = root.join("a.tscn");
        fs::write(
            &file,
            "[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
        )
        .unwrap();
        let mut tracker = Tracker::with_key(&root, &tmp.path().join("db"), &[], [13; 32]).unwrap();
        tracker.reconcile().unwrap();
        assert_eq!(tracker.pending(), 0);
        // The first inventory is a recheck: no instant to place on screen.
        let baseline = tracker.take_saved().unwrap();
        assert_eq!((baseline.source, baseline.received), ("rescan", None));
        (tracker, file)
    }

    fn notice(t: &mut Tracker, path: &Path, at: Instant) -> i64 {
        use notify::event::{DataChange, EventKind, ModifyKind};
        let seq = t.store.admit_intent(t.epoch, "a.tscn").unwrap();
        let kind = EventKind::Modify(ModifyKind::Data(DataChange::Content));
        t.schedule(path.to_owned(), Source::Live, Some(seq), Some((at, kind)));
        seq
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_merged_hint_is_current_even_when_the_marker_stays_earlier() {
        use crate::watch::SaveStage;
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, file) = tracked(&tmp);
        let first = Instant::now();
        notice(&mut t, &file, first);
        // This is a post-admission burst. A FULL SQLite transaction can
        // take longer than 10ms. The separate backlog test below covers
        // the opposite ordering and must not inherit the earlier marker.
        #[cfg(windows)]
        let admitted = t.pending.jobs[&file].queued;
        #[cfg(not(windows))]
        let admitted = first;
        let boundary = admitted + Duration::from_millis(10);
        assert_eq!(t.save_stage(&file, boundary), SaveStage::NoCurrentHint);
        notice(&mut t, &file, boundary);
        assert_eq!(t.pending.jobs[&file].received, Some(first));
        assert_eq!(t.save_stage(&file, boundary), SaveStage::Waiting);
    }

    #[cfg(windows)]
    #[test]
    fn a_backlog_cannot_date_a_rewrite_from_the_first_notification() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, file) = tracked(&tmp);
        // Both notifications predate the first metadata lookup. Both opens
        // therefore see B, even though the earlier notice was for A.
        let first = Instant::now() - Duration::from_millis(200);
        let rewrite = first + Duration::from_millis(100);
        fs::write(
            &file,
            b"[gd_scene format=3]\n[node name=\"B\" type=\"Node\"]\n",
        )
        .unwrap();
        notice(&mut t, &file, first);
        let seq = notice(&mut t, &file, rewrite);
        let job = &t.pending.jobs[&file];
        assert_eq!((job.received, job.intent), (Some(rewrite), Some(seq)));
    }

    #[test]
    fn one_burst_keeps_its_first_notice_and_a_rewrite_after_sampling_does_not() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, file) = tracked(&tmp);
        let first = Instant::now();
        let at = |ms| first + Duration::from_millis(ms);
        notice(&mut t, &file, first);
        let seq = notice(&mut t, &file, at(300));
        let job = &t.pending.jobs[&file];
        assert_eq!((job.received, job.intent), (Some(first), Some(seq)));

        // The first sample ends the burst: a later notice is a new save.
        let mut job = t.pending.remove(&file).unwrap();
        job.first = Some((t.scope.open(&file).unwrap().into_stamp(), false));
        t.pending.insert_if_absent(file.clone(), job);
        notice(&mut t, &file, at(900));
        assert_eq!(t.pending.jobs[&file].received, Some(at(900)));

        // So does a failed sample that is waiting to retry.
        t.pending.jobs.get_mut(&file).unwrap().retry = 1;
        notice(&mut t, &file, at(1000));
        assert_eq!(t.pending.jobs[&file].received, Some(at(1000)));

        // A file written without pause cannot keep an old instant forever.
        notice(&mut t, &file, at(1000) + BURST);
        assert_eq!(t.pending.jobs[&file].received, Some(at(1000)));
        notice(&mut t, &file, at(1001) + BURST);
        assert_eq!(t.pending.jobs[&file].received, Some(at(1001) + BURST));
    }

    #[test]
    fn rechecks_carry_no_instant_and_a_lost_notice_clears_every_one() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, file) = tracked(&tmp);
        t.queue(file.clone(), Source::Periodic, None);
        assert_eq!(t.pending.jobs[&file].received, None);
        // A live notice supersedes an ordinary periodic check.
        notice(&mut t, &file, Instant::now());
        assert!(t.pending.jobs[&file].received.is_some());

        // A late startup notice for a file the inventory still owns.
        t.pending.remove(&file).unwrap();
        let stamp = t.scope.open(&file).unwrap().into_stamp();
        t.recovery.insert(file.clone(), (Instant::now(), stamp));
        t.queue(file.clone(), Source::Recovery, None);
        notice(&mut t, &file, Instant::now());
        let job = &t.pending.jobs[&file];
        assert_eq!((job.source, job.received), (Source::Recovery, None));

        // After a lost notice nothing earlier can date a save.
        t.recovery.clear();
        t.pending.remove(&file).unwrap();
        notice(&mut t, &file, Instant::now());
        assert!(t.pending.jobs[&file].received.is_some());
        t.lost.store(true, std::sync::atomic::Ordering::Release);
        t.drain(None).unwrap();
        assert!(t.pending.jobs.values().all(|job| job.received.is_none()));
        t.reconcile().unwrap();
        assert_eq!(t.take_saved(), None, "same bytes commit no version");
    }

    #[test]
    fn late_result_never_replaces_new_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, file) = tracked(&tmp);
        // Supply the notices ourselves so delivery timing cannot decide the race.
        t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
        let scene =
            |name: &str| format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n");
        fs::write(&file, scene("X")).unwrap();
        notice(&mut t, &file, Instant::now());
        let mut job = t.pending.remove(&file).unwrap();
        t.claim(&file, &mut job).unwrap();
        assert_eq!(t.observe(&file, &mut job), Err("checking"));
        let deadline = Instant::now() + Duration::from_secs(10);
        for _ in 0..2 {
            // Other parallel tests can occupy both process-wide reader slots.
            // A busy result can mean admission is pending as well as work in flight.
            let worker = loop {
                assert_eq!(t.observe(&file, &mut job), Err("reader_busy"));
                if let Some(worker) = job.worker.as_ref() {
                    break worker;
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            };
            while !worker.ready() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        }
        // Hold the completed result until an equal-length save is queued.
        let crate::watch::Phase::Verified(opened, write) =
            job.worker.as_mut().unwrap().take().unwrap()
        else {
            panic!("verification did not finish")
        };
        fs::write(&file, scene("Y")).unwrap();
        let at = Instant::now();
        let next = notice(&mut t, &file, at);
        t.finish(&file, &mut job, opened, write).unwrap();
        assert_eq!(t.pending.jobs[&file].intent, Some(next));
        assert_eq!(t.rows().unwrap().len(), 1);
        assert!(t.take_saved().is_none());
        drop(job);
        while t.pending() > 0 {
            assert!(Instant::now() < deadline);
            t.tick(Duration::from_millis(20)).unwrap();
        }
        let saved = t.take_saved().unwrap();
        assert_eq!((saved.generation, saved.received), (Some(next), Some(at)));
        assert!(t.take_saved().is_none());
        let rows = t.rows().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["previous"], rows[0]["id"]);
        assert_eq!(
            t.store.head("a.tscn").unwrap().unwrap().hash,
            crate::export::digest(&fs::File::open(file).unwrap()).unwrap()
        );
    }

    #[test]
    fn a_commit_reports_its_generation_and_only_a_live_one_its_instant() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut t, file) = tracked(&tmp);
        let write = |text: &str| {
            fs::write(
                &file,
                format!("[gd_scene format=3]\n[node name=\"{text}\" type=\"Node\"]\n"),
            )
            .unwrap()
        };
        // The watcher can timestamp this very write before fs::write
        // returns. Bound both real and injected notices by the operation.
        let started = Instant::now();
        write("Live");
        notice(&mut t, &file, Instant::now());
        while t.pending() > 0 {
            t.tick(Duration::from_millis(20)).unwrap();
        }
        let saved = t.take_saved().unwrap();
        let committed = Instant::now();
        assert_eq!(Some(saved.row), t.last_insert);
        assert_eq!(saved.source, "local_snapshot");
        // The OS notice for the same write may arrive first or start the next
        // generation; either way the instant precedes the commit.
        let received = saved.received.unwrap();
        assert!(started <= received && received <= committed);
        assert!(saved.generation.is_some());
        assert_eq!(t.take_saved(), None);

        // A recheck commits a version with no instant to place on screen.
        t.pending.remove(&file);
        write("Rescan");
        // Hide the OS notice so only the recheck finds this write.
        t.ignore_before = Some(Instant::now() + Duration::from_secs(60));
        t.reconcile().unwrap();
        let saved = t.take_saved().unwrap();
        assert_eq!((saved.source, saved.received), ("rescan", None));
        assert_eq!(
            t.rows().unwrap().last().unwrap()["record"]["observation"]["source"],
            "rescan"
        );
    }

    #[test]
    fn periodic_pages_yield_and_cannot_overwrite_a_later_live_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("root");
        fs::create_dir(&root).unwrap();
        let db = tmp.path().join("history");
        for i in 0..132 {
            fs::write(
                root.join(format!("{i}.tscn")),
                "[gd_scene format=3]\n[node name=\"a\" type=\"Node\"]\n",
            )
            .unwrap();
        }
        let mut t = Tracker::with_key(&root, &db, &[], [10; 32]).unwrap();
        t.reconcile().unwrap();
        assert_eq!(t.rows().unwrap().len(), 132);
        t.scan(Source::Periodic, None).unwrap();
        assert!(t.periodic.is_some());
        t.close_checkpoint().unwrap();
        assert!(t.store.queue_status().unwrap().dirty);
        let path = root.join("3.tscn");
        fs::write(
            &path,
            "[gd_scene format=3]\n[node name=\"live\" type=\"Node\"]\n",
        )
        .unwrap();
        let seq = t.store.admit_intent(t.epoch, "3.tscn").unwrap();
        t.queue(path.clone(), Source::Live, Some(seq));
        while t.periodic.is_some() {
            t.advance_inventory(None).unwrap()
        }
        assert_eq!(t.pending(), 1);
        assert_eq!(t.pending.jobs[&path].intent, Some(seq));
        assert_eq!(t.pending.jobs[&path].source, Source::Live);
        t.reconcile().unwrap();
        assert_eq!(
            t.rows().unwrap()[132]["record"]["observation"]["source"],
            "local_snapshot"
        );
        assert!(!t.store.queue_status().unwrap().dirty);
    }
}
