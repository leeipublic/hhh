//! AT18 / S92. Verify independently of the encrypted store and its token cache.
#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;

use hhh_core::{
    export::{create, verify},
    project_record::project,
};
use serde_json::json;
use std::fs::File;

#[test]
fn a_changed_delivery_missing_comparison_and_unsupported_reader_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let make = |name: &str, body: &str| {
        let p = dir.path().join(name);
        fixture::write_docx(&p, body, "private-title");
        File::open(p).unwrap()
    };
    let before = make("before.docx", "private-paragraph");
    let delivered = make("delivered.docx", "private-paragraph!");
    let amended = make("line-break.docx", "private-paragraph!\n");
    let record = create(Some(&before), &delivered, true).unwrap();
    let raw = serde_json::to_vec_pretty(&record).unwrap();
    let check = |data: &[u8], prior, current: &File| {
        verify(data, Some(current), prior, Some(current)).unwrap()
    };
    let good = check(&raw, Some(&before), &delivered);
    assert_eq!(good["fingerprint"], "match");
    assert_eq!(good["changes"], "match");
    assert_eq!(
        good["record"]["observation"]["changes"]["characters_added"],
        1
    );
    let changed = check(&raw, Some(&before), &amended);
    assert_eq!(changed["fingerprint"], "mismatch");
    assert_eq!(changed["changes"], "mismatch");
    let missing = check(&raw, None, &delivered);
    assert_eq!(missing["fingerprint"], "match");
    assert_eq!(missing["changes"], "insufficient");

    let mut future = record.clone();
    future["analyzer"]["version"] = json!("2.0.0");
    let unsupported = check(
        &serde_json::to_vec(&future).unwrap(),
        Some(&before),
        &delivered,
    );
    assert_eq!(unsupported["fingerprint"], "match");
    assert_eq!(unsupported["changes"], "unsupported");
    future["schema_version"] = json!("2.0");
    let unknown = check(
        &serde_json::to_vec(&future).unwrap(),
        Some(&before),
        &delivered,
    );
    assert_eq!(unknown["schema"], "unsupported");
    assert!(unknown.get("record").is_none());
    assert_eq!(project(&future, false, ""), Err("unsupported"));

    let projection = project(&record, false, "").unwrap();
    let output = projection.to_string();
    for secret in [
        "private-",
        "revision_marks",
        "delivered_file_sha256",
        record["delivered_file_sha256"].as_str().unwrap(),
    ] {
        assert!(!output.contains(secret));
    }
    assert_eq!(
        projection["record"]["observation"]["changes"],
        record["observation"]["changes"]
    );
}
