//! AT01. One root and one database per route, format and sample so that a
//! duplicate, missing event or rejection in one cannot mask another.
use super::{ImportBatch, Scope, Tracker, t17_samples};
use hhh_core::{registry::supported_formats, store::Store};
use notify::{EventKind, RecursiveMode, Watcher, event::ModifyKind};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [27; 32];
const STATES: [&str; 4] = ["first", "same", "changed", "failure"];

pub fn run() {
    let formats = supported_formats();
    assert_eq!(formats.len(), 13);
    let mut failed = 0;
    // Start on a fresh line even when libtest prints an inline test prefix.
    println!();
    for sample in 1..=3 {
        for route in ["import", "watch"] {
            let jobs: Vec<_> = formats
                .iter()
                .map(|f| thread::spawn(move || exercise(route, f.extension, sample)))
                .collect();
            for (job, rule) in jobs.into_iter().zip(formats) {
                let ext = rule.extension;
                let results = job.join().unwrap_or([false; 4]);
                for (state, pass) in STATES.into_iter().zip(results) {
                    let status = if pass {
                        "PASS"
                    } else {
                        failed += 1;
                        "FAIL"
                    };
                    println!(
                        r#"T17_CASE {{"route":"{route}","format":"{ext}","state":"{state}","sample":{sample},"status":"{status}"}}"#
                    );
                }
            }
        }
    }
    assert_eq!(failed, 0, "AT01 failed cases");
}

fn exercise(route: &str, ext: &str, sample: usize) -> [bool; 4] {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let db = temp.path().join("test.sqlite");
    let file = format!("sample{sample}.{ext}");
    let path = root.join(&file);
    let mut tracker = (route == "watch").then(|| Tracker::with_key(&root, &db, &[], KEY).unwrap());
    let mut store = Store::open(&db, &root, KEY).unwrap();
    let witness = tracker.as_mut().map(|live| {
        live.compare_hints();
        let reader = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let initial = scan_marker(&reader);
        (reader, initial)
    });
    let base = 2 * sample - 1;
    let mut prior = vec![];
    let mut prior_hash = String::new();
    STATES.map(|state| {
        let result = catch_unwind(AssertUnwindSafe(|| {
            let event = tracker.as_mut().map(|live| WriteEvent::arm(live, &root));
            match state {
                "same" => fs::write(&path, fs::read(&path).unwrap()).unwrap(),
                "failure" => fs::write(&path, format!("wrong signature {ext} {sample}")).unwrap(),
                _ => t17_samples::write(&path, ext, base + usize::from(state == "changed")),
            }
            let bytes = fs::read(&path).unwrap();
            let stamp = fs::metadata(&path).unwrap().modified().unwrap();
            let hash = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            assert_eq!(hash == prior_hash, state == "same");
            if let Some(live) = &mut tracker {
                let (reader, initial) = witness.as_ref().unwrap();
                event.unwrap().observe(live, &path, &store, state);
                assert_eq!(&scan_marker(reader), initial, "inventory or recovery ran");
            } else {
                import(&root, &db, state);
            }
            let rows = store.rows().unwrap();
            assert_eq!(
                rows.len(),
                if matches!(state, "first" | "same") {
                    1
                } else {
                    2
                }
            );
            let head = store.head(&file).unwrap().unwrap();
            assert_eq!(
                head.hash,
                if state == "failure" {
                    &prior_hash
                } else {
                    &hash
                }
                .as_str()
            );
            assert_eq!(rows.last().unwrap()["id"], head.id);
            if matches!(state, "same" | "failure") {
                assert_eq!(rows, prior);
            } else {
                assert!(rows.starts_with(&prior));
                let row = rows.last().unwrap();
                assert_eq!(row["relative"], file);
                let obs = &row["record"]["observation"];
                assert_eq!(obs["format"], ext);
                let changed = state == "changed";
                if route == "watch" {
                    assert_eq!(obs["source"], "local_snapshot");
                    assert_eq!(obs["state"], if changed { "changed" } else { "baseline" });
                    assert_eq!(
                        row["previous"],
                        if changed {
                            rows[0]["id"].clone()
                        } else {
                            Value::Null
                        }
                    );
                    verify(obs, ext, base + usize::from(changed), changed);
                } else {
                    assert_eq!(obs["source"], "historical_import");
                    assert_eq!(obs["state"], "standalone");
                    assert!(obs.get("date").is_none() && row.get("earlier").is_none());
                    verify(obs, ext, base + usize::from(changed), false);
                    if changed {
                        // Import is unordered until the user chooses a predecessor.
                        let first = rows[0]["id"].as_i64().unwrap();
                        store.confirm_edge(first, head.id).unwrap();
                        let linked = store.rows().unwrap();
                        assert_eq!(linked[1]["earlier"], first);
                        verify(&linked[1]["record"]["observation"], ext, base + 1, true);
                    }
                }
                prior = store.rows().unwrap();
                prior_hash = hash;
            }
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
            assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        }));
        if result.is_err() {
            eprintln!("AT01 {route} {ext} {state} sample {sample}");
        }
        result.is_ok()
    })
}

// The tracker rotates the epoch on lost events and replaces the sealed scan
// marker when an inventory opens or closes. A live admission changes neither.
fn scan_marker(db: &Connection) -> (i64, Vec<u8>) {
    db.query_row(
        "SELECT epoch,payload FROM live_scan_state WHERE root=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

struct WriteEvent {
    _watch: notify::RecommendedWatcher,
    events: mpsc::Receiver<notify::Result<notify::Event>>,
    #[cfg(debug_assertions)]
    callbacks: u64,
}

impl WriteEvent {
    fn arm(tracker: &mut Tracker, root: &Path) -> Self {
        // Drain the previous write before creating an independent, per-write
        // subscription. It cannot inherit a queued event from the prior sample.
        tracker.tick(Duration::from_millis(150)).unwrap();
        assert_eq!(tracker.pending(), 0);
        assert_eq!(tracker.hint_counts().unwrap().1, 0);
        let (tx, events) = mpsc::channel();
        let mut watch = notify::recommended_watcher(tx).unwrap();
        watch.watch(root, RecursiveMode::NonRecursive).unwrap();
        Self {
            _watch: watch,
            events,
            #[cfg(debug_assertions)]
            callbacks: tracker.callback_stats().0,
        }
    }

    fn observe(self, tracker: &mut Tracker, path: &Path, store: &Store, state: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut written = false;
        let mut admitted = false;
        loop {
            tracker.tick(Duration::from_millis(25)).unwrap();
            assert_eq!(tracker.hint_counts().unwrap().1, 0, "tracker lost events");
            for event in self.events.try_iter() {
                let event = event.unwrap();
                assert!(!event.need_rescan(), "independent watcher lost events");
                written |= event.paths.iter().any(|p| p == path)
                    && matches!(
                        event.kind,
                        EventKind::Create(_)
                            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any)
                    );
            }
            if !admitted && tracker.pending() > 0 {
                let page = tracker.pending_summary(Path::new(""), None);
                assert_eq!(page.files, [Path::new(path.file_name().unwrap())]);
                // Live events receive a durable intent on admission. An
                // inventory queues work without one until dispatch.
                assert_eq!(store.queue_status().unwrap().pending, 1);
                #[cfg(debug_assertions)]
                assert!(tracker.callback_stats().0 > self.callbacks);
                admitted = true;
            }
            if written && admitted && tracker.pending() == 0 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "missing write event, admission or completion"
            );
        }
        assert_eq!(store.queue_status().unwrap().pending, 0);
        if state == "failure" {
            assert_eq!(tracker.issues(), ["mismatch"]);
        } else {
            assert!(tracker.issues().is_empty());
        }
    }
}

fn import(root: &Path, db: &Path, state: &str) {
    let id = Scope::new(root, &[]).unwrap().root_identity().unwrap();
    let mut batch = ImportBatch::open(root, db, KEY, &[], &id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while batch.step_background().unwrap() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    let r = batch.report;
    assert_eq!((r.total, r.processed), (1, 1));
    let expected = match state {
        "same" => (0, 1, 0),
        "failure" => (0, 0, 1),
        _ => (1, 0, 0),
    };
    assert_eq!((r.new_versions, r.duplicates, r.failed), expected);
    if state == "failure" {
        assert_eq!(r.reasons.get("mismatch"), Some(&1));
    } else {
        assert!(r.reasons.is_empty());
    }
}

fn verify(obs: &Value, ext: &str, n: usize, changed: bool) {
    let (metric, change) = match ext {
        "docx" | "hwpx" => (
            "characters",
            json!({"characters_added":1,"characters_removed":0}),
        ),
        "xlsx" => ("worksheets", json!({"worksheets_net_change":1})),
        "pptx" => ("slides", json!({"slides_net_change":1})),
        "psd" => ("layers", json!({"layers_net_change":1})),
        "tscn" => ("nodes", json!({"nodes_net_change":1})),
        "kra" => ("editor_seconds", json!({"composite_changed":true})),
        _ => {
            assert!(obs.get("metrics").is_none() && obs.get("changes").is_none());
            assert!(
                obs["limits"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("format_unconfirmed"))
            );
            return;
        }
    };
    if !changed || ext == "kra" {
        assert_eq!(obs["metrics"], json!({(metric):n}), "{ext} {obs}");
    } else {
        assert!(obs.get("metrics").is_none());
    }
    if changed {
        assert_eq!(obs["changes"], change, "{ext} {obs}");
        assert!(
            obs["limits"]
                .as_array()
                .unwrap()
                .contains(&json!("local_comparison"))
        );
    } else {
        assert!(obs.get("changes").is_none());
    }
}
