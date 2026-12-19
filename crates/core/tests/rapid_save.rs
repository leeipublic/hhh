//! Real macOS notifications. Only the ignored checks impose a save deadline.
//! Run each with --ignored --nocapture --test-threads=1 on a local volume.
#![cfg(target_os = "macos")]

#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;

use hhh_core::{store::Store, watch::Tracker};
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
    fn start(&self) -> Tracker {
        Tracker::with_key(&self.root, &self.db, &[], KEY).unwrap()
    }
    fn store(&self) -> Store {
        Store::open(&self.db, &self.root, KEY).unwrap()
    }
    fn write(&self, bytes: &[u8]) {
        fs::write(self.root.join(NAME), bytes).unwrap()
    }
    fn matches(&self, store: &Store, i: usize) -> bool {
        let hash = Sha256::digest(&self.doc[i])
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store
            .head(NAME)
            .unwrap()
            .is_some_and(|h| h.id == i as i64 + 1 && h.hash == hash)
    }
}
fn pump(t: &mut Tracker, limit: Instant) -> bool {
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
fn finish(t: &mut Tracker) {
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
