#![cfg(any(windows, target_os = "macos"))]
use hhh_core::{
    scope::Scope,
    store::catalog::{self, Policy, Query},
    watch::Tracker,
};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
const KEY: [u8; 32] = [43; 32];
fn start(root: &Path, db: &Path) -> Tracker {
    let scope = Scope::new(root, &[]).unwrap();
    let mut t =
        Tracker::start_selected_using(root, db, &[], &scope.root_identity().unwrap(), |_| Ok(KEY))
            .unwrap();
    t.bind_session("one").unwrap();
    t
}
fn pump(trackers: &mut [Tracker], ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        for t in &mut *trackers {
            t.tick(Duration::ZERO).unwrap();
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}
fn enable(root: &Path, db: &Path) {
    catalog::report(
        db,
        &Scope::new(root, &[]).unwrap(),
        KEY,
        Query {
            policy: Some(Policy {
                enabled: true,
                skip: true,
            }),
            ..Default::default()
        },
    )
    .unwrap();
}
#[test]
fn real_hints_content_sizes_moves_and_history_survive_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("music");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let report = |q| catalog::report(&db, &scope, KEY, q).unwrap();
    assert_eq!(report(Query::default())["policy"]["enabled"], false);
    enable(&root, &db);
    let sizes = [("settings.json", 4096), ("kick.bin", 8192), ("cues", 256)];
    for (name, len) in sizes {
        fs::write(root.join(name), vec![1; len]).unwrap();
    }
    catalog::survey(&scope, &db, KEY, |_| false).unwrap();
    assert!(!db.exists());
    let mut ts = [start(&root, &db)];
    pump(&mut ts, 500);
    assert!(
        report(Query::default())["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    fs::write(root.join("take.wav"), vec![4; 1024]).unwrap();
    fs::write(root.join("settings.json"), vec![4; 3584]).unwrap();
    fs::write(root.join("kick.bin"), vec![4; 8192]).unwrap();
    fs::remove_file(root.join("cues")).unwrap();
    pump(&mut ts, 1150);
    let r = report(Query::default());
    assert_eq!(r["net"], "256", "{r}");
    assert_eq!(r["plus"], "1024");
    assert_eq!(r["minus"], "768");
    assert_eq!(r["totals"]["changed"], 2);
    assert_eq!(r["rows"].as_array().unwrap().len(), 4);
    fs::write(root.join("kick.bin"), vec![4; 8192]).unwrap();
    fs::rename(root.join("take.wav"), root.join("renamed.wav")).unwrap();
    fs::write(root.join("empty"), []).unwrap();
    pump(&mut ts, 1000);
    fs::remove_file(root.join("empty")).unwrap();
    pump(&mut ts, 1000);
    let r = report(Query {
        session: Some("one".into()),
        ..Default::default()
    });
    assert_eq!(r["totals"]["moved"], 1, "{r}");
    assert_eq!(r["totals"]["added"], 2);
    assert_eq!(r["totals"]["deleted"], 2);
    assert_eq!(r["net"], "256");
    drop(ts);
    std::thread::sleep(Duration::from_millis(150));
    for ext in ["inventory", "activity-index"] {
        assert!(
            !String::from_utf8_lossy(&fs::read(db.with_extension(ext)).unwrap())
                .contains("kick.bin")
        );
    }
    let r = report(Query {
        reset: Some(true),
        ..Default::default()
    });
    assert_eq!(r["net"], "256");
    assert!(r["summary"].is_null());
}
#[test]
fn parallel_roots_do_not_wait_for_enumeration() {
    for count in [2, 5, 10] {
        let tmp = tempfile::tempdir().unwrap();
        let mut ts = vec![];
        for i in 0..count {
            let root = tmp.path().join(i.to_string());
            fs::create_dir(&root).unwrap();
            let db = tmp.path().join(format!("{i}.sqlite"));
            enable(&root, &db);
            let t = start(&root, &db);
            assert_eq!(t.inventory().unwrap()["scanning"], true);
            fs::write(root.join("live.abc"), vec![1; i + 1]).unwrap();
            ts.push(t);
        }
        pump(&mut ts, 1600);
        for i in 0..count {
            let root = tmp.path().join(i.to_string());
            let db = tmp.path().join(format!("{i}.sqlite"));
            let report =
                catalog::report(&db, &Scope::new(&root, &[]).unwrap(), KEY, Query::default())
                    .unwrap();
            assert_eq!(report["net"], (i + 1).to_string(), "{report}");
        }
        drop(ts);
        std::thread::sleep(Duration::from_millis(100));
    }
}
#[test]
fn large_same_size_without_baseline_hash_is_unverified_and_exclusions_hold() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("archive");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("records.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    enable(&root, &db);
    fs::create_dir(root.join(".git")).unwrap();
    let p = root.join("video.xyz");
    fs::write(&p, vec![1; 1024 * 1024 + 1]).unwrap();
    let mut ts = [start(&root, &db)];
    pump(&mut ts, 400);
    fs::write(&p, vec![2; 1024 * 1024 + 1]).unwrap();
    fs::write(root.join(".git").join("change"), b"ignored").unwrap();
    fs::write(root.join("hold.tmp"), b"ignored").unwrap();
    pump(&mut ts, 1200);
    let report = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(report["totals"]["unknown"], 1, "{report}");
    assert_eq!(report["net"], "0");
    assert_eq!(report["rows"].as_array().unwrap().len(), 1);
    assert!(report["rows"][0]["delta"].is_null());
}
#[test]
fn immediate_supported_save_wins_over_cached_candidate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let p = root.join("story.tscn");
    let save = |name: &str| {
        fs::write(
            &p,
            format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
        )
        .unwrap()
    };
    save("Before");
    assert_eq!(
        catalog::survey(&scope, &db, KEY, |_| false)
            .unwrap()
            .candidates,
        1
    );
    let mut ts = [start(&root, &db)];
    save("After");
    pump(&mut ts, 500);
    save("Final");
    pump(&mut ts, 2400);
    let mut rows = ts[0].rows().unwrap();
    rows.sort_by_key(|r| r["id"].as_i64());
    assert_eq!(
        rows.last().unwrap()["record"]["observation"]["source"],
        "local_snapshot"
    );
    assert_eq!(
        hhh_core::store::Store::open(&db, &root, KEY)
            .unwrap()
            .head("story.tscn")
            .unwrap()
            .unwrap()
            .hash,
        hhh_core::export::digest(&fs::File::open(&p).unwrap()).unwrap()
    );
    assert!(
        catalog::report(&db, &scope, KEY, Query::default()).unwrap()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
#[test]
fn opted_out_and_paused_edits_never_become_live_records() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("other");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("isolated.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let mut ts = [start(&root, &db)];
    fs::write(root.join("private.bin"), b"unsent").unwrap();
    pump(&mut ts, 500);
    drop(ts);
    std::thread::sleep(Duration::from_millis(100));
    enable(&root, &db);
    fs::write(db.with_extension("inventory"), b"corrupt test cache").unwrap();
    let mut ts = [start(&root, &db)];
    pump(&mut ts, 400);
    drop(ts);
    std::thread::sleep(Duration::from_millis(100));
    fs::write(root.join("private.bin"), b"offline change").unwrap();
    let mut ts = [start(&root, &db)];
    pump(&mut ts, 500);
    let r = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(r["net"], "0");
    assert!(r["rows"].as_array().unwrap().is_empty());
    assert_eq!(r["summary"]["complete"], true);
}

#[test]
#[ignore = "large synthetic filesystem benchmark"]
fn large_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("tree");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("large.sqlite");
    for i in 0..220 {
        let dir = root.join(i.to_string());
        fs::create_dir(&dir).unwrap();
        for j in 0..1000 {
            fs::write(dir.join(j.to_string()), []).unwrap();
        }
    }
    let mut times = vec![];
    for _ in 0..30 {
        let at = Instant::now();
        let t = start(&root, &db);
        times.push(at.elapsed().as_millis());
        drop(t);
        std::thread::sleep(Duration::from_millis(100));
    }
    times.sort();
    println!(
        "220000 files watcher + database, n=30 p50={}ms p95={}ms",
        times[14], times[28]
    );
    let at = Instant::now();
    let mut t = start(&root, &db);
    while t.inventory().unwrap()["scanning"] == true {
        t.tick(Duration::ZERO).unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(t.inventory().unwrap()["counts"]["checked"], 220000);
    println!("background verified {:?}", at.elapsed());
}

#[test]
fn invalid_scene_does_not_block_ready_and_is_rechecked_after_repair() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("test.sqlite");
    let valid = root.join("story.tscn");
    let bad = root.join("first.tscn");
    let save = |file: &Path, name: &str| {
        fs::write(
            file,
            format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
        )
        .unwrap();
    };
    save(&valid, "One");
    fs::write(&bad, b"junk").unwrap();
    let mut t = start(&root, &db);
    t.prepare_recording().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while !t.prepared() && Instant::now() < end {
        t.tick(Duration::from_millis(10)).unwrap();
        assert!(t.issues().is_empty(), "{:?}", t.issues());
    }
    assert!(t.prepared());
    assert_eq!(t.inventory().unwrap()["skipped"], 1);
    assert!(t.rows().unwrap().is_empty());
    t.activate_recording().unwrap();
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["relative"], "story.tscn");
    save(&valid, "Two");
    save(&bad, "Repaired");
    pump(std::slice::from_mut(&mut t), 2500);
    assert!(t.issues().is_empty());
    assert_eq!(t.inventory().unwrap()["skipped"], 0);
    let store = hhh_core::store::Store::open(&db, &root, KEY).unwrap();
    assert!(store.head("first.tscn").unwrap().is_some());
    assert!(
        t.rows()
            .unwrap()
            .iter()
            .any(|r| r["relative"] == "story.tscn"
                && r["record"]["observation"]["source"] == "local_snapshot")
    );
}

#[test]
fn prepared_first_save_compares_only_the_last_idle_state() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("test.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    enable(&root, &db);
    let scene = root.join("story.tscn");
    let extra = root.join("draft.txt");
    let save = |name: &str| {
        fs::write(
            &scene,
            format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
        )
        .unwrap()
    };
    save("One");
    fs::write(&extra, b"1").unwrap();
    let mut t =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(KEY)
        })
        .unwrap();
    t.prepare_recording().unwrap();
    assert!(!t.prepared());
    let settle = |t: &mut Tracker| {
        let end = Instant::now() + Duration::from_secs(12);
        while !t.prepared() && Instant::now() < end {
            t.tick(Duration::from_millis(10)).unwrap();
        }
        assert!(t.prepared(), "{:?} {:?}", t.inventory(), t.issues());
    };
    settle(&mut t);
    save("Two");
    fs::write(&extra, b"12345").unwrap();
    pump(std::slice::from_mut(&mut t), 350);
    settle(&mut t);
    assert!(t.rows().unwrap().is_empty());
    assert_eq!(
        catalog::report(&db, &scope, KEY, Query::default()).unwrap()["rows"],
        serde_json::json!([])
    );
    t.activate_recording().unwrap();
    t.bind_session("actual").unwrap();
    let head = || {
        hhh_core::store::Store::open(&db, &root, KEY)
            .unwrap()
            .head("story.tscn")
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        head().hash,
        hhh_core::export::digest(&fs::File::open(&scene).unwrap()).unwrap()
    );
    save("Three");
    fs::write(&extra, b"12345678").unwrap();
    pump(std::slice::from_mut(&mut t), 2600);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .any(|r| r["record"]["observation"]["source"] == "local_snapshot")
    );
    let report = catalog::report(
        &db,
        &scope,
        KEY,
        Query {
            session: Some("actual".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report["net"], "3", "{report}");
}

#[cfg(windows)]
#[test]
fn locked_extra_file_cannot_be_declared_ready() {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("test.sqlite");
    enable(&root, &db);
    let f = root.join("private.txt");
    fs::write(&f, b"abc").unwrap();
    let _hold = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&f)
        .unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let mut t =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(KEY)
        })
        .unwrap();
    t.prepare_recording().unwrap();
    pump(std::slice::from_mut(&mut t), 600);
    assert!(!t.prepared());
    assert!(!t.issues().is_empty());
}
