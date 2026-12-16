//! Opt-in local QA. Never accepts a source directory or opens the OS vault.
use hhh_core::{scope::Scope, store::Store, watch::Tracker};
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires a disposable local volume with space for 100k empty files"]
fn enumeration_scale() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let mut count = 0;
    for limit in [100, 1000, 10000, 100000] {
        while count < limit {
            let folder = root.join((count / 1000).to_string());
            if count % 1000 == 0 {
                fs::create_dir(&folder).unwrap();
            }
            let ext = if count % 100 == 0 { "tscn" } else { "ignored" };
            fs::write(folder.join(format!("{count}.{ext}")), []).unwrap();
            count += 1;
        }
        let start = Instant::now();
        let candidates = scope.files().unwrap().len();
        eprintln!(
            "total={limit} candidates={candidates} enumeration_ms={}",
            start.elapsed().as_millis()
        );
        assert_eq!(candidates, limit / 100);
    }
}

#[cfg(target_os = "macos")]
fn resources() -> (Option<i64>, Option<i32>) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let mut files = [std::mem::MaybeUninit::<libc::proc_fdinfo>::uninit(); 1024];
    let size = std::mem::size_of_val(&files) as i32;
    // SAFETY: both output buffers have the declared size. Only a successful
    // getrusage initializes usage; no descriptor data is ever read or logged.
    unsafe {
        let peak = (libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) == 0)
            .then(|| usage.assume_init().ru_maxrss);
        let bytes = libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDLISTFDS,
            0,
            files.as_mut_ptr().cast(),
            size,
        );
        (
            peak,
            (bytes > 0 && bytes < size).then_some(bytes / libc::PROC_PIDLISTFD_SIZE),
        )
    }
}

#[cfg(not(target_os = "macos"))]
fn resources() -> (Option<i64>, Option<i32>) {
    let count = fs::read_dir("/proc/self/fd")
        .ok()
        .map(|entries| entries.count() as i32);
    (None, count)
}

struct Monitor<'a> {
    db: &'a Path,
    start: Instant,
    disconnected: Arc<AtomicBool>,
}
impl Monitor<'_> {
    fn check(&self) {
        assert!(
            !self.disconnected.load(Ordering::Relaxed),
            "monitor_stopped"
        )
    }
    fn sample(&self, phase: &str, versions: usize, max: Duration, pending: usize) {
        self.check();
        let (peak, fds) = resources();
        let wal = match fs::metadata(self.db.with_extension("sqlite-wal")) {
            Ok(info) => info.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(_) => panic!("wal_stat"),
        };
        // No paths, observed bytes, fingerprints, keys or process names.
        eprintln!(
            "HHH_SOAK {}",
            serde_json::json!({
                "elapsedMs":self.start.elapsed().as_millis(),"phase":phase,"versions":versions,
                "maxLatencyMs":max.as_millis(),"pending":pending,
                "dbBytes":fs::metadata(self.db).unwrap().len(),"walBytes":wal,
                "hostHighWaterBytes":peak,"hostOpenFds":fds,
            })
        );
    }
}

fn drain(tracker: &mut Tracker, monitor: &Monitor) {
    let drain = Instant::now();
    while drain.elapsed() < Duration::from_secs(2) || tracker.pending() > 0 {
        monitor.check();
        assert!(drain.elapsed() < Duration::from_secs(30), "drain_timeout");
        tracker.tick(Duration::from_millis(100)).unwrap();
        assert!(tracker.last_insert.take().is_none(), "trailing_duplicate");
    }
    assert!(tracker.issues().is_empty(), "tracker_issues");
}

#[test]
#[ignore = "HHH_SOAK_SECONDS=604800 for seven days, otherwise short smoke test"]
fn sustained_watch() {
    let seconds = std::env::var("HHH_SOAK_SECONDS")
        .map(|s| s.parse::<u64>().expect("seconds"))
        .unwrap_or(7);
    assert!((7..=604800).contains(&seconds));
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("test.sqlite");
    let key = [42; 32];
    let mut tracker = Tracker::with_key(&root, &db, &[], key).unwrap();
    let reader = Store::open(&db, &root, key).unwrap();
    let start = Instant::now();
    let disconnected = Arc::new(AtomicBool::new(false));
    if std::env::var_os("HHH_SOAK_MONITORED").is_some() {
        let signal = disconnected.clone();
        std::thread::spawn(move || {
            use std::io::Read;
            let _ = std::io::stdin().read(&mut [0]);
            signal.store(true, Ordering::Relaxed);
        });
    }
    let monitor = Monitor {
        db: &db,
        start,
        disconnected,
    };
    let mut count = 0;
    let mut latest = None;
    let mut report = start;
    let cadence = Duration::from_secs(if seconds < 60 { 3 } else { 60 });
    let expected = seconds.div_ceil(cadence.as_secs()) as usize;
    let mut next = start;
    let mut pending = None;
    let mut longest = Duration::ZERO;
    while start.elapsed() < Duration::from_secs(seconds) || pending.is_some() {
        monitor.check();
        if Instant::now() >= next
            && pending.is_none()
            && start.elapsed() < Duration::from_secs(seconds)
        {
            let body = format!("[gd_scene format=3]\n[node name=\"v{count}\" type=\"Node\"]\n");
            let sent = Instant::now();
            fs::write(root.join("single.tscn"), &body).unwrap();
            pending = Some((sent, body));
            next += cadence;
            report = sent;
        }
        if Instant::now() >= report {
            let busy = pending.is_some();
            monitor.sample(
                if busy { "analysis" } else { "idle" },
                count,
                longest,
                tracker.pending(),
            );
            report =
                Instant::now() + Duration::from_secs(if busy || seconds < 60 { 1 } else { 10 });
        }
        tracker.tick(Duration::from_millis(100)).unwrap();
        if let Some((sent, _)) = pending.as_ref() {
            assert!(
                sent.elapsed() < Duration::from_secs(30),
                "stable_state_missed"
            );
        }
        if let Some(id) = tracker.last_insert.take() {
            let (sent, body) = pending.take().expect("unexpected_duplicate");
            let elapsed = sent.elapsed();
            longest = longest.max(elapsed);
            let head = reader.head("single.tscn").unwrap().unwrap();
            assert_eq!(head.id, id);
            assert!(
                latest.as_ref().is_none_or(|(prev, _)| *prev < id),
                "non_monotonic_id"
            );
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(&body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            assert!(head.hash == digest, "wrong_hash");
            latest = Some((id, head.hash));
            count += 1;
            report = Instant::now();
        }
    }
    monitor.sample("drain", count, longest, tracker.pending());
    drain(&mut tracker, &monitor);
    assert_eq!(count, expected, "missed_writes");
    drop(tracker);
    drop(reader);

    // Reopen from disk with the same test-only key and rescan the unchanged
    // file. Verify SQLite structure, authenticated rows and the recovered head.
    let mut restored = Tracker::with_key(&root, &db, &[], key).unwrap();
    monitor.sample("recovery", count, longest, restored.pending());
    drain(&mut restored, &monitor);
    let reader = Store::open(&db, &root, key).unwrap();
    let head = reader.head("single.tscn").unwrap().unwrap();
    assert!(Some((head.id, head.hash)) == latest, "wrong_head");
    let rows = reader.rows().unwrap();
    assert_eq!(rows.len(), count, "wrong_count");
    assert_eq!(rows.last().unwrap()["id"], head.id);
    let check =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let result: String = check
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert!(result == "ok", "integrity_check");
    monitor.sample("recovered", count, longest, restored.pending());
    eprintln!("versions={count}/{expected} max_ms={}", longest.as_millis());
}
