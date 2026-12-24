//! Real Windows and macOS notifications. Only the ignored checks impose a save deadline.
//! Run each with --ignored --nocapture --test-threads=1 on a local volume.
#![cfg(any(windows, target_os = "macos"))]

#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;

use hhh_core::{
    store::Store,
    watch::{Saved, Tracker},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [92; 32];
const NAME: &str = "draft.docx";

struct Trial {
    root: PathBuf,
    db: PathBuf,
    doc: [Vec<u8>; 3],
    _temp: tempfile::TempDir,
}
impl Trial {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("selected");
        fs::create_dir(&root).unwrap();
        // Generate outside the grant, so no ZIP encoder writes enter the
        // measured event stream. Never replace the watched inode.
        let doc = ["가", "가나", "가나다"].map(|text| {
            let input = base.join("fixture.docx");
            fixture::write_docx(&input, text, "test");
            fs::read(input).unwrap()
        });
        Self {
            root,
            db: base.join("history"),
            doc,
            _temp: temp,
        }
    }
    fn start(&self) -> Live {
        Live {
            tracker: Tracker::with_key(&self.root, &self.db, &[], KEY).unwrap(),
            saved: None,
        }
    }
    fn store(&self) -> Store {
        Store::open(&self.db, &self.root, KEY).unwrap()
    }
    fn write(&self, bytes: &[u8]) {
        fs::write(self.root.join(NAME), bytes).unwrap()
    }
    fn hash(&self, i: usize) -> String {
        Sha256::digest(&self.doc[i])
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
    fn matches(&self, store: &Store, i: usize) -> bool {
        let hash = self.hash(i);
        store
            .head(NAME)
            .unwrap()
            .is_some_and(|h| h.id == i as i64 + 1 && h.hash == hash)
    }
}
/// The tracker as the desktop and the CLI drive it: every call may commit a
/// whole burst and returns all of it.
struct Live {
    tracker: Tracker,
    saved: Option<Saved>,
}
impl std::ops::Deref for Live {
    type Target = Tracker;
    fn deref(&self) -> &Tracker {
        &self.tracker
    }
}
impl std::ops::DerefMut for Live {
    fn deref_mut(&mut self) -> &mut Tracker {
        &mut self.tracker
    }
}
impl Live {
    fn tick(&mut self, wait: Duration) -> Result<(), &'static str> {
        if let Some(last) = self.tracker.tick_batch(wait)?.pop() {
            self.saved = Some(last);
        }
        Ok(())
    }
    fn take_saved(&mut self) -> Option<Saved> {
        self.saved.take()
    }
}
fn pump(t: &mut Live, limit: Instant) -> bool {
    let mut seen = false;
    while Instant::now() < limit {
        t.tick(
            limit
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(10)),
        )
        .unwrap();
        seen |= t.pending() > 0;
    }
    seen
}
fn finish(t: &mut Live) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = false;
    while !seen || t.pending() > 0 {
        assert!(
            Instant::now() < deadline,
            "notification or completion missing"
        );
        t.tick(Duration::from_millis(20)).unwrap();
        seen |= t.pending() > 0;
    }
    assert!(t.issues().is_empty());
}

fn paced(ms: u64) {
    let trial = Trial::new();
    let mut live = trial.start();
    let store = trial.store();
    // Isolate the steady-state 500 ms target from startup coalescing.
    // The 1 s test and the separate multi-format replay include cold starts.
    if ms == 500 {
        pump(&mut live, Instant::now() + Duration::from_millis(600));
    }
    let mut matched = [false; 3];
    let mut elapsed = vec![];
    for (i, bytes) in trial.doc.iter().enumerate() {
        let start = Instant::now();
        trial.write(bytes);
        if i < 2 {
            pump(&mut live, start + Duration::from_millis(ms));
            elapsed.push(start.elapsed().as_millis());
        } else {
            finish(&mut live);
        }
        matched[i] = trial.matches(&store, i);
        // Each committed state is its own generation, first noticed after
        // its own write began: no earlier save lends it an instant.
        let saved = live.take_saved();
        if matched[i] {
            assert!(
                saved.is_some_and(|s| s.source == "local_snapshot"
                    && s.received
                        .is_some_and(|at| start <= at && at <= Instant::now())),
                "state={i} {saved:?}"
            );
        }
        #[cfg(debug_assertions)]
        {
            if let Some(t) = live.take_save_timing() {
                eprintln!(
                    "state={i} elapsed_ms(callback,first,stable,analyzed,committed)={:?}",
                    [t.received, t.observed, t.stable, t.analyzed, t.committed]
                        .map(|at| at.saturating_duration_since(start).as_millis())
                );
            } else {
                eprintln!(
                    "state={i} pending={:?}",
                    live.save_stage(&trial.root.join(NAME), start)
                );
            }
        }
    }
    let rows = live.rows().unwrap();
    trial.write(&trial.doc[2]);
    finish(&mut live);
    assert_eq!(live.rows().unwrap(), rows);
    assert_eq!(live.take_saved(), None, "identical bytes are no save");
    assert_eq!(store.queue_status().unwrap().pending, 0);
    eprintln!(
        "DOCX target_ms={ms} elapsed_ms={elapsed:?} matching_heads={matched:?} versions={} identical_added=0",
        rows.len()
    );
    assert_eq!(matched, [true; 3]);
    assert_eq!(rows.len(), 3);
    for (i, row) in rows.iter().enumerate() {
        let obs = &row["record"]["observation"];
        assert_eq!(obs["source"], "local_snapshot");
        if i == 0 {
            assert!(row["previous"].is_null());
            assert_eq!(obs["metrics"]["characters"], 1);
        } else {
            assert_eq!(row["previous"], rows[i - 1]["id"]);
            assert_eq!(
                obs["changes"],
                serde_json::json!({"characters_added":1,"characters_removed":0})
            );
        }
    }
}

#[test]
#[ignore = "AT04 controlled real-time 1 s saves"]
fn one_second_docx_chain() {
    paced(1000)
}

#[test]
#[ignore = "AT04 controlled real-time 500 ms saves"]
fn steady_half_second_docx_chain() {
    paced(500)
}

#[test]
fn partial_then_damaged_then_repaired_and_restarted() {
    let trial = Trial::new();
    let mut live = trial.start();
    trial.write(&trial.doc[0]);
    finish(&mut live);
    assert!(trial.matches(&trial.store(), 0));
    let baseline = live.rows().unwrap();
    trial.write(b"invalid signature");
    live.reconcile().unwrap();
    assert!(!live.issues().is_empty());
    assert_eq!(live.rows().unwrap(), baseline);
    let bytes = &trial.doc[1];
    {
        let mut file = fs::File::create(trial.root.join(NAME)).unwrap();
        for chunk in bytes.chunks(bytes.len().div_ceil(3)) {
            file.write_all(chunk).unwrap();
            pump(&mut live, Instant::now() + Duration::from_millis(40));
        }
    }
    live.reconcile().unwrap();
    let fixed = live.rows().unwrap();
    assert!(live.issues().is_empty());
    assert_eq!(fixed.len(), 2);
    assert_eq!(fixed[1]["previous"], fixed[0]["id"]);
    assert!(trial.matches(&trial.store(), 1));
    drop(live);

    let mut restarted = trial.start();
    restarted.reconcile().unwrap();
    assert_eq!(restarted.rows().unwrap(), fixed);
    drop(restarted);
    trial.write(&trial.doc[2]);
    let mut recovery = trial.start();
    recovery.reconcile().unwrap();
    recovery.reconcile().unwrap();
    let rows = recovery.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2]["previous"], rows[1]["id"]);
    assert_eq!(rows[2]["record"]["observation"]["source"], "rescan");
    assert!(rows[2]["record"].get("observed_at").is_none());
    assert!(trial.matches(&trial.store(), 2));
    assert_eq!(fs::read(trial.root.join(NAME)).unwrap(), trial.doc[2]);
}

#[test]
fn a_readable_index_without_a_body_cannot_commit_early() {
    let trial = Trial::new();
    let path = trial.root.join("partial.hwpx");
    let mut live = trial.start();
    fixture::write_parts(&path, &[("Contents/content.hpf", "partial")]);
    assert!(pump(&mut live, Instant::now() + Duration::from_millis(550)));
    assert!(live.rows().unwrap().is_empty());
    assert!(live.issues().is_empty());
    // Without a subsequent repair, preserve the original limited-version policy.
    live.reconcile().unwrap();
    let rows = live.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["record"]["observation"]["metrics"].is_null());
    assert_eq!(trial.store().queue_status().unwrap().pending, 0);
}

#[test]
#[ignore = "AT04 isolated 10k-file project, 100 independent DOCX saves"]
fn hundred_docx_saves_in_large_project() {
    let trial = Trial::new();
    for n in 0..9_999 {
        fs::File::create(trial.root.join(format!("fixture-{n}"))).unwrap();
    }
    let start = Instant::now();
    let mut live = trial.start();
    let opened = start.elapsed();
    let mut ms = Vec::new();
    for n in 0..100 {
        let input = trial.db.with_extension("docx");
        fixture::write_docx(&input, &format!("원고 {n}"), "test");
        let bytes = fs::read(input).unwrap();
        assert!(bytes.len() <= 5 * 1024 * 1024);
        let start = Instant::now();
        trial.write(&bytes);
        finish(&mut live);
        let elapsed = start.elapsed();
        ms.push(elapsed.as_millis());
        let head = trial.store().head(NAME).unwrap().unwrap();
        assert_eq!(head.id, n + 1);
        assert_eq!(
            head.hash,
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert!(
            live.take_saved()
                .is_some_and(|s| s.received.is_some_and(|at| at >= start))
        );
    }
    let rows = live.rows().unwrap();
    assert_eq!(rows.len(), 100);
    for pair in rows.windows(2) {
        assert_eq!(pair[1]["previous"], pair[0]["id"]);
    }
    ms.sort_unstable();
    eprintln!(
        "DOCX files=10000 saves=100 open_ms={} p50_ms={} p95_ms={} max_ms={}",
        opened.as_millis(),
        ms[49],
        ms[94],
        ms[99]
    );
    assert!(ms[94] <= 3000);
}

/// Run explicitly with HHH_WATCH_SOAK_HOURS=168. Each pass must last the
/// requested wall time and keep its own uninterrupted tracker and database.
#[test]
#[ignore = "isolated continuous watcher soak"]
fn continuous_docx_watch() {
    let hours: u64 = std::env::var("HHH_WATCH_SOAK_HOURS")
        .expect("set the requested number of hours")
        .parse()
        .unwrap();
    assert!((1..=168).contains(&hours));
    let trial = Trial::new();
    let mut live = trial.start();
    let store = trial.store();
    let start = Instant::now();
    let mut worst = Duration::ZERO;
    let mut count = 0;
    while start.elapsed() < Duration::from_secs(hours * 3600) {
        let at = Instant::now();
        let input = trial.db.with_extension("docx");
        fixture::write_docx(&input, &format!("draft {count}"), "fixture");
        let bytes = fs::read(input).unwrap();
        trial.write(&bytes);
        finish(&mut live);
        count += 1;
        let head = store.head(NAME).unwrap().unwrap();
        assert_eq!(head.id, count);
        assert_eq!(
            head.hash,
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert!(live.take_saved().is_some());
        worst = worst.max(at.elapsed());
        eprintln!(
            "soak seconds={} saves={count} worst_ms={}",
            start.elapsed().as_secs(),
            worst.as_millis()
        );
        while at.elapsed() < Duration::from_secs(60) {
            live.tick(Duration::from_millis(500)).unwrap();
            assert!(live.issues().is_empty());
            assert!(live.take_saved().is_none());
        }
        assert!(at.elapsed() < Duration::from_secs(70), "interrupted soak");
    }
    assert_eq!(live.rows().unwrap().len(), count as usize);
}

/// Count retained intermediate states separately from the final head. A cold
/// start may coalesce notices before sampling, so row IDs are not state IDs.
#[test]
#[ignore = "controlled native saves, 30 trials per start mode and interval"]
fn paced_acceptance() {
    for ms in [500, 1000, 2000, 5000] {
        for warm in [false, true] {
            let mut matched = 0;
            let mut finals = 0;
            for _ in 0..30 {
                let trial = Trial::new();
                let mut live = trial.start();
                let store = trial.store();
                if warm {
                    pump(&mut live, Instant::now() + Duration::from_millis(600));
                }
                for (i, bytes) in trial.doc.iter().enumerate() {
                    #[cfg(debug_assertions)]
                    let since = Instant::now();
                    trial.write(bytes);
                    if i == 2 {
                        finish(&mut live);
                    } else {
                        pump(&mut live, Instant::now() + Duration::from_millis(ms));
                    }
                    let expected = Sha256::digest(bytes)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>();
                    if store
                        .head(NAME)
                        .unwrap()
                        .is_some_and(|head| head.hash == expected)
                    {
                        if i == 2 {
                            finals += 1;
                        } else {
                            matched += 1;
                        }
                    } else {
                        #[cfg(debug_assertions)]
                        {
                            let path = trial.root.join(NAME);
                            eprintln!(
                                "miss warm={warm} interval={ms} state={i} stage={:?} hint_wait_fallback={:?}",
                                live.save_stage(&path, since),
                                live.save_wait(&path, since)
                            );
                        }
                    }
                }
                assert!(live.rows().unwrap().len() <= 3);
                assert_eq!(store.queue_status().unwrap().pending, 0);
            }
            eprintln!("warm={warm} interval_ms={ms} intermediate={matched}/60 final={finals}/30");
            assert_eq!(finals, 30);
            if ms >= 2000 {
                assert_eq!(matched, 60);
            }
        }
    }
}

#[test]
#[ignore = "native delayed delivery, incomplete package followed by two complete saves"]
fn repaired_package_does_not_delay_the_next_complete_generation() {
    for initial_len in [0, 12] {
        verify_repair(initial_len);
    }
}

fn verify_repair(initial_len: usize) {
    let trial = Trial::new();
    let mut live = trial.start();
    let store = trial.store();
    #[cfg(debug_assertions)]
    let path = trial.root.join(NAME);
    pump(&mut live, Instant::now() + Duration::from_millis(600));
    trial.write(&trial.doc[0][..initial_len]);
    pump(&mut live, Instant::now() + Duration::from_millis(475));
    assert!(live.rows().unwrap().is_empty());
    #[cfg(debug_assertions)]
    assert!(
        live.save_wait(&path, Instant::now() - Duration::from_secs(2))
            .is_some_and(|(_, _, fallback)| fallback)
    );
    let start = Instant::now();
    trial.write(&trial.doc[1]);
    pump(&mut live, start + Duration::from_millis(500));
    let first = store.head(NAME).unwrap();
    #[cfg(debug_assertions)]
    eprintln!(
        "after repair stage={:?} hint_wait_fallback={:?}",
        live.save_stage(&path, start),
        live.save_wait(&path, start)
    );
    trial.write(&trial.doc[2]);
    finish(&mut live);
    let rows = live.rows().unwrap();
    assert_eq!(rows.len(), 2, "first complete save was overwritten");
    assert_eq!(first.unwrap().hash, trial.hash(1));
    assert_eq!(rows[1]["previous"], rows[0]["id"]);
    assert_eq!(store.head(NAME).unwrap().unwrap().hash, trial.hash(2));
}

#[cfg(windows)]
#[test]
#[ignore = "real Windows desktop observer, including cold notification latency"]
fn desktop_two_second_chain() {
    hhh_core::watch::run_observer(|| paced(2000));
}

#[cfg(windows)]
#[test]
#[ignore = "real Windows desktop observer with the one-second target"]
fn desktop_one_second_chain() {
    hhh_core::watch::run_observer(|| paced(1000));
}
