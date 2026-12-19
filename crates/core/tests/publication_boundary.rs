use hhh_core::project_record::project;
use serde_json::json;
#[test]
fn conflicting_basis_never_releases_a_delta_and_zero_is_real() {
    let mut row = json!({"analyzer":{"id":"hhh.docx","version":"1.0.0"},"schema_version":"1.0","observed_at":"2026-12-14T02:00:00+07:00","observation":{"format":"docx","source":"local_snapshot","state":"changed","changes":{"characters_added":1,"characters_removed":0},"limits":["local_comparison","missing_basis"]}});
    assert!(project(&row, false, "").is_err());
    // No known conflict is insufficient without a confirmed comparison.
    row["observation"]["limits"] = json!(["unavailable"]);
    assert!(project(&row, false, "").is_err());
    row["observation"]["limits"] = json!(["local_comparison"]);
    assert_eq!(
        project(&row, false, "").unwrap()["record"]["observation"]["changes"]["characters_removed"],
        0
    );
    assert_eq!(
        project(&row, false, &format!("a{}", "\u{301}".repeat(70000))),
        Err("too_large")
    );
    row["observation"]["limits"] = json!(["local_comparison", "unsupported"]);
    assert_eq!(project(&row, false, ""), Err("invalid_basis"));
    row["analyzer"]["id"] = json!("hhh.kra");
    row["observation"] = json!({"format":"kra","source":"local_snapshot","state":"changed","metrics":{"editor_seconds":123},"changes":{"composite_changed":false},"limits":["local_comparison"]});
    let view = project(&row, false, "").unwrap();
    assert_eq!(
        view["record"]["observation"]["changes"]["composite_changed"],
        false
    );
    assert!(view["record"]["observation"].get("metrics").is_none());
}

#[test]
fn rescan_dates_and_nested_identifiers_are_never_released() {
    use hhh_core::contract::validate_record;
    let row = json!({"schema_version":"1.0","analyzer":{"id":"hhh.docx","version":"1.0.0"},
        "analyzed_at":"2026-12-14T00:00:00Z","delivered_file_sha256":"f".repeat(64),
        "observation":{"format":"docx","source":"rescan","state":"standalone","limits":["unordered"],
        "metrics":{"characters":0},"date":"2025-12-01","date_source":"filesystem"}});
    let view = project(&row, false, "").unwrap();
    assert_eq!(view["record"]["observation"]["metrics"]["characters"], 0);
    for marker in ["2026", "2025", "filesystem", "sha256"] {
        assert!(!view.to_string().contains(marker));
    }
    assert_eq!(project(&row, true, ""), Err("no_observed_day"));
    let duplicate = row
        .to_string()
        .replace("\"characters\":0", "\"characters\":0,\"characters\":1");
    assert_eq!(validate_record(duplicate.as_bytes()), Err("invalid"));
    let mut unknown = row;
    unknown["observation"]["metrics"]["unapproved_path"] = json!("PRIVATE");
    assert!(project(&unknown, false, "").is_err());
}

#[test]
fn a_save_generation_and_its_instant_stay_out_of_every_record() {
    use hhh_core::{contract::validate_record, watch::Tracker};
    use std::time::{Duration, Instant};
    fn keys(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    out.push(key.clone());
                    keys(child, out);
                }
            }
            serde_json::Value::Array(items) => items.iter().for_each(|item| keys(item, out)),
            _ => {}
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("input");
    std::fs::create_dir(&root).unwrap();
    let scene = |name: &str| format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n");
    std::fs::write(root.join("story.tscn"), scene("first")).unwrap();
    let mut tracker = Tracker::with_key(&root, &tmp.path().join("history"), &[], [61; 32]).unwrap();
    tracker.reconcile().unwrap();
    assert_eq!(tracker.take_saved().unwrap().source, "rescan");
    std::fs::write(root.join("story.tscn"), scene("second")).unwrap();
    let start = Instant::now();
    let mut saved = None;
    while saved.is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        tracker.tick(Duration::from_millis(20)).unwrap();
        saved = tracker.take_saved();
    }
    let saved = saved.unwrap();
    assert_eq!(saved.source, "local_snapshot");
    assert!(saved.received.is_some() && saved.generation.is_some());
    let rows = tracker.rows().unwrap();
    let row = rows.iter().find(|row| row["id"] == saved.row).unwrap();
    let record = &row["record"];
    validate_record(record.to_string().as_bytes()).unwrap();
    let mut names = vec![];
    keys(row, &mut names);
    keys(&project(record, true, "").unwrap(), &mut names);
    for leak in ["received", "generation", "intent", "seq", "marker"] {
        assert!(!names.iter().any(|name| name.contains(leak)), "{leak}");
    }
}
