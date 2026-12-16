use super::*;
const KEY: [u8; 32] = [70; 32];
#[cfg(target_os = "macos")]
const CHILD: &str = "HHH_TEST_KILL_CUTOVER";
#[cfg(target_os = "macos")]
pub(super) fn checkpoint(point: &str) {
    if std::env::var(CHILD).as_deref() == Ok(point) {
        assert!(Path::new("isolated").is_file());
        // SAFETY: only the isolated test child receives the signal.
        unsafe {
            libc::raise(libc::SIGKILL);
        }
        panic!("SIGKILL failed");
    }
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let source = base.join("v1");
    let mut store = Store::open(&source, base, KEY).unwrap();
    let epoch = store.begin_epoch().unwrap();
    store
        .commit(Commit {
            epoch,
            relative: "trial.docx",
            identity: "trial",
            hash: "a",
            record: &Value::Null,
            tokens: None,
            previous: None,
        })
        .unwrap();
    drop(store);
    backup_v1(&source, &base.join("backup"), KEY).unwrap();
    stage_upgrade(&source, &base.join("v2"), KEY, 1).unwrap();
    dir
}

#[cfg(target_os = "macos")]
#[test]
fn kill_on_both_sides_of_commit_recovers_only_the_durable_choice() {
    use std::{os::unix::process::ExitStatusExt, process::Command};
    if std::env::var_os(CHILD).is_some() {
        assert!(Path::new("isolated").is_file());
        let op = if std::env::var_os("HHH_TEST_ROLLBACK").is_some() {
            rollback_copy
        } else {
            activate_copy
        };
        op(Path::new("v1"), Path::new("v2"), Path::new("backup"), KEY).unwrap();
        panic!("missing checkpoint");
    }
    let dir = fixture();
    let base = dir.path();
    std::fs::write(base.join("isolated"), []).unwrap();
    let (src, dst, bak) = (base.join("v1"), base.join("v2"), base.join("backup"));
    for (revert, point, state) in [
        (false, "before", CopyState::Staged),
        (false, "after", CopyState::Selected),
        (true, "before", CopyState::Selected),
        (true, "after", CopyState::Reverted),
    ] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .current_dir(base)
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, point);
        if revert {
            command.env("HHH_TEST_ROLLBACK", "1");
        }
        assert_eq!(command.status().unwrap().signal(), Some(9));
        assert_eq!(staged_status(&src, &dst, KEY).unwrap().2, state);
        if point == "after" {
            let op = if revert { rollback_copy } else { activate_copy };
            op(&src, &dst, &bak, KEY).unwrap();
            assert_eq!(
                read_selected_rows(&src, &dst, &bak, KEY).unwrap(),
                read_rows(&src, KEY).unwrap()
            );
        }
    }
}

#[test]
fn disk_full_and_replayed_selection_never_change_the_reader() {
    let dir = fixture();
    let base = dir.path();
    let (src, dst, bak) = (base.join("v1"), base.join("v2"), base.join("backup"));
    let checked = Checked::open(&src, &dst, &bak, KEY).unwrap();
    checked
        .copy
        .execute_batch("PRAGMA max_page_count=1;")
        .unwrap();
    assert_eq!(checked.switch(true), Err("full"));
    assert_eq!(staged_status(&src, &dst, KEY).unwrap().2, CopyState::Staged);
    activate_copy(&src, &dst, &bak, KEY).unwrap();
    Connection::open(&dst)
        .unwrap()
        .execute_batch("CREATE TABLE saved AS SELECT * FROM migration_selection")
        .unwrap();
    rollback_copy(&src, &dst, &bak, KEY).unwrap();
    Connection::open(&dst)
        .unwrap()
        .execute_batch(
            "DELETE FROM migration_selection; INSERT INTO migration_selection SELECT * FROM saved",
        )
        .unwrap();
    assert!(read_selected_rows(&src, &dst, &bak, KEY).is_err());
    assert!(staged_status(&src, &dst, KEY).is_err());
    assert_eq!(read_rows(&src, KEY).unwrap(), read_rows(&bak, KEY).unwrap());
}
