use super::*;
#[test]
fn reject_invalid_reference() {
    assert!(reference(Some("a".repeat(63))).is_err());
    assert!(reference(Some("A".repeat(64))).is_ok());
    assert!(reference(Some("z".repeat(64))).is_err());
}
#[test]
fn no_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    std::fs::write(&path, b"original").unwrap();
    assert!(save_new(stage(&path, b"replacement").unwrap(), &path).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"original");
}
#[test]
fn stale_preview_cannot_issue() {
    assert_ne!(lease(b"1", &json!("ask")), lease(b"2", &json!("ask")));
    assert_ne!(lease(b"1", &json!("ask")), lease(b"1", &json!("never")));
}
#[test]
fn real_packaged_worker() {
    let Some(path) = std::env::var_os("HHH_TEST_REPORT_HELPER") else {
        return;
    };
    let dir = private_dir().unwrap();
    let report: Value = serde_json::from_str(include_str!(
        "../../../../../fixtures/project-report/small.json"
    ))
    .unwrap();
    hhh_core::report::validate_report(&report).unwrap();
    let run = |action: &str, input: Value| {
        worker::run(
            Path::new(&path),
            dir.path(),
            action,
            input.to_string().into_bytes(),
            &AtomicBool::new(false),
        )
        .unwrap()
    };
    assert_eq!(
        run("render", json!({"report":report,"images":{}}))["pages"],
        1
    );
    assert!(
        run("preview", json!({"page":1}))["image"]
            .as_str()
            .unwrap()
            .starts_with("iVBOR")
    );
    assert_eq!(run("sign", json!({}))["ok"], true);
    assert_eq!(run("verify", json!({}))["signature"], "intact");
    let path = dir.path().join("signed.pdf");
    let mut bytes = read_pdf(&path).unwrap();
    assert!(bytes.starts_with(&read_pdf(&dir.path().join("draft.pdf")).unwrap()));
    bytes.push(32);
    fs::write(path, bytes).unwrap();
    assert_ne!(run("verify", json!({}))["signature"], "intact");
}
