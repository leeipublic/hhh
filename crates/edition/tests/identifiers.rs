//! Existing installations stay readable only if these values never change.
use hhh_core::{edition::Edition, vault, watch};
use hhh_edition::{APP_NAME, BUNDLE_ID, KEYCHAIN_SERVICE, RECORDS_FOLDER};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// What the CLI and the desktop app install.
const ENGINE: Edition = hhh_edition::edition!();

#[test]
fn identifiers_are_unchanged() {
    assert_eq!(APP_NAME, "hhh Offline");
    assert_eq!(BUNDLE_ID, "zone.hhh.offline");
    assert_eq!(KEYCHAIN_SERVICE, "hhh.offline.project.v1");
    assert_eq!(RECORDS_FOLDER, "hhh-offline");
}

#[test]
fn desktop_accepts_only_its_own_bundle_identifier() {
    assert!(hhh_edition::accepts_identifier("zone.hhh.offline"));
    for other in [
        "",
        "zone.hhh",
        "zone.hhh.offline.",
        "zone.hhh.offline.extra",
        "Zone.hhh.offline",
        " zone.hhh.offline",
        "zone.hhh.offline\n",
        "com.example.app",
    ] {
        assert!(!hhh_edition::accepts_identifier(other), "{other:?}");
    }
}

#[test]
fn binaries_install_each_identifier_in_its_own_field() {
    // Both fields are plain strings, so a swap would compile and move
    // existing records and credentials out of reach.
    assert_eq!(
        ENGINE,
        Edition {
            keychain_service: "hhh.offline.project.v1",
            records_folder: "hhh-offline",
        }
    );
}

#[test]
fn desktop_config_uses_the_same_identity() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop/src-tauri/tauri.conf.json");
    let config: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(config["productName"], APP_NAME);
    assert_eq!(config["identifier"], BUNDLE_ID);
    assert!(hhh_edition::accepts_identifier(
        config["identifier"].as_str().unwrap()
    ));
}

/// The credential name as the engine built it before the edition existed,
/// copied from the old `vault::project_id` with its literal prefix.
fn old_credential_name(path: &Path) -> String {
    #[cfg(windows)]
    let hash = {
        use std::os::windows::ffi::OsStrExt;
        let bytes: Vec<_> = path
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect();
        Sha256::digest(bytes)
    };
    #[cfg(not(windows))]
    let hash = Sha256::digest(path.as_os_str().as_encoded_bytes());
    use std::fmt::Write;
    let mut id = String::from("hhh.offline.project.v1.");
    for byte in hash {
        write!(&mut id, "{byte:02x}").unwrap();
    }
    id
}

#[test]
fn credential_names_match_the_old_formula_and_the_frozen_vector() {
    #[cfg(not(windows))]
    let (path, frozen) = (
        "/Users/synthetic/Library/Application Support/hhh-offline/records/0123456789abcdef.sqlite",
        "hhh.offline.project.v1.778d35d336b506d8509852a4a445e7bc5f9f19252844b3826740ea8e535e5d4b",
    );
    #[cfg(windows)]
    let (path, frozen) = (
        r"C:\Users\synthetic\AppData\Local\hhh-offline\records\0123456789abcdef.sqlite",
        "hhh.offline.project.v1.08ca46c2146b4a74a223f767a60768c192b67562ae1a949ce29661cc9e916e91",
    );
    let path = Path::new(path);
    assert_eq!(vault::credential_name_for(KEYCHAIN_SERVICE, path), frozen);
    assert_eq!(old_credential_name(path), frozen);
    for other in ["/", "/a.sqlite", "/Users/synthetic/한글 폴더/x.sqlite"] {
        let other = Path::new(other);
        assert_eq!(
            vault::credential_name_for(KEYCHAIN_SERVICE, other),
            old_credential_name(other)
        );
    }
}

#[test]
fn credential_names_of_real_paths_match_the_old_formula() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("./project.sqlite");
    let canonical = dir.path().canonicalize().unwrap().join("project.sqlite");
    assert_eq!(
        vault::credential_name(&ENGINE, &db).unwrap(),
        old_credential_name(&canonical)
    );
}

/// The engine resolves links in the folder before hashing, as it did before.
#[cfg(unix)]
#[test]
fn credential_names_of_linked_folders_match_the_old_formula() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    let link = dir.path().join("link");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let canonical = real.canonicalize().unwrap().join("project.sqlite");
    assert_eq!(
        vault::credential_name(&ENGINE, &link.join("project.sqlite")).unwrap(),
        old_credential_name(&canonical)
    );
}

#[test]
fn records_stay_in_the_existing_folder() {
    let base = Path::new("base");
    assert_eq!(
        watch::records_folder(base, &ENGINE),
        base.join("hhh-offline").join("records")
    );
}

#[test]
fn databases_of_this_edition_stay_in_the_existing_folder_only() {
    // A separate process gets a temporary home, so no folder is created under
    // the real one. Nothing is installed and no credential is read.
    if std::env::var_os("HHH_EDITION_IDENTIFIERS_CHILD").is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("databases_of_this_edition_stay_in_the_existing_folder_only")
            .arg("--exact")
            .env("HHH_EDITION_IDENTIFIERS_CHILD", &home)
            .env("HOME", &home)
            .env("LOCALAPPDATA", home.join("AppData/Local"))
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let home = PathBuf::from(std::env::var_os("HHH_EDITION_IDENTIFIERS_CHILD").unwrap());
    assert_eq!(std::env::var_os("HOME"), Some(home.clone().into()));
    let project = home.join("drawing");
    std::fs::create_dir(&project).unwrap();
    let base = if cfg!(windows) {
        home.join("AppData/Local")
    } else {
        home.join("Library/Application Support")
    };
    let path = watch::database_path_for(&ENGINE, &project).unwrap();
    assert_eq!(hhh_core::edition::current(), Err("edition_unset"));
    assert_eq!(path.parent().unwrap(), base.join("hhh-offline/records"));
    assert!(!base.join("hhh").exists());
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1);
}
