//! Isolate process-wide admission from unrelated tests. Check content at each
//! generation, not just how many rows were visible at the end.
use super::*;
use crate::reader::Slot;
use std::fs;
#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
#[path = "../../../fixtures/mixed.rs"]
mod mixed;

#[test]
fn foreground_saves_survive_busy_readers() {
    const MARK: &str = "HHH_ISOLATED_SAVE_TEST";
    if std::env::var_os(MARK).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "watch::preservation::foreground_saves_survive_busy_readers",
                "--nocapture",
            ])
            .env(MARK, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let root = dir.join("files");
    fs::create_dir(&root).unwrap();
    let db = dir.join("record.sqlite");
    let key = [19; 32];
    let mut t = Tracker::with_key(&root, &db, &[], key).unwrap();
    t.reconcile().unwrap();
    let _busy = [Slot::reserve().unwrap(), Slot::reserve().unwrap()];
    // Exercise inventory of already-present files followed by a real edit.
    // The optional suite checks the expected metric for each structured type.
    structured::automatic();
    // Hold a real decoder permit across the entire series. The second
    // background request is tested separately for waiting and cancellation.
    let stop = std::sync::atomic::AtomicBool::new(false);
    let _running = crate::reader::Execution::decode(&stop, false).unwrap();
    let mut heads = std::collections::BTreeMap::new();
    let count = crate::registry::supported_formats().len();
    for (stage, bytes) in ["first", "second longer", "first"].iter().enumerate() {
        mixed::write_set(&root, bytes);
        let end = Instant::now() + Duration::from_secs(12);
        while t.rows().unwrap().len() < count * (stage + 1) {
            t.tick(Duration::from_millis(25)).unwrap();
            assert!(
                Instant::now() < end,
                "stage {stage}: {} rows, {} pending",
                t.rows().unwrap().len(),
                t.pending()
            );
        }
        let rows = t.rows().unwrap();
        assert_eq!(rows.len(), count * (stage + 1));
        for p in fs::read_dir(&root).unwrap() {
            let p = p.unwrap().path();
            let k = p.file_name().unwrap().to_str().unwrap();
            let head = t.store.head(k).unwrap().unwrap();
            assert_eq!(
                head.hash,
                digest(&fs::File::open(&p).unwrap()).unwrap(),
                "{k}"
            );
            let row = rows.iter().find(|r| r["id"] == head.id).unwrap();
            assert_eq!(
                row["previous"],
                serde_json::json!(heads.insert(k.to_owned(), head.id)),
                "{k}"
            );
        }
        assert_eq!(heads.len(), count);
    }
    let recorded = t.rows().unwrap();
    drop(t);
    assert_eq!(
        Tracker::with_key(&root, &db, &[], key)
            .unwrap()
            .rows()
            .unwrap(),
        recorded
    );
}

mod structured {
    use crate as hhh_core;
    include!("../tests/support/optional_samples.rs");
}
