use hhh_core::{
    probe::{Probe::*, probe},
    watch::Tracker,
};
use std::{
    fs,
    io::{Seek, Write},
};

fn check(extension: &str, bytes: &[u8]) -> hhh_core::probe::Probe {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(bytes).unwrap();
    let pos = file.stream_position().unwrap();
    let result = probe(&file, extension);
    assert_eq!(file.stream_position().unwrap(), pos);
    result
}

#[test]
fn nine_truncated_headers_do_not_create_versions_and_recovery_is_observed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let mut tracker = Tracker::with_key(&root, &temp.path().join("test.db"), &[], [8; 32]).unwrap();
    for ext in ["dwg", "blend", "rpp"] {
        for i in 0..3 {
            let header = match ext {
                "dwg" => format!("AC10{numeric:02}", numeric = 30 + i),
                "blend" => format!("BLENDER-v40{i}"),
                _ => format!("<REAPER_PROJECT 0.{i}\n"),
            };
            fs::write(root.join(format!("{i}.{ext}")), header).unwrap();
        }
    }
    tracker.reconcile().unwrap();
    assert_eq!(tracker.rows().unwrap().len(), 0);
    assert_eq!(tracker.issues(), vec!["damaged"; 9]);
    for v in ["first", "second"] {
        for i in 0..3 {
            for (ext, body) in [
                ("dwg", format!("AC1032{v}")),
                ("blend", format!("BLENDER-v405{v}")),
                ("rpp", format!("<REAPER_PROJECT 0.1\n NAME \"{v}\"\n>\n")),
            ] {
                fs::write(root.join(format!("{i}.{ext}")), body).unwrap();
            }
        }
        tracker.reconcile().unwrap();
    }
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 18);
    for row in &rows {
        let obs = &row["record"]["observation"];
        assert!(
            obs["limits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "format_unconfirmed")
        );
        assert!(obs.get("metrics").is_none() && obs.get("changes").is_none());
    }
    assert_eq!(
        rows.iter()
            .filter(|row| row["record"]["observation"]["state"] == "changed")
            .count(),
        9
    );
}

#[test]
fn header_boundaries_wrappers_and_bounded_project_scan() {
    for (ext, bytes, expected) in [
        ("dwg", b"AC103".as_slice(), Mismatch),
        ("dwg", b"AC1032", Damaged),
        ("dwg", b"AC1032\0", Unconfirmed),
        ("blend", b"BLENDER-v40", Damaged),
        ("blend", b"BLENDER-v405", Damaged),
        ("blend", b"BLENDER-v405X", Unconfirmed),
        ("blend", b"BLENDER17-01v0500", Unconfirmed),
        ("blend", b"\x1f\x8b\x08\0\0\0\0\0\0\0", Unconfirmed),
        ("blend", b"\x28\xb5\x2f\xfd", Unconfirmed),
        ("rpp", b"<REAPER_PROJECT", Damaged),
        ("rpp", b"<REAPER_PROJECT\n<TRACK\n>", Damaged),
        ("rpp", b"<REAPER_PROJECT\n>\n>", Damaged),
        (
            "rpp",
            b"\xef\xbb\xbf<REAPER_PROJECT 0.1\r\n  <TRACK\r\n NAME \"> <\"\r\n >\r\n>",
            Unconfirmed,
        ),
    ] {
        assert_eq!(check(ext, bytes), expected, "{ext}");
    }
    let nested = format!("<REAPER_PROJECT\n{}", "<TRACK\n".repeat(256));
    assert_eq!(check("rpp", nested.as_bytes()), Limited);
    let long = format!("<REAPER_PROJECT\n{}\n>", "z".repeat(65536));
    assert_eq!(check("rpp", long.as_bytes()), Limited);
}

#[test]
fn import_separates_damage_from_limited_content_free_versions() {
    use hhh_core::{import::ImportBatch, scope::Scope, store::Store};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let db = temp.path().join("test.db");
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    fs::write(root.join("cut.dwg"), b"AC1032").unwrap();
    fs::write(root.join("cut.blend"), b"BLENDER-v405").unwrap();
    fs::write(root.join("cut.rpp"), b"<REAPER_PROJECT 0.1\n").unwrap();
    let mut large = fs::File::create(root.join("large.rpp")).unwrap();
    large.write_all(b"<REAPER_PROJECT 0.1\n").unwrap();
    large.set_len(8 * 1024 * 1024 + 1).unwrap();
    drop(large);
    let mut batch = ImportBatch::open(&root, &db, [7; 32], &[], &id).unwrap();
    while batch.step().unwrap() {}
    assert_eq!(batch.report.new_versions, 1);
    assert_eq!(batch.report.reasons["damaged"], 3);
    let store = Store::open(&db, &root, [7; 32]).unwrap();
    let rows = store.rows().unwrap();
    let limits = rows[0]["record"]["observation"]["limits"]
        .as_array()
        .unwrap();
    for reason in ["limited", "format_unconfirmed"] {
        assert!(limits.iter().any(|v| v == reason));
    }
}

#[test]
fn broken_package_and_exhausted_directory_budget_are_distinct() {
    use zip::{ZipWriter, write::SimpleFileOptions};
    for ext in ["docx", "xlsx", "pptx", "kra", "hwpx"] {
        assert_eq!(check(ext, b"PK\x03\x04"), Damaged);
    }
    let mut writer = ZipWriter::new(tempfile::tempfile().unwrap());
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for name in ["[Content_Types].xml", "word/document.xml"] {
        writer.start_file(name, opts).unwrap();
    }
    let padding = "a".repeat(1024);
    for i in 0..8200 {
        writer.start_file(format!("{i}/{padding}"), opts).unwrap();
    }
    let mut file = writer.finish().unwrap();
    let pos = file.stream_position().unwrap();
    assert_eq!(probe(&file, "docx"), Limited);
    assert_eq!(file.stream_position().unwrap(), pos);
}

#[test]
fn wrong_container_is_not_reported_as_a_corrupt_document() {
    use hhh_core::{import::ImportBatch, scope::Scope};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("wrong.docx"), b"%PDF-1.7").unwrap();
    fs::write(root.join("short.docx"), b"PK\x03\x04").unwrap();
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let mut live = Tracker::with_key(&root, &dir.path().join("live.db"), &[], [1; 32]).unwrap();
    live.reconcile().unwrap();
    let mut reasons = live.issues();
    reasons.sort_unstable();
    assert_eq!(reasons, vec!["damaged", "mismatch"]);
    assert!(live.rows().unwrap().is_empty());
    let mut batch =
        ImportBatch::open(&root, &dir.path().join("import.db"), [2; 32], &[], &id).unwrap();
    while batch.step().unwrap() {}
    assert_eq!(batch.report.reasons["mismatch"], 1);
    assert_eq!(batch.report.reasons["damaged"], 1);
    assert_eq!(batch.report.new_versions, 0);
}

#[test]
fn genuine_and_unrelated_gzip_payloads_never_prove_the_editor_format() {
    use flate2::{Compression, write::GzEncoder};
    for payload in [
        b"BLENDER-v405sample".as_slice(),
        b"<PremiereData/>",
        b"unrelated data",
    ] {
        let mut compressed = GzEncoder::new(Vec::new(), Compression::fast());
        compressed.write_all(payload).unwrap();
        let bytes = compressed.finish().unwrap();
        for ext in ["blend", "prproj"] {
            assert_eq!(check(ext, &bytes), Unconfirmed);
        }
        assert_eq!(check("dwg", &bytes), Mismatch);
    }
}
