use hhh_core::export::verify;
use serde_json::json;
use std::io::Write;
#[test]
fn s92_independent_byte_check() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"She left the porch light on.").unwrap();
    let mut record: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/approved-docx.json"
    ))
    .unwrap();
    let r = &mut record["record"];
    r["delivered_file_sha256"] =
        json!("53bbfcd727cb7271af18ad1dfad72f9469eb30a2f3fbdd071695e2e88481987b");
    let raw = serde_json::to_vec(r).unwrap();
    let result = verify(&raw, Some(&file), None, None).unwrap();
    assert_eq!(result["changes"], "insufficient");
    assert_eq!(result["fingerprint"], "match");
    file.write_all(b"\n").unwrap();
    assert_eq!(
        verify(&raw, Some(&file), None, None).unwrap()["fingerprint"],
        "mismatch"
    );
}
#[test]
fn reject_invalid_record() {
    let approved: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/approved-docx.json"
    ))
    .unwrap();
    let raw = approved["record"].to_string();
    for tampered in [
        raw.replace("\"docx\"", "\"docx\",\"filename\":\"secret\""),
        raw.replace("\"docx\"", "\"docx\",\"format\":\"docx\""),
        raw.replace("\"docx\"", "\"docx\",\"metrics\":{\"characters\":11}"),
        raw.replace("2026-12-14", "2026-02-30"),
    ] {
        assert!(verify(tampered.as_bytes(), None, None, None).is_err());
    }
}
#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
#[test]
fn identical_bytes_are_not_evidence_of_a_property_change() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("same.docx");
    fixture::write_docx(&p, "light", "first");
    let file = std::fs::File::open(p).unwrap();
    let mut r: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/approved-docx.json"
    ))
    .unwrap();
    r["record"]["observation"]["changes"]["characters_added"] = json!(0);
    let raw = serde_json::to_vec(&r["record"]).unwrap();
    assert_eq!(
        verify(&raw, None, Some(&file), Some(&file)).unwrap()["changes"],
        "insufficient"
    );
}
