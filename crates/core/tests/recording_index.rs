#![cfg(any(windows, target_os = "macos"))]
#[allow(dead_code)]
#[path = "../../../fixtures/docx/mod.rs"]
mod docx;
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
fn skipped_repair_once() {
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
    enable(&root, &db);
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
    t.bind_session("one").unwrap();
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["relative"], "story.tscn");
    save(&valid, "Two");
    save(&bad, "Repaired");
    pump(std::slice::from_mut(&mut t), 2500);
    assert!(t.issues().is_empty());
    assert_eq!(t.inventory().unwrap()["skipped"], 0);
    assert_eq!(catalog::report(&db,&Scope::new(&root,&[]).unwrap(),KEY,Query::default()).unwrap()["rows"].as_array().unwrap().len(),1);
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
fn locked_extra_file_is_retried_before_reporting_partial_coverage() {
    check_locked_inventory(false);
}

#[cfg(windows)]
#[test]
fn reopened_inventory_cannot_trust_a_now_locked_file() {
    check_locked_inventory(true);
}

#[cfg(windows)]
fn check_locked_inventory(reopen: bool) {
    use std::os::windows::fs::OpenOptionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("test.sqlite");
    enable(&root, &db);
    let f = root.join("private.txt");
    fs::write(&f, b"abc").unwrap();
    if reopen {
        prepare_inventory(&root, &db).release_inventory();
    }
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
    assert_eq!(t.inventory().unwrap()["untrackedOther"], 1);
    pump(std::slice::from_mut(&mut t), 1150);
    assert!(t.prepared());
    assert_eq!(t.inventory().unwrap()["untrackedOther"], 1);
    t.activate_recording().unwrap();
    t.bind_session("after_unlock").unwrap();
    drop(_hold);
    fs::write(&f, b"recovered").unwrap();
    pump(std::slice::from_mut(&mut t), 750);
    assert_eq!(t.inventory().unwrap()["untrackedOther"], 0);
    let report = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(report["totals"]["unknown"], 1);
    assert_eq!(report["net"], "0");
}
#[test]
fn skipped_live_deltas() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("music");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("r.sqlite");
    let bad = root.join("bad.tscn");
    fs::write(&bad, b"junk").unwrap();
    enable(&root, &db);
    let mut t = start(&root, &db);
    t.prepare_recording().unwrap();
    let end = Instant::now() + Duration::from_secs(12);
    while !t.prepared() && Instant::now() < end {
        t.tick(Duration::from_millis(10)).unwrap();
    }
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    for size in [1, 1, 2, 0, 3] {
        if size == 0 {
            fs::remove_file(&bad).unwrap()
        } else {
            fs::write(&bad, vec![size; if size == 3 { 10 } else { 9 }]).unwrap()
        }
        pump(std::slice::from_mut(&mut t), 1750);
    }
    let report =
        catalog::report(&db, &Scope::new(&root, &[]).unwrap(), KEY, Query::default()).unwrap();
    assert_eq!(report["plus"], "15", "{report}");
    assert_eq!(report["minus"], "9");
    assert_eq!(report["net"], "6");
    assert_eq!(report["totals"]["changed"], 2);
}
#[test]
fn skipped_baseline_before_first_save() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("test.sqlite");
    enable(&root, &db);
    for i in 0..72 {
        let ext = if i < 70 { "tscn" } else { "docx" };
        fs::write(root.join(format!("bad{i}.{ext}")), b"junk").unwrap();
    }
    for expected in [72, 0, 70] {
        if expected == 70 {
            fs::create_dir(root.join("node_modules")).unwrap();
            for i in 0..2 {
                let name = format!("bad{i}.tscn");
                fs::rename(root.join(&name), root.join("node_modules").join(name)).unwrap()
            }
        }
        let off = tmp.path().join("off.sqlite");
        let mut t = start(&root, if expected == 0 { &off } else { &db });
        t.prepare_recording().unwrap();
        let end = Instant::now() + Duration::from_secs(45);
        while !t.prepared() && Instant::now() < end {
            t.tick(Duration::from_millis(10)).unwrap();
        }
        assert!(t.prepared(), "{:?}", t.issues());
        let v = t.inventory().unwrap();
        assert_eq!(v["skipped"], 72);
        assert_eq!(v["byteTrackedSkipped"], expected);
        t.release_inventory();
    }
}

#[test]
#[ignore = "isolated resource matrix"]
fn recording_resource_matrix() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::env::var_os("HHH_BENCH_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| tmp.path().join("samples"));
    let sizes = std::env::var("HHH_BENCH_SIZES").unwrap_or_else(|_| "1000,220000,1000000".into());
    for size in sizes.split(',').map(|s| s.parse::<usize>().unwrap()) {
        let cohort = base.join(format!("set-{size}"));
        let roots: Vec<_> = (0..10).map(|i| cohort.join(i.to_string())).collect();
        if !cohort.join(".synthetic").exists() {
            assert!(!cohort.exists());
            for (id, root) in roots.iter().enumerate() {
                fs::create_dir_all(root).unwrap();
                for n in 0..if id == 0 { size - 74 } else { 26 } {
                    let dir = root.join((n / 1000).to_string());
                    if n % 1000 == 0 {
                        fs::create_dir(&dir).unwrap();
                    }
                    fs::File::create(dir.join(n.to_string())).unwrap();
                }
                for n in 0..72 {
                    fs::write(
                        root.join(format!("{n}.{}", if n < 70 { "tscn" } else { "docx" })),
                        b"junk",
                    )
                    .unwrap();
                }
                fs::File::create(root.join("large.bin"))
                    .unwrap()
                    .set_len(17 * 1024 * 1024)
                    .unwrap();
                fs::write(
                    root.join("scene.tscn"),
                    b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
                )
                .unwrap();
            }
            fs::write(cohort.join(".synthetic"), b"isolated").unwrap();
        }
        assert_eq!(fs::read(cohort.join(".synthetic")).unwrap(), b"isolated");
        let rounds = std::env::var("HHH_BENCH_ROUNDS")
            .ok()
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(if size >= 1_000_000 { 3 } else { 30 });
        for enabled in [false, true] {
            if std::env::var("HHH_BENCH_POLICY").is_ok_and(|p| p != enabled.to_string()) {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            for round in 0..rounds {
                let count = if round == 0 {
                    1
                } else {
                    [1, 2, 5, 10][round % 4]
                };
                let begin = Instant::now();
                let mut ts = Vec::new();
                for (i, root) in roots.iter().take(count).enumerate() {
                    let db = dir.path().join(format!("{i}.sqlite"));
                    if enabled && !db.exists() {
                        enable(root, &db);
                    }
                    let scope = Scope::new(root, &[]).unwrap();
                    let mut t = Tracker::start_selected_using(
                        root,
                        &db,
                        &[],
                        &scope.root_identity().unwrap(),
                        |_| Ok(KEY),
                    )
                    .unwrap();
                    t.prepare_recording().unwrap();
                    ts.push(t);
                }
                let mut ready = 0;
                let mut activation = 0;
                let mut first = 0;
                let mut started = vec![false; count];
                while !started.iter().all(|s| *s) {
                    for (i, t) in ts.iter_mut().enumerate() {
                        if started[i] {
                            continue;
                        }
                        t.tick(Duration::ZERO).unwrap();
                        assert!(t.issues().is_empty(), "{:?}", t.issues());
                        if t.prepared() {
                            if i == 0 {
                                ready = begin.elapsed().as_millis();
                                assert_eq!(t.inventory().unwrap()["counts"]["checked"], size);
                            }
                            let at = Instant::now();
                            t.activate_recording().unwrap();
                            t.bind_session(&format!("bench-{round}-{i}")).unwrap();
                            if i == 0 {
                                activation = at.elapsed().as_micros();
                            }
                            if first == 0 {
                                first = begin.elapsed().as_millis();
                            }
                            started[i] = true;
                        }
                    }
                    assert!(begin.elapsed().as_secs() < 900);
                    std::thread::sleep(Duration::from_millis(1));
                }
                let before = ts[0].rows().unwrap().len();
                // A reused fixture may already contain the previous run's
                // first save. Always make a real edit before timing detection.
                let scene = roots[0].join("scene.tscn");
                let mut body = format!(
                    "[gd_scene format=3]\n[node name=\"R{round}{enabled}\" type=\"Node\"]\n"
                );
                if fs::read_to_string(&scene).unwrap() == body {
                    body = body.replace("name=\"R", "name=\"S");
                }
                let at = Instant::now();
                fs::write(scene, body).unwrap();
                loop {
                    ts[0].tick(Duration::from_millis(4)).unwrap();
                    if ts[0].rows().unwrap().len() > before {
                        break;
                    }
                    assert!(at.elapsed().as_secs() < 10);
                    std::thread::sleep(Duration::from_millis(6));
                }
                println!(
                    "MATRIX {size} {enabled} {round} {count} {first} {ready} {activation} {}",
                    at.elapsed().as_millis()
                );
                for t in &mut ts {
                    t.release_inventory();
                }
            }
        }
    }
}

#[test]
fn skipped_rename_and_suggestions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir_all(root.join("node_modules")).unwrap();
    let db = tmp.path().join("r.sqlite");
    enable(&root, &db);
    fs::write(root.join("bad.tscn"), b"junk").unwrap();
    fs::write(root.join("node_modules/code.bin"), b"012345").unwrap();
    fs::write(root.join("node_modules/bad.tscn"), b"junk").unwrap();
    let mut t = start(&root, &db);
    t.prepare_recording().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !t.prepared() && Instant::now() < end {
        t.tick(Duration::from_millis(10)).unwrap()
    }
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    assert_eq!(t.inventory().unwrap()["byteTrackedSkipped"], 1);
    fs::rename(root.join("bad.tscn"), root.join("other.tscn")).unwrap();
    pump(std::slice::from_mut(&mut t), 3000);
    let v = catalog::report(&db, &Scope::new(&root, &[]).unwrap(), KEY, Query::default()).unwrap();
    assert_eq!(v["plus"], "0", "{v}");
    assert_eq!(v["minus"], "0");
    assert_eq!(v["totals"]["moved"], 1);
    assert_eq!(v["summary"]["suggested"], 1);
    assert_eq!(v["summary"]["bytes"], "6");
}

#[test]
fn skipped_restore_same_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("story");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("data.sqlite");
    enable(&root, &db);
    let file = root.join("a.tscn");
    let original = b"[gd_scene format=3]\n[node name=\"ok\" type=\"Node\"]\n";
    fs::write(&file, original).unwrap();
    let mut t = start(&root, &db);
    t.prepare_recording().unwrap();
    let at = Instant::now();
    while !t.prepared() {
        t.tick(Duration::from_millis(8)).unwrap();
        assert!(at.elapsed() < Duration::from_secs(20))
    }
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    for data in [b"junk".as_slice(), original.as_slice()] {
        fs::write(&file, data).unwrap();
        pump(std::slice::from_mut(&mut t), 2100);
    }
    let r = catalog::report(&db, &Scope::new(&root, &[]).unwrap(), KEY, Query::default()).unwrap();
    assert_eq!(r["net"], "0", "{r}");
    assert_eq!(r["totals"]["changed"], 2);
}

fn prepare_inventory(root: &Path, db: &Path) -> Tracker {
    let scope = Scope::new(root, &[]).unwrap();
    let mut t =
        Tracker::start_selected_using(root, db, &[], &scope.root_identity().unwrap(), |_| Ok(KEY))
            .unwrap();
    t.prepare_recording().unwrap();
    let end = Instant::now() + Duration::from_secs(12);
    while !t.prepared() && Instant::now() < end {
        t.tick(Duration::from_millis(6)).unwrap();
    }
    assert!(t.prepared(), "{:?}", t.issues());
    t
}

// A GUI app on macOS gets a temporary folder under /var -> /private/var.
#[cfg(unix)]
#[test]
fn records_folder_reached_through_a_link() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real");
    fs::create_dir(&real).unwrap();
    let linked = tmp.path().join("linked");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("story.tscn"), "[gd_scene format=3]\n").unwrap();
    let db = linked.join("store.sqlite");
    prepare_inventory(&root, &db).release_inventory();
    let scope = Scope::new(&root, &[]).unwrap();
    let r = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(r["summary"]["complete"], true, "{r}");
    assert_eq!(
        catalog::survey(&scope, &db, KEY, |_| false)
            .unwrap()
            .checked,
        1
    );
}

#[test]
fn reopened_inventory_tracks_only_first_live_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let db = temp.path().join("store.sqlite");
    fs::create_dir_all(&root).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    enable(&root, &db);
    let write = root.join("edit.bin");
    let deleted = root.join("delete.bin");
    let moved = root.join("source.bin");
    let gone = root.join("gone.bin");
    for file in [&write, &deleted, &moved, &gone] {
        fs::write(file, b"abcd").unwrap();
    }
    prepare_inventory(&root, &db).release_inventory();
    let when = fs::metadata(&write).unwrap().modified().unwrap();
    fs::write(&write, b"efgh").unwrap();
    fs::File::options()
        .write(true)
        .open(&write)
        .unwrap()
        .set_modified(when)
        .unwrap();
    fs::remove_file(&gone).unwrap();
    let mut t = prepare_inventory(&root, &db);
    let read = || catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(read()["rows"], serde_json::json!([]));
    t.activate_recording().unwrap();
    t.bind_session("new").unwrap();
    fs::write(&write, b"abcd").unwrap();
    fs::remove_file(&deleted).unwrap();
    fs::rename(&moved, root.join("destination.bin")).unwrap();
    fs::write(&gone, b"123456").unwrap();
    pump(std::slice::from_mut(&mut t), 2300);
    let r = read();
    assert_eq!(r["rows"].as_array().unwrap().len(), 4, "{r}");
    for kind in ["added", "changed", "moved", "deleted"] {
        assert_eq!(r["totals"][kind], 1, "{r}");
    }
    assert_eq!(r["net"], "2");
}

#[cfg(windows)]
#[test]
fn isolation_link_does_not_block_live_sibling_or_claim_coverage() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("db.sqlite");
    enable(&root, &db);
    let link = root.join("alias.rmeta");
    fs::write(&link, b"shared").unwrap();
    fs::hard_link(&link, tmp.path().join("external")).unwrap();
    let normal = root.join("plain.bin");
    fs::write(&normal, b"x").unwrap();
    let mut t = prepare_inventory(&root, &db);
    assert_eq!(t.inventory().unwrap()["untrackedOther"], 1);
    fs::write(&link, b"shared!").unwrap();
    pump(std::slice::from_mut(&mut t), 1600);
    assert!(t.prepared());
    t.activate_recording().unwrap();
    t.bind_session("test").unwrap();
    fs::write(normal, b"abc").unwrap();
    pump(std::slice::from_mut(&mut t), 850);
    let v = catalog::report(&db, &Scope::new(&root, &[]).unwrap(), KEY, Query::default()).unwrap();
    assert_eq!(v["net"], "2");
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
}
#[test]
fn isolation_policy_change_preserves_cache_but_reset_discards_it() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("db.sqlite");
    enable(&root, &db);
    fs::write(root.join("plain.bin"), b"abc").unwrap();
    prepare_inventory(&root, &db).release_inventory();
    let scope = Scope::new(&root, &[]).unwrap();
    catalog::report(
        &db,
        &scope,
        KEY,
        Query {
            policy: Some(Policy::default()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(db.with_extension("inventory").exists());
    prepare_inventory(&root, &db).release_inventory();
    let cached = rusqlite::Connection::open(db.with_extension("inventory"))
        .unwrap()
        .query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
        .unwrap();
    assert_eq!(cached, 1);
    catalog::report(
        &db,
        &scope,
        KEY,
        Query {
            reset: Some(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!db.with_extension("inventory").exists());
}

#[test]
fn isolation_park_reuses_pass_and_rebaselines_only_paused_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("work");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("db.sqlite");
    enable(&root, &db);
    #[cfg(windows)]
    let root = std::path::PathBuf::from(root.to_str().unwrap().replace('\\', "/"));
    let child = root.join("nested");
    fs::create_dir(&child).unwrap();
    let extra = child.join("song.wav");
    fs::write(&extra, b"123").unwrap();
    let scene = child.join("story.tscn");
    let save = |name: &str| {
        fs::write(
            &scene,
            format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
        )
        .unwrap()
    };
    save("initial");
    let mut t = prepare_inventory(&root, &db);
    let pass = || {
        rusqlite::Connection::open(db.with_extension("inventory"))
            .unwrap()
            .query_row("SELECT max(n) FROM pass", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let generation = pass();
    t.activate_recording().unwrap();
    t.bind_session("session").unwrap();
    t.park_recording().unwrap();
    save("paused");
    fs::write(&extra, b"123456789").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    pump(std::slice::from_mut(&mut t), 1600);
    assert!(t.prepared(), "{:?}", t.issues());
    t.activate_recording().unwrap();
    t.bind_session("session").unwrap();
    assert_eq!(generation, pass());
    save("resumed");
    fs::write(&extra, b"1234567890").unwrap();
    pump(std::slice::from_mut(&mut t), 2700);
    let rows = t.rows().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r["record"]["observation"]["source"] == "local_snapshot")
            .count(),
        1
    );
    let v = catalog::report(&db, &Scope::new(&root, &[]).unwrap(), KEY, Query::default()).unwrap();
    assert_eq!(v["net"], "1", "{v}");
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
}

fn set_time(path: &Path, time: std::time::SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}
fn before_1970(secs: u64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH - Duration::from_secs(secs)
}

#[test]
fn pre_epoch_file_does_not_mark_project_incomplete() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("archive");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    // Byte tracking samples the ordinary file too.
    enable(&root, &db);
    // A supported document and an ordinary file, one day and nine hours before 1970.
    let doc = root.join("old.docx");
    docx::write_docx(&doc, "Archived draft", "Archive");
    set_time(&doc, before_1970(86_400));
    let other = root.join("scan.bin");
    fs::write(&other, b"scan").unwrap();
    set_time(&other, before_1970(32_400));
    let mut t = prepare_inventory(&root, &db);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    let inventory = t.inventory().unwrap();
    assert_eq!(inventory["untrackedOther"], 0, "{inventory}");
    t.release_inventory();
    drop(t);
    // The reopened index verifies the same entries instead of failing on them.
    let t = prepare_inventory(&root, &db);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
}

#[test]
fn pre_epoch_other_file_with_byte_tracking_does_not_fail_tick() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("music");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    enable(&root, &db);
    let old = root.join("take.wav");
    fs::write(&old, vec![1; 512]).unwrap();
    set_time(&old, before_1970(86_400));
    let mut t = prepare_inventory(&root, &db);
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    fs::write(root.join("new.wav"), vec![2; 256]).unwrap();
    fs::write(&old, vec![3; 1024]).unwrap();
    set_time(&old, before_1970(3_600));
    pump(std::slice::from_mut(&mut t), 1500);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    let r = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(r["totals"]["added"], 1, "{r}");
    assert_eq!(r["totals"]["changed"], 1, "{r}");
    assert_eq!(r["net"], "768", "{r}");
}

fn summary(root: &Path, db: &Path) -> serde_json::Value {
    let q = Query {
        summary_only: Some(true),
        ..Default::default()
    };
    catalog::report(db, &Scope::new(root, &[]).unwrap(), KEY, q).unwrap()["summary"].clone()
}
fn pump_until(t: &mut Tracker, ms: u64, done: impl Fn(&Tracker) -> bool) {
    let end = Instant::now() + Duration::from_millis(ms);
    while !done(t) {
        assert!(Instant::now() < end, "{:?} {:?}", t.issues(), t.inventory());
        t.tick(Duration::from_millis(6)).unwrap();
    }
}

#[test]
fn hard_linked_document_does_not_block_preparation_or_claim_coverage() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("book");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    enable(&root, &db);
    let draft = root.join("draft.docx");
    let linked = root.join("linked.docx");
    let elsewhere = tmp.path().join("elsewhere.docx");
    docx::write_docx(&draft, "Draft", "Draft");
    docx::write_docx(&linked, "Shared", "Shared");
    fs::hard_link(&linked, &elsewhere).unwrap();
    let mut t = prepare_inventory(&root, &db);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    let inventory = t.inventory().unwrap();
    assert_eq!(inventory["unreadable"], 1, "{inventory}");
    assert_eq!(
        inventory["unreadablePaths"],
        serde_json::json!(["linked.docx"])
    );
    assert_eq!(inventory["incomplete"], false);
    // Coverage is not claimed while a document was skipped.
    let s = summary(&root, &db);
    assert_eq!(s["complete"], false, "{s}");
    assert_eq!(s["untracked"], 1, "{s}");
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    // A save through the link still cannot be opened. It adds no new block.
    docx::write_docx(&linked, "Shared edit", "Shared");
    docx::write_docx(&draft, "Draft edit", "Draft");
    pump(std::slice::from_mut(&mut t), 1500);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 1);
    let rows = t.rows().unwrap();
    assert!(rows.iter().any(|r| r["relative"] == "draft.docx"));
    assert!(rows.iter().all(|r| r["relative"] != "linked.docx"));
    // As a regular file again, its next save is recorded and the gap closes.
    fs::remove_file(&elsewhere).unwrap();
    docx::write_docx(&linked, "Own copy", "Shared");
    pump_until(&mut t, 8000, |t| t.unreadable().total == 0);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    pump_until(&mut t, 8000, |t| {
        t.rows()
            .unwrap()
            .iter()
            .any(|r| r["relative"] == "linked.docx")
    });
}

#[cfg(unix)]
#[test]
fn unreadable_document_is_reported_and_recovers_after_permission_change() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("book");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let draft = root.join("draft.docx");
    let closed = root.join("closed.docx");
    docx::write_docx(&draft, "Draft", "Draft");
    docx::write_docx(&closed, "Closed", "Closed");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&closed).is_ok() {
        // Permission bits do not apply to this user (for example root).
        return;
    }
    let mut t = prepare_inventory(&root, &db);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    let unreadable = t.unreadable();
    assert_eq!(unreadable.total, 1);
    assert_eq!(unreadable.files, [Path::new("closed.docx")]);
    assert_eq!(t.inventory().unwrap()["unreadable"], 1);
    // A notice for a file that still cannot be opened is not retried for
    // half a minute. It must not hold up readiness.
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o200)).unwrap();
    let noticed = Instant::now() + Duration::from_secs(3);
    while t.pending() == 0 && Instant::now() < noticed {
        t.tick(Duration::from_millis(6)).unwrap();
    }
    pump_until(&mut t, 4000, Tracker::prepared);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 1);
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    // The permission change itself is a change notice for the file.
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o644)).unwrap();
    pump_until(&mut t, 8000, |t| t.unreadable().total == 0);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(
        t.inventory().unwrap()["unreadablePaths"],
        serde_json::json!([])
    );
    t.release_inventory();
    drop(t);
    // A restart checks the whole folder again and claims coverage.
    let t = prepare_inventory(&root, &db);
    assert_eq!(t.unreadable().total, 0);
    assert_eq!(summary(&root, &db)["complete"], true);
}

#[test]
fn only_unreadable_documents_keep_the_pass_incomplete() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("book");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let mut outside = vec![];
    for name in ["one.docx", "two.docx"] {
        let doc = root.join(name);
        docx::write_docx(&doc, name, name);
        let copy = tmp.path().join(format!("outside-{name}"));
        fs::hard_link(&doc, &copy).unwrap();
        outside.push(copy);
    }
    // Ordinary files do not make the documents readable.
    fs::write(root.join("notes.bin"), b"notes").unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let mut t =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(KEY)
        })
        .unwrap();
    t.prepare_recording().unwrap();
    // Nothing could be opened. Report the folder, not two separate files.
    pump_until(&mut t, 8000, |t| !t.pass_issues().is_empty());
    assert_eq!(t.issues(), ["unopenable"]);
    assert!(t.file_issues().is_empty());
    assert_eq!(t.unreadable().total, 2);
    pump(std::slice::from_mut(&mut t), 300);
    assert!(!t.prepared());
    assert_eq!(t.issues(), ["unopenable"]);
    // One readable document is enough to record the project.
    fs::remove_file(&outside[0]).unwrap();
    docx::write_docx(&root.join("one.docx"), "Readable", "one");
    pump_until(&mut t, 8000, Tracker::prepared);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 1);
}

#[cfg(unix)]
#[test]
fn unreadable_folder_still_blocks_with_folder_code() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("book");
    let closed = root.join("chapters");
    fs::create_dir_all(&closed).unwrap();
    let db = tmp.path().join("record.sqlite");
    docx::write_docx(&root.join("draft.docx"), "Draft", "Draft");
    docx::write_docx(&closed.join("one.docx"), "One", "One");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&closed).is_ok() {
        // Permission bits do not apply to this user (for example root).
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let mut t =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(KEY)
        })
        .unwrap();
    t.prepare_recording().unwrap();
    pump_until(&mut t, 8000, |t| !t.pass_issues().is_empty());
    // A folder that cannot be listed is a folder problem with its own code.
    // Its documents are not file gaps, and the file code is not used.
    assert_eq!(t.issues(), ["folder_unavailable"]);
    assert!(t.file_issues().is_empty());
    assert_eq!(t.unreadable().total, 0);
    assert_eq!(t.inventory().unwrap()["incomplete"], true);
    pump(std::slice::from_mut(&mut t), 300);
    assert!(!t.prepared());
    assert_eq!(t.issues(), ["folder_unavailable"]);
    // With access restored, a fresh pass finishes and the code clears.
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    t.reconcile().unwrap();
    pump_until(&mut t, 8000, Tracker::prepared);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.inventory().unwrap()["incomplete"], false);
}

#[test]
fn vanished_document_during_enumeration_is_not_incomplete() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("book");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let kept = root.join("kept.tscn");
    fs::write(&kept, "[gd_scene format=3]\n").unwrap();
    let names: Vec<_> = (0..400)
        .map(|i| root.join(format!("scene-{i:03}.tscn")))
        .collect();
    for p in &names {
        fs::write(p, "[gd_scene format=3]\n").unwrap();
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let mut t =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(KEY)
        })
        .unwrap();
    // Delete while the first pass enumerates and opens the documents.
    let deleter = std::thread::spawn(move || {
        for p in names.iter().rev() {
            // Windows refuses while a reader holds the file without delete sharing.
            let end = Instant::now() + Duration::from_secs(5);
            while let Err(e) = fs::remove_file(p) {
                assert!(Instant::now() < end, "{e}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    });
    t.prepare_recording().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !t.prepared() {
        assert!(Instant::now() < end, "{:?} {:?}", t.issues(), t.inventory());
        t.tick(Duration::from_millis(6)).unwrap();
        assert!(
            !t.issues()
                .iter()
                .any(|e| matches!(*e, "unavailable" | "folder_unavailable")),
            "{:?}",
            t.issues()
        );
    }
    deleter.join().unwrap();
    pump(std::slice::from_mut(&mut t), 300);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.inventory().unwrap()["incomplete"], false);
    // Windows can keep a deleted name listed while another handle is open,
    // so only macOS can tell a deleted file from an unreadable one here.
    #[cfg(target_os = "macos")]
    assert_eq!(t.unreadable().total, 0);
    t.release_inventory();
    drop(t);
    let t = prepare_inventory(&root, &db);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 0);
    assert_eq!(t.inventory().unwrap()["counts"]["candidates"], 1);
}

#[test]
fn pre_epoch_files_never_stop_inventory_or_recording() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("archive");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    enable(&root, &db);
    let doc = root.join("letter.docx");
    docx::write_docx(&doc, "Dear", "Letter");
    set_time(&doc, before_1970(86_400));
    let scan = root.join("scan.bin");
    fs::write(&scan, b"scan").unwrap();
    set_time(&scan, before_1970(32_400));
    let mut t = prepare_inventory(&root, &db);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 0);
    assert_eq!(summary(&root, &db)["complete"], true);
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    // Saves keep the old time, as archive tools and some editors do.
    docx::write_docx(&doc, "Dear reader", "Letter");
    set_time(&doc, before_1970(86_400));
    fs::write(&scan, b"scanned").unwrap();
    set_time(&scan, before_1970(32_400));
    fs::rename(&scan, root.join("scan-1969.bin")).unwrap();
    pump_until(&mut t, 8000, |t| {
        t.rows()
            .unwrap()
            .iter()
            .any(|r| r["relative"] == "letter.docx")
    });
    pump(std::slice::from_mut(&mut t), 1200);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 0);
    let r = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(r["net"], "3", "{r}");
    t.release_inventory();
    drop(t);
    // Restart verifies the pre-1970 entries instead of failing on them.
    let t = prepare_inventory(&root, &db);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 0);
    assert_eq!(summary(&root, &db)["complete"], true);
}

#[test]
fn late_unreadable_document_does_not_block() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("book");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let draft = root.join("draft.docx");
    let notes = root.join("notes.docx");
    docx::write_docx(&draft, "Draft", "Draft");
    docx::write_docx(&notes, "Notes", "Notes");
    let mut t = prepare_inventory(&root, &db);
    assert_eq!(t.unreadable().total, 0);
    // A document linked into the folder after the first pass.
    let outside = tmp.path().join("outside.docx");
    docx::write_docx(&outside, "Outside", "Outside");
    fs::hard_link(&outside, root.join("linked.docx")).unwrap();
    pump_until(&mut t, 8000, |t| t.unreadable().total == 1);
    pump_until(&mut t, 8000, Tracker::prepared);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(
        t.inventory().unwrap()["unreadablePaths"],
        serde_json::json!(["linked.docx"])
    );
    // A full pass lists it as a gap too and keeps the project open.
    t.reconcile().unwrap();
    pump_until(&mut t, 8000, Tracker::prepared);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    assert_eq!(t.unreadable().total, 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // An indexed document that loses its read permission.
        fs::set_permissions(&notes, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&notes).is_err() {
            t.reconcile().unwrap();
            pump_until(&mut t, 8000, |t| t.prepared() && t.unreadable().total == 2);
            assert!(t.issues().is_empty(), "{:?}", t.issues());
            fs::set_permissions(&notes, fs::Permissions::from_mode(0o644)).unwrap();
            pump_until(&mut t, 8000, |t| t.unreadable().total == 1);
        } else {
            fs::set_permissions(&notes, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
    // Deleting the linked copy removes the gap.
    fs::remove_file(root.join("linked.docx")).unwrap();
    pump_until(&mut t, 8000, |t| t.unreadable().total == 0);
    pump_until(&mut t, 8000, Tracker::prepared);
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    t.activate_recording().unwrap();
}

/// R3: a save followed at once by a rename reports the old name to FSEvents
/// as created, renamed and modified. The trailing change notice queues a job
/// for a name that is gone. That job must never block recording as
/// "outside_scope", which the app shows as "select the folder again".
/// `setup` runs on the project folder, which holds subfolders `a` and `b`,
/// before the first document is written.
fn moves_never_leave_outside_scope(setup: impl FnOnce(&Path), path: impl Fn(usize) -> String) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("docs");
    for folder in ["a", "b"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    setup(&root);
    let db = tmp.path().join("r.sqlite");
    enable(&root, &db);
    let mut current = root.join(path(0));
    docx::write_docx(&current, "Draft 0", "Draft");
    let mut t = prepare_inventory(&root, &db);
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    for i in 1..=8 {
        docx::write_docx(&current, &format!("Draft {i}"), "Draft");
        let next = root.join(path(i));
        fs::rename(&current, &next).unwrap();
        current = next;
        let end = Instant::now() + Duration::from_millis(1200);
        while Instant::now() < end {
            t.tick(Duration::from_millis(8)).unwrap();
            assert!(
                !t.issues().contains(&"outside_scope"),
                "move {i}: {:?}",
                t.issues()
            );
        }
    }
    let end = Instant::now() + Duration::from_secs(8);
    while (!t.issues().is_empty() || t.pending() > 0) && Instant::now() < end {
        t.tick(Duration::from_millis(8)).unwrap();
    }
    assert!(t.issues().is_empty(), "{:?}", t.issues());
    let store = hhh_core::store::Store::open(&db, &root, KEY).unwrap();
    assert!(store.head(&path(8)).unwrap().is_some());
}

#[test]
fn rename_while_recording_never_leaves_outside_scope() {
    moves_never_leave_outside_scope(|_| {}, |i| format!("draft-{i}.docx"));
}

/// The old name may only be proven gone by listing its folder. A link or
/// other non-document entry beside it must not make that proof fail.
#[cfg(unix)]
#[test]
fn rename_beside_a_link_never_leaves_outside_scope() {
    moves_never_leave_outside_scope(
        |root| {
            let target = root.parent().unwrap().join("target.txt");
            fs::write(&target, "outside").unwrap();
            std::os::unix::fs::symlink(&target, root.join("link.txt")).unwrap();
        },
        |i| format!("draft-{i}.docx"),
    );
}

/// Moving a document to another subfolder leaves the same stale notice in
/// the folder it came from.
#[test]
fn move_across_folders_while_recording_never_leaves_outside_scope() {
    // Store::head looks up the exact relative name reported by the watcher.
    moves_never_leave_outside_scope(
        |_| {},
        |i| {
            format!(
                "{}{}draft.docx",
                ["a", "b"][i % 2],
                std::path::MAIN_SEPARATOR
            )
        },
    );
}

#[test]
fn interrupted_optional_files_are_rechecked_once_but_a_pause_is_silent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("index.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let report = |query| catalog::report(&db, &scope, KEY, query).unwrap();
    report(
        serde_json::from_value(serde_json::json!({
            "policy":{"enabled":true,"skip":true}, "local":{"formats":["txt"]}
        }))
        .unwrap(),
    );
    let edit = root.join("edit.txt");
    fs::write(&edit, b"one").unwrap();
    fs::write(root.join("same.txt"), b"same").unwrap();
    let mut t = prepare_inventory(&root, &db);
    t.activate_recording().unwrap();
    t.bind_session("before").unwrap();
    // Lose all pending notifications, just like a process killed after the write.
    drop(t);
    fs::write(&edit, b"two").unwrap();
    fs::write(root.join("first.txt"), b"new").unwrap();
    fs::write(root.join("same.txt"), b"same").unwrap();
    fs::create_dir(root.join("node_modules")).unwrap();
    fs::write(root.join("node_modules/ignored.txt"), b"skip").unwrap();
    let mut t = prepare_inventory(&root, &db);
    let before = report(Query::default());
    assert_eq!(before["rows"].as_array().unwrap().len(), 2, "{before}");
    for row in before["rows"].as_array().unwrap() {
        assert_eq!(
            row["local"]["state"],
            if row["path"] == "edit.txt" {
                "compared"
            } else {
                "baseline"
            },
            "{row}"
        );
        assert_eq!(row["source"], "rescan");
        assert!(row["session"].is_null());
        assert_eq!(row["kind"], "unknown");
        assert!(row["delta"].is_null());
        assert!(matches!(
            row["path"].as_str(),
            Some("edit.txt" | "first.txt")
        ));
    }
    t.activate_recording().unwrap();
    t.bind_session("after").unwrap();
    t.park_recording().unwrap();
    drop(t);
    fs::write(&edit, b"paused").unwrap();
    let mut t = prepare_inventory(&root, &db);
    assert_eq!(report(Query::default())["rows"], before["rows"]);
    t.activate_recording().unwrap();
    t.bind_session("last").unwrap();
    fs::write(&edit, b"paused!").unwrap();
    pump(std::slice::from_mut(&mut t), 1700);
    let after = report(Query::default());
    assert_eq!(after["rows"].as_array().unwrap().len(), 3);
    assert_eq!(after["rows"][0]["delta"], "1");
    assert_eq!(after["rows"][0]["local"]["state"], "compared");
}

#[test]
fn a_new_consent_revision_invalidates_interrupted_comparisons() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("index.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let select = |enabled| {
        catalog::report(
            &db,
            &scope,
            KEY,
            Query {
                policy: Some(Policy {
                    enabled,
                    skip: true,
                }),
                ..Query::default()
            },
        )
        .unwrap()
    };
    select(true);
    let mut t = prepare_inventory(&root, &db);
    t.activate_recording().unwrap();
    t.bind_session("active").unwrap();
    drop(t);
    select(false);
    fs::write(root.join("outside.txt"), b"private").unwrap();
    select(true);
    drop(prepare_inventory(&root, &db));
    assert_eq!(
        catalog::report(&db, &scope, KEY, Query::default()).unwrap()["through"],
        0
    );
}
