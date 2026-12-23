//! Run the host and its bounded child with the same entry point as the app.
//! libtest would consume --hhh-reader before the real child can start.
use hhh_core::{import::ImportBatch, reader, scope::Scope, store::Store, watch::Tracker};
use std::{
    fs,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [12; 32];

fn scene(i: usize, n: usize) -> Vec<u8> {
    if let Some(dir) = std::env::var_os("HHH_QA_GODOT_SCENES") {
        return fs::read(PathBuf::from(dir).join(format!("g{i}{n}.tscn"))).unwrap();
    }
    let mut s = format!("[gd_scene format=3]\n\n[node name=\"Sky{i}\" type=\"Node2D\"]\n");
    for j in 0..n {
        s.push_str(&format!(
            "\n[node name=\"Star{j}\" type=\"Node2D\" parent=\".\"]\n"
        ));
    }
    s.into_bytes()
}

fn live_and_rescan() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history.sqlite");
    let open = || Tracker::with_key(&root, &db, &[], KEY).unwrap();
    let mut tracker = open();
    let mut failures = Vec::new();
    for n in 0..3 {
        for i in 0..3 {
            fs::write(root.join(format!("real{i}.tscn")), scene(i, n)).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while tracker.rows().unwrap().len() < 3 * (n + 1) {
            tracker.tick(Duration::from_millis(50)).unwrap();
            assert!(Instant::now() < deadline, "timeout in wave {n}");
        }
        let rows = tracker.rows().unwrap();
        assert_eq!(rows.len(), 3 * (n + 1));
        for i in 0..3 {
            let name = format!("real{i}.tscn");
            let mut file_rows = rows.iter().filter(|v| v["relative"] == name);
            let obs = &file_rows.nth(n).unwrap()["record"]["observation"];
            assert_eq!(obs["source"], "local_snapshot");
            let value = if n == 0 {
                &obs["metrics"]["nodes"]
            } else {
                &obs["changes"]["nodes_net_change"]
            };
            if value != 1 {
                failures.push((i, n));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "missing/incorrect node values (file, wave): {failures:?}"
    );
    let row = tracker.rows().unwrap().pop().unwrap();
    let id = row["id"].as_i64().unwrap();
    let name = row["relative"].as_str().unwrap();
    let task = tracker.inspection(name, id).unwrap();
    assert_eq!(task.analyze().unwrap()["metrics"]["nodes"], 3);
    tracker.verify_inspection(&task, id).unwrap();
    assert!(tracker.inspection(name, id - 1).is_err());
    drop(tracker);
    assert_eq!(task.analyze(), Err("cancelled"));
    fs::write(root.join("real0.tscn"), scene(0, 0)).unwrap();
    fs::write(
        root.join("broken.tscn"),
        "[gd_scene format=3]\n[node name=\"X\" type=\"Node\"]\nx=[1,\n",
    )
    .unwrap();
    let mut resumed = open();
    resumed.reconcile().unwrap();
    let rows = resumed.rows().unwrap();
    assert_eq!(rows.len(), 11);
    for row in &rows[9..] {
        let o = &row["record"]["observation"];
        assert_eq!(o["source"], "rescan");
        if row["relative"] == "broken.tscn" {
            assert!(o.get("metrics").is_none() && o.get("changes").is_none());
            assert!(
                o["limits"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == "damaged")
            );
        } else {
            assert_eq!(row["relative"], "real0.tscn");
            assert_eq!(o["changes"]["nodes_net_change"], -2);
        }
    }
    // A version without a readable comparison basis must not create a
    // fictitious +3 on the next successful read.
    fs::write(root.join("broken.tscn"), scene(0, 2)).unwrap();
    resumed.reconcile().unwrap();
    let repaired = resumed.rows().unwrap();
    assert_eq!(&repaired[..11], rows.as_slice());
    assert_eq!(repaired.len(), 12);
    let obs = &repaired[11]["record"]["observation"];
    assert_eq!(obs["state"], "changed");
    assert_eq!(obs["metrics"]["nodes"], 3);
    assert!(obs.get("changes").is_none());
    assert!(
        obs["limits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "missing_basis")
    );
}

fn historical() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history.sqlite");
    fs::write(root.join("early.tscn"), scene(0, 0)).unwrap();
    fs::write(root.join("late.tscn"), scene(0, 2)).unwrap();
    let selected = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let mut batch = ImportBatch::open(&root, &db, KEY, &[], &selected).unwrap();
    while batch.step().unwrap() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(batch.report.new_versions, 2);
    drop(batch);
    let mut store = Store::open(&db, &root, KEY).unwrap();
    let a = store.head("early.tscn").unwrap().unwrap().id;
    let b = store.head("late.tscn").unwrap().unwrap().id;
    assert_eq!(
        store.confirm_edge(a, b).unwrap()["changes"]["nodes_net_change"],
        2
    );
}

#[path = "support/reader_contract.rs"]
mod reader_contract;

#[path = "support/matrix.rs"]
mod matrix;
fn main() -> ExitCode {
    if let Some(exit) = reader_contract::child() {
        return exit;
    }
    if let Some(exit) = reader::start() {
        return exit;
    }
    reader_contract::isolation();
    project_formats::run();
    project_formats::work_saves(None, false);
    project_formats::work_saves(None, true);
    if let Some(dir) = std::env::var_os("HHH_QA_LARGE_SAMPLES") {
        project_formats::large_saves(std::path::Path::new(&dir));
    }
    if let Some(dir) = std::env::var_os("HHH_QA_MODERN_SAMPLES") {
        project_formats::work_saves(Some(std::path::Path::new(&dir)), true);
    }
    if let Some(dir) = std::env::var_os("HHH_QA_EDIT_SAMPLES") {
        project_formats::work_saves(Some(std::path::Path::new(&dir)), false);
    }
    if let Some(dir) = std::env::var_os("HHH_QA_PROJECT_SAMPLES") {
        project_formats::native_samples(std::path::Path::new(&dir));
    }
    #[cfg(any(windows, target_os = "macos"))]
    optional_samples::automatic();
    if let Some(dir) = std::env::var_os("HHH_QA_FAULT_SAMPLES") {
        matrix::replay(dir.into());
    }
    live_and_rescan();
    historical();
    #[cfg(target_os = "macos")]
    scene_references();
    println!("Reader host: 9 live saves, rescan, broken scene and historical link passed");
    ExitCode::SUCCESS
}

#[cfg(target_os = "macos")]
fn scene_references() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("grant");
    fs::create_dir(&root).unwrap();
    let name = "main.tscn";
    let scene_text = |paths: &[&str]| {
        let mut source = String::from("[gd_scene format=3]\n");
        for (i, path) in paths.iter().enumerate() {
            source.push_str(&format!(
                "[ext_resource type=\"PackedScene\" id=\"{i}\" path=\"res://{path}\"]\n"
            ));
        }
        source + "[node name=\"root\" type=\"Node\"]\n"
    };
    fs::write(root.join("child.tscn"), scene_text(&[name])).unwrap();
    fs::write(root.join("hidden.tscn"), scene(0, 0)).unwrap();
    fs::write(
        root.join(name),
        scene_text(&[
            "child.tscn",
            "../escape.tscn",
            "hidden.tscn",
            "hard.tscn",
            "CHILD.tscn",
            name,
        ]),
    )
    .unwrap();
    let mut tracker =
        Tracker::with_key(&root, &tmp.path().join("db"), &["hidden.tscn".into()], KEY).unwrap();
    tracker.reconcile().unwrap();
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 2);
    let id = rows.iter().find(|r| r["relative"] == name).unwrap()["id"]
        .as_i64()
        .unwrap();
    assert!(
        tracker
            .inspection(name, id)
            .unwrap()
            .analyze()
            .unwrap()
            .get("references")
            .is_none()
    );
    let outside = tmp.path().join("outside.tscn");
    fs::write(&outside, scene(0, 0)).unwrap();
    fs::hard_link(&outside, root.join("hard.tscn")).unwrap();
    fs::write(root.join("project.godot"), "").unwrap();
    let task = tracker.inspection(name, id).unwrap();
    let report = task.analyze().unwrap();
    tracker.verify_inspection(&task, id).unwrap();
    assert_eq!(
        report["references"],
        serde_json::json!({"resolved":1,"unresolved":5,"partial":false})
    );
    assert!(!report.to_string().contains("child"));
    assert_eq!(tracker.rows().unwrap(), rows);
    fs::write(root.join("new.tmp"), scene_text(&[name])).unwrap();
    fs::rename(root.join("new.tmp"), root.join("child.tscn")).unwrap();
    assert_eq!(tracker.verify_inspection(&task, id), Err("stale"));
    let task = tracker.inspection(name, id).unwrap();
    fs::write(root.join("child.tscn"), scene(0, 1)).unwrap();
    tracker.reconcile().unwrap();
    let after = tracker.rows().unwrap();
    assert_eq!(after.len(), 3);
    assert_eq!(after.iter().filter(|r| r["relative"] == name).count(), 1);
    assert!(
        after
            .iter()
            .all(|r| r["record"].get("references").is_none())
    );
    fs::rename(root.join("child.tscn"), root.join("other.tscn")).unwrap();
    assert_eq!(tracker.verify_inspection(&task, id), Err("stale"));
    fs::write(root.join(name), scene_text(&["other.tscn"; 257])).unwrap();
    tracker.reconcile().unwrap();
    let rows = tracker.rows().unwrap();
    let next = rows.iter().rev().find(|r| r["relative"] == name).unwrap()["id"]
        .as_i64()
        .unwrap();
    let task = tracker.inspection(name, next).unwrap();
    assert_eq!(
        task.analyze().unwrap()["references"],
        serde_json::json!({"resolved":256,"unresolved":0,"partial":true})
    );
    drop(tracker);
    assert_eq!(task.analyze(), Err("cancelled"));
}

#[path = "support/project_formats.rs"]
mod project_formats;

#[cfg(any(windows, target_os = "macos"))]
#[path = "support/optional_samples.rs"]
mod optional_samples;
