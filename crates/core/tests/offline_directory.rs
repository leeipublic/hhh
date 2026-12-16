use std::{path::PathBuf, process::Command};

#[test]
fn desktop_and_cli_do_not_touch_the_standard_app_store() {
    // A separate process keeps env overrides away from parallel test workers.
    if std::env::var_os("HHH_OFFLINE_TEST_CHILD").is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .env("HHH_OFFLINE_TEST_CHILD", &home)
            .env("HOME", &home)
            .env("LOCALAPPDATA", &home)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let home = PathBuf::from(std::env::var_os("HHH_OFFLINE_TEST_CHILD").unwrap());
    let project = home.join("drawing");
    std::fs::create_dir(&project).unwrap();
    let base = if cfg!(windows) {
        home
    } else {
        home.join("Library/Application Support")
    };
    let path = hhh_core::watch::database_path(&project).unwrap();
    assert_eq!(path.parent().unwrap(), base.join("hhh-offline/records"));
    assert!(!base.join("hhh").exists());
}
