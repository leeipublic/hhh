use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const APPROVED: &str = "She left the porch light on.";

fn hhh(dir: &Path, args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_hhh"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        for private in ["private", "She left", "secret-title", "porch"] {
            assert!(!text.contains(private));
        }
    }
    output
}

fn result(dir: &Path, args: &[&str], code: i32) -> Value {
    let output = hhh(dir, args);
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn s92_delivered_file_checks_exact_bytes_only() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let record = json!({
        "schema_version":"1.0",
        "analyzer":{"id":"hhh.docx","version":"1.0.0"},
        "observation":{
            "source":"local_snapshot","format":"docx","state":"changed",
            "changes":{"characters_added":6,"characters_removed":0},
            "limits":["local_comparison"]
        },
        "delivered_file_sha256":"53bbfcd727cb7271af18ad1dfad72f9469eb30a2f3fbdd071695e2e88481987b"
    });
    fs::write(dir.join("record.json"), record.to_string()).unwrap();
    let args = ["verify", "record.json", "--file", "private.txt"];
    fs::write(dir.join("private.txt"), APPROVED).unwrap();
    let verified = result(dir, &args, 0);
    assert_eq!(verified["record"], record);
    assert_eq!(verified["schema"], "match");
    assert_eq!(verified["fingerprint"], "match");
    assert_eq!(verified["changes"], "insufficient");

    fs::write(dir.join("private.txt"), format!("{APPROVED}\n")).unwrap();
    let changed = result(dir, &args, 1);
    assert_eq!(changed["fingerprint"], "mismatch");
    assert_eq!(changed["changes"], "insufficient");
}

#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;

#[test]
fn s70_offline_export_and_independent_verification() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let before = "private 전.docx";
    let after = "private 후.DOCX";
    fixture::write_docx(&dir.join(before), "She left the light on.", "secret-title");
    fixture::write_docx(&dir.join(after), APPROVED, "secret-title");
    let standalone = result(dir, &["export", "--after", after], 0);
    assert!(standalone.get("delivered_file_sha256").is_none());
    assert!(standalone["observation"].get("changes").is_none());

    let path = dir.join("record.json");
    fs::write(&path, standalone.to_string()).unwrap();
    let single = result(
        dir,
        &["verify", "record.json", "--after", after, "--file", after],
        0,
    );
    assert_eq!(single["record"], standalone);
    assert_eq!(single["characters"], "match");
    assert_eq!(single["revision_marks"], "match");
    assert_eq!(single["changes"], "insufficient");
    assert_eq!(single["fingerprint"], "insufficient");

    let mut record = result(
        dir,
        &[
            "export",
            "--after",
            after,
            "--before",
            before,
            "--include-fingerprint",
        ],
        0,
    );
    assert_eq!(
        record["observation"]["changes"],
        json!({"characters_added":6,"characters_removed":0})
    );
    assert_eq!(record["delivered_file_sha256"].as_str().unwrap().len(), 64);

    fs::write(&path, record.to_string()).unwrap();
    let schema = result(dir, &["verify", "record.json"], 0);
    assert_eq!(schema["record"], record);
    assert_eq!(schema["schema"], "match");
    assert_eq!(schema["fingerprint"], "insufficient");
    assert_eq!(schema["changes"], "insufficient");

    let args = [
        "verify",
        "record.json",
        "--before",
        before,
        "--after",
        after,
        "--file",
        after,
    ];
    let checked = result(dir, &args, 0);
    assert_eq!(checked["changes"], "match");
    assert_eq!(checked["fingerprint"], "match");

    record["observation"]["changes"]["characters_added"] = json!(5);
    fs::write(&path, record.to_string()).unwrap();
    let changed = result(dir, &args, 1);
    assert_eq!(changed["changes"], "mismatch");
    assert_eq!(changed["fingerprint"], "match");
}

#[test]
fn rejects_invalid_arguments_and_inputs_without_echoing_them() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let doc = "private.docx";
    fixture::write_docx(&dir.join(doc), APPROVED, "secret-title");
    fs::write(dir.join("private.json"), b"{\"private\":true}").unwrap();

    for args in [
        &["export"][..],
        &["export", "--before", doc],
        &["export", "--after", "missing-private.docx"],
        &["export", "--after", doc, "--after", doc],
        &["export", "--after", doc, "--private"],
        &[
            "export",
            "--after",
            doc,
            "--include-fingerprint",
            "--include-fingerprint",
        ],
        &["export", "--after", doc, "--file", doc],
        &["verify", "private.json"],
    ] {
        let output = hhh(dir, args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn checks_raw_record_size_including_trailing_whitespace() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let sample: Value = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/approved-docx.json"
    ))
    .unwrap();
    let mut raw = sample["record"].to_string().into_bytes();
    raw.resize(128 * 1024, b' ');
    fs::write(dir.join("record.json"), &raw).unwrap();
    assert_eq!(
        result(dir, &["verify", "record.json"], 0)["schema"],
        "match"
    );

    raw.push(b' ');
    fs::write(dir.join("record.json"), &raw).unwrap();
    let oversized = hhh(dir, &["verify", "record.json"]);
    assert_eq!(oversized.status.code(), Some(2));
    assert!(oversized.stdout.is_empty());
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("128 KiB"));
}
#[test]
fn local_tracking_commands_are_discoverable() {
    let temp = tempfile::tempdir().unwrap();
    let help = hhh(temp.path(), &["--help"]);
    let usage = String::from_utf8(help.stdout).unwrap();
    for command in ["hhh watch", "hhh history"] {
        assert!(usage.contains(command))
    }
}
