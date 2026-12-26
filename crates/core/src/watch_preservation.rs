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
    subtree_while_decoding();
    local_versions_while_decoding();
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

// A slow local decoder must not prevent capture of the next generation.
// The control keeps both decoder permits until all three edits are stable.
fn local_versions_while_decoding() {
    use crate::{scope::Scope, store::catalog};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let root = dir.join("local");
    fs::create_dir(&root).unwrap();
    let db = dir.join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [71; 32];
    let query = |q| catalog::report(&db, &scope, key, serde_json::from_value(q).unwrap()).unwrap();
    query(
        serde_json::json!({"policy":{"enabled":true,"skip":true},"local":{"formats":["txt","svg"]}}),
    );
    let mut t =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(key)
        })
        .unwrap();
    t.prepare_recording().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !t.prepared() {
        assert!(Instant::now() < deadline);
        t.tick(Duration::from_millis(20)).unwrap();
    }
    t.activate_recording().unwrap();
    t.bind_session("preservation").unwrap();
    let stop = AtomicBool::new(false);
    let hold = [
        crate::reader::Execution::decode(&stop, true).unwrap(),
        crate::reader::Execution::decode(&stop, true).unwrap(),
    ];
    for content in ["A", "longer", "A"] {
        fs::write(root.join("a.txt"), content).unwrap();
        fs::write(
            root.join("b.svg"),
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><text>{content}</text></svg>"#),
        )
        .unwrap();
        let until = Instant::now() + Duration::from_millis(1100);
        while Instant::now() < until {
            t.tick(Duration::from_millis(25)).unwrap();
        }
    }
    assert!(
        query(serde_json::json!({}))["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(hold);
    let until = Instant::now() + Duration::from_secs(8);
    let rows = loop {
        t.tick(Duration::from_millis(25)).unwrap();
        let data = query(serde_json::json!({}));
        let rows = data["rows"].as_array().unwrap();
        if rows.len() >= 6 {
            break rows.clone();
        }
        assert!(Instant::now() < until, "{rows:?}");
    };
    assert_eq!(rows.len(), 6);
    for name in ["a.txt", "b.svg"] {
        let chain: Vec<_> = rows.iter().rev().filter(|r| r["path"] == name).collect();
        assert_eq!(chain.len(), 3);
        assert_eq!(chain[0]["local"]["state"], "baseline");
        assert!(chain[1..].iter().all(|r| r["local"]["state"] == "compared"));
        assert_ne!(chain[0]["after"], chain[1]["after"]);
        assert_eq!(chain[0]["after"], chain[2]["after"]);
    }
    drop(t);
    assert_eq!(
        query(serde_json::json!({}))["rows"],
        serde_json::json!(rows)
    );
}

// Deliver the directory alone. A slow decoder must not block capture of
// siblings, even if an edit arrives before discovery finishes.
fn subtree_while_decoding() {
    use crate::{scope::Scope, store::catalog};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("local");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [75; 32];
    let query = |q| catalog::report(&db, &scope, key, serde_json::from_value(q).unwrap()).unwrap();
    query(serde_json::json!({"policy":{"enabled":true,"skip":true},"local":{"formats":["txt"]}}));
    let mut w = index::Worker::start(
        &scope,
        &db,
        key,
        Some("live".into()),
        std::time::SystemTime::now(),
    )
    .unwrap();
    w.test_pass(false);
    let stop = AtomicBool::new(false);
    let hold = [
        crate::reader::Execution::decode(&stop, true).unwrap(),
        crate::reader::Execution::decode(&stop, true).unwrap(),
    ];
    let dir = root.join("arrived");
    fs::create_dir(&dir).unwrap();
    for name in ["a.txt", "b.txt"] {
        fs::write(dir.join(name), "A").unwrap();
    }
    w.hint(
        &dir,
        EventKind::Create(notify::event::CreateKind::Folder),
        Instant::now(),
        &stop,
    );
    for version in ["B", "ABC"] {
        std::thread::sleep(Duration::from_millis(850));
        assert_eq!(query(serde_json::json!({}))["rows"], serde_json::json!([]));
        for name in ["a.txt", "b.txt"] {
            let path = dir.join(name);
            fs::write(&path, version).unwrap();
            w.hint(
                &path,
                EventKind::Modify(ModifyKind::Any),
                Instant::now(),
                &stop,
            );
        }
    }
    std::thread::sleep(Duration::from_millis(850));
    drop(hold);
    assert!(w.test_pass(true).is_empty());
    let data = query(serde_json::json!({}));
    let rows = data["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 6, "{rows:?}");
    for name in ["arrived/a.txt", "arrived/b.txt"] {
        let chain: Vec<_> = rows.iter().rev().filter(|r| r["path"] == name).collect();
        assert_eq!(chain.len(), 3);
        assert_eq!(chain[0]["local"]["state"], "baseline");
        assert_eq!(chain[1]["before"], "1");
        assert_eq!(chain[1]["after"], "1");
        assert_eq!(chain[2]["after"], "3");
        assert!(chain[1..].iter().all(|r| r["local"]["state"] == "compared"));
    }
    assert!(!stop.load(Ordering::Acquire));
}
