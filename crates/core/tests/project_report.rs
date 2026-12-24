use hhh_core::report::{project_rows, validate_report};
use serde_json::json;

#[test]
fn allow_zero_save_session() {
    let sample: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/project-report/small.json")).unwrap();
    validate_report(&sample).unwrap();
    let mut bad = sample.clone();
    bad["files"] = json!([{"id":"F01","path":"/private"}]);
    assert!(validate_report(&bad).is_err());
    let mut bad = sample.clone();
    bad["intervals"][0]["sessionId"] = json!("S02");
    assert!(validate_report(&bad).is_err());
    let mut bad = sample;
    bad["totals"]["workMs"] = json!(0);
    assert!(validate_report(&bad).is_err());
}
#[test]
fn private_fields_and_corrections_are_not_exported() {
    let r = json!({"id":1,"relative":"hidden.docx","record":{"schema_version":"1.0","analyzer":{"id":"hhh.docx","version":"1.0.0"},"observed_at":"2026-01-01T00:00:00Z","observation":{"format":"docx","state":"baseline","source":"local_snapshot","limits":["baseline"],"metrics":{"characters":32}}},"detail_v2":{"private":"secret"}});
    let mut b = r.clone();
    b["id"] = json!(2);
    b["correction"] = json!("separated");
    let mut d = r.clone();
    d["id"] = json!(3);
    d["previous"] = json!(2);
    let (files, events, ids, corrected) = project_rows(&[r, b, d], &Default::default()).unwrap();
    assert_eq!(corrected, 1);
    assert_eq!(ids.len(), 2);
    assert_eq!(events.len(), 2);
    assert!(events[1]["previousId"].is_null());
    assert_eq!(events[0]["measurements"][0]["value"], 32);
    let safe = json!([files, events]).to_string();
    assert!(!safe.contains("hidden") && !safe.contains("secret"));
}
#[test]
fn revoke_capture_or_rotate_permission_invalidates_preview() {
    use hhh_core::{store::Store, watch::Tracker};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("art");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("db");
    let key = [77; 32];
    let _tracker = Tracker::with_key(&root, &db, &[], key).unwrap();
    let mut writer = Store::open(&db, &root, key).unwrap();
    let mut reader = Store::open(&db, &root, key).unwrap();
    writer.set_capture(true).unwrap();
    let initial = reader.report_history(true).unwrap();
    writer.set_capture(false).unwrap();
    assert_ne!(reader.report_history(true).unwrap().policy, initial.policy);
    assert!(
        reader
            .finish_report(initial.generation, || panic!("must not save"))
            .is_err()
    );
    writer.set_capture(true).unwrap();
    assert_ne!(reader.report_history(true).unwrap().policy, initial.policy);
}

#[test]
fn report_groups_repeated_saves_without_inventing_comparison_links() {
    let row = |id, relative| json!({"id":id,"relative":relative,"record":{"schema_version":"1.0","analyzer":{"id":"hhh.docx","version":"1.0.0"},"observed_at":"2026-01-01T00:00:00Z","observation":{"format":"docx","state":"baseline","source":"local_snapshot","limits":["baseline"],"metrics":{"characters":id}}}});
    let rows = [
        row(1, "private/a.docx"),
        row(2, "b/a.docx"),
        row(3, "private/a.docx"),
    ];
    let (files, events, _, _) = project_rows(&rows, &Default::default()).unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["fileId"], events[2]["fileId"]);
    assert_eq!(events[2]["sequence"], 2);
    assert!(events[2]["previousId"].is_null());
    assert!(!json!([events, files]).to_string().contains("private"));
}
