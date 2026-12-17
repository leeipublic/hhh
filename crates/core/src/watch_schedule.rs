//! A path index for local pages and exact deadline indexes for dispatch.
//! Superseding an event removes its previous deadline immediately.
use super::{Instant, Job, Path, PathBuf};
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
}

impl Pending {
    fn index(&mut self, job: &Job) -> &mut BTreeSet<Deadline> {
        if job.worker.is_some() {
            return &mut self.reading;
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
            self.index(&job).insert((job.due, path.clone()));
            self.jobs.insert(path, job);
        }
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
        for (scan, lane) in [(false, &self.live), (true, &self.scans)] {
            if let Some(item) = lane.local.first() {
                consider(item, true, scan);
            }
            if let Some(item) = lane.large.first() {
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
    use crate::watch::{INTERVAL, Source, Tracker};
    use std::fs;

    fn job(source: Source, due: Instant) -> Job {
        Job {
            sample: None,
            detailed_change: false,
            #[cfg(windows)]
            move_from: None,
            #[cfg(debug_assertions)]
            progress: Default::default(),
            #[cfg(target_os = "macos")]
            queued: Instant::now(),
            #[cfg(target_os = "macos")]
            early: false,
            first: None,
            worker: None,
            due,
            claimed: false,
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
