//! The shipped CLI installs this edition and keeps records in its folder only.
use std::{path::Path, process::Command};

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn history_resolves_the_database_in_the_edition_folder_only() {
    // A project that was never recorded has no database, so `history` reads
    // no credential. The temporary home keeps the real one untouched.
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let project = home.join("drawing");
    std::fs::create_dir(&project).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hhh"))
        .arg("history")
        .arg(&project)
        .current_dir(&home)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());

    let (top, base) = if cfg!(windows) {
        ("AppData", home.join("AppData/Local"))
    } else {
        ("Library", home.join("Library/Application Support"))
    };
    assert_eq!(entries(&home), [top, "drawing"]);
    assert_eq!(entries(&base), [hhh_edition::RECORDS_FOLDER]);
    let folder = base.join(hhh_edition::RECORDS_FOLDER);
    assert_eq!(entries(&folder), ["records"]);
    assert!(entries(&folder.join("records")).is_empty());
    assert!(entries(&project).is_empty());
}
