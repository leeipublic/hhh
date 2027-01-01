use hhh_core::edition::{self, Edition, TEST};
use std::{path::PathBuf, process::Command};

#[test]
fn the_database_lands_only_in_the_installed_edition_folder() {
    // A separate process gets its own edition and keeps env overrides away
    // from parallel test workers and from the real home directory.
    if std::env::var_os("HHH_EDITION_DIRECTORY_CHILD").is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let mut child = Command::new(std::env::current_exe().unwrap());
        // Exercise the creation policy even when the developer uses a private umask.
        #[cfg(unix)]
        let mut child = {
            let mut shell = Command::new("/bin/sh");
            shell
                .args(["-c", "umask 022; exec \"$0\""])
                .arg(std::env::current_exe().unwrap());
            shell
        };
        let status = child
            .env("HHH_EDITION_DIRECTORY_CHILD", &home)
            .env("HOME", &home)
            .env("LOCALAPPDATA", home.join("AppData/Local"))
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let home = PathBuf::from(std::env::var_os("HHH_EDITION_DIRECTORY_CHILD").unwrap());
    assert_eq!(std::env::var_os("HOME"), Some(home.clone().into()));
    let project = home.join("drawing");
    std::fs::create_dir(&project).unwrap();
    let base = if cfg!(windows) {
        home.join("AppData/Local")
    } else {
        home.join("Library/Application Support")
    };
    let entries = |dir: &std::path::Path| -> Vec<_> {
        std::fs::read_dir(dir)
            .map(|d| d.map(|e| e.unwrap().file_name()).collect())
            .unwrap_or_default()
    };

    // Without an edition nothing is resolved, created or read.
    assert_eq!(edition::current(), Err("edition_unset"));
    assert_eq!(
        hhh_core::watch::database_path(&project),
        Err("edition_unset")
    );
    assert_eq!(
        hhh_core::watch::history(&project).err(),
        Some("edition_unset")
    );
    let db = home.join("missing.sqlite");
    assert_eq!(hhh_core::vault::project_key(&db), Err("edition_unset"));
    assert_eq!(
        hhh_core::vault::existing_project_key(&db),
        Err("edition_unset")
    );
    assert!(!base.exists() || entries(&base).is_empty());

    edition::install(TEST).unwrap();
    edition::install(TEST).unwrap();
    let other = Edition {
        records_folder: "hhh-other",
        ..TEST
    };
    assert_eq!(edition::install(other), Err("edition_conflict"));
    assert_eq!(edition::current(), Ok(&TEST));

    std::fs::create_dir_all(&base).unwrap();
    let original = base.metadata().unwrap().permissions();
    let folder = base.join(TEST.records_folder).join("records");
    assert_eq!(hhh_core::watch::records_folder(&base, &TEST), folder);
    let path = hhh_core::watch::database_path(&project).unwrap();
    assert_eq!(path.parent().unwrap(), folder);
    assert_eq!(path.extension().unwrap(), "sqlite");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [&folder, &base.join(TEST.records_folder)] {
            let mode = dir.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "new app data must be owner-only");
        }
    }
    assert_eq!(base.metadata().unwrap().permissions(), original);
    assert_eq!(entries(&base), [TEST.records_folder]);
    assert_eq!(entries(&base.join(TEST.records_folder)), ["records"]);
    // The same root always maps to the same file, and history of a project
    // that was never recorded needs no credential.
    assert_eq!(hhh_core::watch::database_path(&project).unwrap(), path);
    assert!(hhh_core::watch::history(&project).unwrap().is_empty());
    assert!(entries(&folder).is_empty());
}
