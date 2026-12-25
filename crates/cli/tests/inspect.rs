use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn local_details_never_include_source_identifiers_or_resolve_links() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_hhh"))
            .arg("inspect")
            .arg(&root)
            .args(args)
            .output()
            .unwrap()
    };
    let scene = "[gd_scene format=3]\n[ext_resource type=\"PackedScene\" path=\"res://PRIVATE.tscn\" id=\"1\"]\n[node name=\"PRIVATE\" type=\"Node2D\"]\n";
    fs::write(root.join("PRIVATE.tscn"), scene).unwrap();
    fs::write(
        root.join("other.tscn"),
        format!("{scene}[node name=\"a\" parent=\".\" type=\"Label\"]\n"),
    )
    .unwrap();
    let output = run(&["other.tscn", "--before", "PRIVATE.tscn"]);
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["metrics"]["nodes"], 2);
    assert_eq!(result["metrics"]["external_declarations"], 1);
    assert_eq!(result["changes"]["nodes"], 1);
    assert!(!result.to_string().contains("PRIVATE"));
    assert!(output.stderr.is_empty());
    assert_eq!(
        fs::read_to_string(root.join("PRIVATE.tscn")).unwrap(),
        scene
    );
    assert!(!run(&["../PRIVATE.tscn"]).status.success());
    assert!(
        !run(&["other.tscn", "--before", "test.rpp"])
            .status
            .success()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("PRIVATE.tscn"), root.join("link.tscn")).unwrap();
        assert!(!run(&["link.tscn"]).status.success());
    }
}

#[test]
fn count_root_tracks_and_direct_items_but_not_plugin_data() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_hhh"))
            .arg("inspect")
            .arg(&root)
            .args(["now.rpp", "--before", "old.rpp"])
            .output()
            .unwrap()
    };
    let track = "<TRACK\n NAME \"<TRACK\"\n <FXCHAIN\n  <TRACK\n  >\n >\n <ITEM\n >\n>\n";
    fs::write(
        root.join("old.rpp"),
        format!("<REAPER_PROJECT 0.1\n{track}>\n"),
    )
    .unwrap();
    fs::write(
        root.join("now.rpp"),
        format!("<REAPER_PROJECT 0.1\n{track}{track}>\n"),
    )
    .unwrap();
    let report: Value = serde_json::from_slice(&run().stdout).unwrap();
    assert_eq!(report["metrics"]["declared_tracks"], 2);
    assert_eq!(report["changes"]["declared_items"], 1);
    fs::write(root.join("now.rpp"), "<REAPER_PROJECT 0.1\n").unwrap();
    assert!(!run().status.success());
}

#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
#[test]
fn scoped_paragraph_counts_do_not_expose_text_or_treat_moves_as_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let write = |name: &str, words: &[&str]| {
        let paragraphs = words
            .iter()
            .map(|word| format!("<w:p><w:r><w:t>{word}</w:t></w:r></w:p>"))
            .collect::<String>();
        let xml = format!(
            "<w:document xmlns:w=\"{}\"><w:body>{paragraphs}</w:body></w:document>",
            fixture::WORD
        );
        fixture::write_package(&root.join(name), &xml, "PRIVATE");
    };
    write("a.docx", &["PRIVATE", "가", "end"]);
    let compare = |words: &[&str]| {
        write("b.docx", words);
        let out = Command::new(env!("CARGO_BIN_EXE_hhh"))
            .arg("inspect")
            .arg(&root)
            .args(["b.docx", "--before", "a.docx"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!report.to_string().contains("PRIVATE"));
        assert_eq!(report["metrics"]["paragraphs"], 3);
        report
    };
    let moved = compare(&["가", "PRIVATE", "end"]);
    assert_eq!(moved["changes"]["paragraph_moves"], 1);
    assert_eq!(moved["changes"]["paragraph_edits"], 0);
    assert_eq!(
        compare(&["PRIVATE", "나", "end"])["changes"]["paragraph_edits"],
        1
    );
    let repeated = compare(&["PRIVATE", "PRIVATE", "end"]);
    assert_eq!(repeated["changes"]["paragraph_edits"], 1);
    assert_eq!(repeated["changes"]["paragraph_moves"], 0);
    assert!(repeated["changes"]["edit_characters_added"].is_null());
    assert!(repeated["changes"]["edit_characters_removed"].is_null());
    // Multiple unmatched paragraphs still have no unambiguous pairing.
    let ambiguous = compare(&["PRIVATE", "PRIVATE", "PRIVATE"]);
    assert!(ambiguous["changes"]["paragraph_edits"].is_null());
    assert!(
        ambiguous["limits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "paragraph_alignment_unavailable")
    );
}

#[test]
fn single_paragraph_and_explicit_exclusions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fixture::write_docx(&root.join("one.docx"), "한글", "inactive");
    let inspect = |exclude: &[std::path::PathBuf]| {
        let scope = hhh_core::scope::Scope::new(&root, exclude).unwrap();
        hhh_core::reader::details::inspect(&scope, std::path::Path::new("one.docx"), None)
    };
    let report = inspect(&[]).unwrap();
    assert_eq!(report["metrics"]["characters"], 2);
    assert_eq!(report["metrics"]["paragraphs"], 1);
    assert!(report.get("changes").is_none());
    assert_eq!(inspect(&["one.docx".into()]), Err("outside_scope"));
}

#[test]
fn reference_catalog_is_explicit_and_never_follows_declarations() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let scene = "[gd_scene load_steps=3 format=3]\n[ext_resource type=\"PackedScene\" path=\"res://PRIVATE.tscn\" id=\"a\"]\n[ext_resource type=\"PackedScene\" path=\"res://../PRIVATE.tscn\" id=\"b\"]\n[node name=\"Root\" type=\"Node\"]\n";
    fs::write(root.join("parent.tscn"), scene).unwrap();
    let scan = || {
        let run = Command::new(env!("CARGO_BIN_EXE_hhh"))
            .arg("inspect")
            .arg(&root)
            .args(["parent.tscn", "--references"])
            .output()
            .unwrap();
        assert!(run.status.success());
        let report: Value = serde_json::from_slice(&run.stdout).unwrap();
        assert!(!report.to_string().contains("PRIVATE"));
        report
    };
    assert_eq!(scan()["unresolved"], 2);
    fs::write(root.join("PRIVATE.tscn"), "invalid child content").unwrap();
    let result = scan();
    assert_eq!(result["matched_declarations"], 1);
    assert_eq!(result["unresolved"], 1);
    fs::write(root.join("PRIVATE.tscn"), "changed child").unwrap();
    assert_eq!(scan(), result);
    assert_eq!(fs::read_to_string(root.join("parent.tscn")).unwrap(), scene);
}

#[test]
fn suggestion_requires_two_independent_edits_and_never_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let write = |name: &str, first: &str, last: &str| {
        let text = ["opening", first, "bridge", last, "closing"]
            .map(|part| format!("<w:p><w:r><w:t>{part}</w:t></w:r></w:p>"))
            .join("");
        fixture::write_package(
            &root.join(name),
            &format!(
                "<w:document xmlns:w=\"{}\"><w:body>{text}</w:body></w:document>",
                fixture::WORD
            ),
            "PRIVATE",
        );
    };
    let scan = |extra: &[&str]| {
        let run = Command::new(env!("CARGO_BIN_EXE_hhh"))
            .arg("inspect")
            .arg(&root)
            .args([
                "PRIVATE-v03.docx",
                "--candidates",
                "PRIVATE-v01.docx",
                "PRIVATE-v02.docx",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(run.status.success());
        let report: Value = serde_json::from_slice(&run.stdout).unwrap();
        assert!(!report.to_string().contains("PRIVATE"));
        report
    };
    write("PRIVATE-v01.docx", "first", "end");
    write("PRIVATE-v02.docx", "second", "end");
    write("PRIVATE-v03.docx", "third", "end");
    assert!(scan(&[])["candidate_position"].is_null());
    write("PRIVATE-v03.docx", "second", "revised");
    assert_eq!(scan(&[])["candidate_position"], 2);
    assert!(scan(&["PRIVATE-v02.docx"])["candidate_position"].is_null());
    assert!(scan(&["other-v01.docx"])["candidate_position"].is_null());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
}
