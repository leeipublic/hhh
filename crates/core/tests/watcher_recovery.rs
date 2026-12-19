//! Exercise the real watcher and SQLite across an abrupt process boundary.
use hhh_core::{store::Store, watch::Tracker};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [48; 32];
fn save(root: &Path, title: &str) {
    fs::write(
        root.join("story.tscn"),
        format!("[gd_scene format=3]\n[node name=\"{title}\" type=\"Node\"]\n"),
    )
    .unwrap();
}
fn open(base: &Path) -> Tracker {
    Tracker::with_key(&base.join("input"), &base.join("history"), &[], KEY).unwrap()
}

#[test]
fn crash_while_checking_recovers_only_the_last_unseen_bytes() {
    // Use the child working directory rather than passing a user-supplied
    // source path. The parent retains the temporary directory and cleans it.
    const CHILD: &str = "HHH_UNIT_CRASH_CHECKING";
    if std::env::var_os(CHILD).is_some() {
        let base = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert!(base.join("isolated-test").is_file());
        let root = base.join("input");
        let mut owner = open(&base);
        owner.reconcile().unwrap();
        save(&root, "in-flight");
        let until = Instant::now() + Duration::from_secs(10);
        while owner.pending() == 0 {
            assert!(Instant::now() < until);
            owner.tick(Duration::from_millis(25)).unwrap();
        }
        fs::write(base.join("admitted"), []).unwrap();
        std::thread::sleep(Duration::from_secs(20));
        panic!("parent did not stop child");
    }
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("input");
    fs::create_dir(&root).unwrap();
    fs::write(base.join("isolated-test"), []).unwrap();
    save(&root, "first");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .current_dir(&base)
        .args([
            "--exact",
            "crash_while_checking_recovers_only_the_last_unseen_bytes",
        ])
        .env(CHILD, "1")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !base.join("admitted").exists() && start.elapsed() < Duration::from_secs(15) {
        assert!(child.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(base.join("admitted").exists());
    let db = base.join("history");
    let read = Store::open(&db, &root, KEY).unwrap();
    assert_eq!(read.queue_status().unwrap().pending, 1);
    assert_eq!(read.rows().unwrap().len(), 1);
    for state in ["unobserved", "also-unobserved", "last"] {
        save(&root, state);
    }
    let mut resumed = open(&base);
    assert!(read.queue_status().unwrap().dirty);
    resumed.reconcile().unwrap();
    let rows = resumed.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["previous"], rows[0]["id"]);
    let obs = &rows[1]["record"]["observation"];
    assert_eq!(obs["source"], "rescan");
    assert!(rows[1]["record"].get("observed_at").is_none());
    assert!(rows[1]["record"]["analyzed_at"].is_string());
    assert!(obs["limits"].as_array().unwrap().iter().any(|x| x == "gap"));
    // The crashed process's notice instant died with it.
    let saved = resumed.take_saved().unwrap();
    assert_eq!(Some(saved.row), rows[1]["id"].as_i64());
    assert_eq!((saved.source, saved.received), ("rescan", None));
    assert_eq!(
        read.head("story.tscn").unwrap().unwrap().hash,
        hhh_core::export::digest(&fs::File::open(root.join("story.tscn")).unwrap()).unwrap()
    );
    let idle = read.queue_status().unwrap();
    assert!(!idle.dirty && idle.pending == 0);
    drop(resumed);
    // A save without an event ticket must also be found, even after clean shutdown.
    save(&root, "offline");
    let mut again = open(&base);
    again.reconcile().unwrap();
    assert_eq!(again.rows().unwrap().len(), 3);
    assert_eq!(again.take_saved().unwrap().received, None);
    let written = Instant::now();
    save(&root, "live");
    let start = Instant::now();
    while again.rows().unwrap().len() < 4 {
        assert!(start.elapsed() < Duration::from_secs(10));
        again.tick(Duration::from_millis(50)).unwrap();
    }
    let committed = Instant::now();
    let rows = again.rows().unwrap();
    assert_eq!(rows[3]["record"]["observation"]["source"], "local_snapshot");
    let saved = again.take_saved().unwrap();
    assert_eq!(Some(saved.row), rows[3]["id"].as_i64());
    assert_eq!(saved.source, "local_snapshot");
    assert!(saved.generation.is_some());
    assert!(
        saved
            .received
            .is_some_and(|at| written <= at && at <= committed)
    );
    assert_eq!(read.queue_status().unwrap().pending, 0);
}

#[test]
fn stale_owner_cannot_take_the_epoch_back_from_its_successor() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("input");
    fs::create_dir(&root).unwrap();
    save(&root, "first");
    let mut old = open(&base);
    let mut new = open(&base);
    assert_eq!(old.reconcile(), Err("stale"));
    new.reconcile().unwrap();
    assert_eq!(new.rows().unwrap().len(), 1);
}

#[test]
fn incomplete_inventory_without_dispatched_tickets_cannot_be_migrated() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("input");
    fs::create_dir(&root).unwrap();
    save(&root, "incomplete");
    let owner = open(&base);
    assert_eq!(owner.pending(), 1);
    drop(owner);
    let db = base.join("history");
    let copy = base.join("copy");
    assert_eq!(
        hhh_core::store::migration::prepare_copy(&db, &copy, KEY),
        Err("incompatible_history")
    );
    assert!(!copy.exists());
    open(&base).reconcile().unwrap();
    hhh_core::store::migration::prepare_copy(&db, &copy, KEY).unwrap();
}

#[test]
fn live_write_after_restart_inventory_beats_the_unfinished_recheck() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("input");
    fs::create_dir(&root).unwrap();
    save(&root, "initial");
    open(&base).reconcile().unwrap();
    save(&root, "offline");
    let mut owner = open(&base);
    assert_eq!(owner.pending(), 1);
    let written = Instant::now();
    save(&root, "definitely-live-after-admission");
    let start = Instant::now();
    let mut saves = vec![];
    while owner.pending() > 0 || start.elapsed() < Duration::from_secs(2) {
        assert!(start.elapsed() < Duration::from_secs(12));
        owner.tick(Duration::from_millis(20)).unwrap();
        saves.extend(owner.take_saved().map(|s| (s, Instant::now())));
    }
    // The live save supersedes the recheck, and it alone carries an instant.
    let [(saved, committed)] = saves[..] else {
        panic!("one save expected: {saves:?}");
    };
    assert_eq!(saved.source, "local_snapshot");
    assert!(
        saved
            .received
            .is_some_and(|at| written <= at && at <= committed)
    );
    let rows = owner.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["previous"], rows[0]["id"]);
    assert_eq!(rows[1]["record"]["observation"]["source"], "local_snapshot");
    assert!(rows[1]["record"]["observed_at"].is_string());
}

#[test]
#[ignore = "AT08 live v1 restart preserving 896 heads with independent offline and live changes"]
fn restart_896_live_heads() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("input");
    fs::create_dir(&root).unwrap();
    for i in 1..896 {
        fs::write(
            root.join(format!("{i}.tscn")),
            format!("[gd_scene format=3]\n[node name=\"A{i}\" type=\"Node\"]\n"),
        )
        .unwrap();
    }
    save(&root, "initial");
    let mut owner = open(&base);
    owner.reconcile().unwrap();
    let initial = owner.rows().unwrap();
    assert_eq!(initial.len(), 896);
    drop(owner);
    save(&root, "not retained");
    save(&root, "last");
    let now = Instant::now();
    let mut resumed = open(&base);
    assert_eq!(resumed.pending(), 896);
    fs::write(
        root.join("1.tscn"),
        "[gd_scene format=3]\n[node name=\"online-now\" type=\"Node\"]\n",
    )
    .unwrap();
    while resumed.pending() > 0 {
        assert!(now.elapsed() < Duration::from_secs(180));
        resumed.tick(Duration::from_millis(10)).unwrap();
    }
    let rows = resumed.rows().unwrap();
    assert_eq!(&rows[..896], initial.as_slice());
    assert_eq!(rows.len(), 898);
    for row in &rows[896..] {
        let obs = &row["record"]["observation"];
        assert!(row["previous"].is_i64());
        if row["relative"] == "story.tscn" {
            assert_eq!(obs["source"], "rescan");
            assert!(row["record"].get("observed_at").is_none());
            assert!(row["record"]["analyzed_at"].is_string());
        } else {
            assert_eq!(row["relative"], "1.tscn");
            assert_eq!(obs["source"], "local_snapshot");
        }
    }
    assert!(resumed.issues().is_empty());
    eprintln!(
        "live restart 896/896 preserved, offline=1, live=1, elapsed_ms={}",
        now.elapsed().as_millis()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn blocked_descendant_keeps_inventory_dirty_until_access_returns() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("input");
    let sub = root.join("nested");
    fs::create_dir_all(&sub).unwrap();
    save(&sub, "nested");
    save(&root, "readable");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o000)).unwrap();
    let mut owner = open(&base);
    owner.reconcile().unwrap();
    let read = Store::open(&base.join("history"), &root, KEY).unwrap();
    let dirty = read.queue_status().unwrap().dirty;
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(dirty);
    assert_eq!(owner.rows().unwrap().len(), 1);
    owner.reconcile().unwrap();
    assert_eq!(owner.rows().unwrap().len(), 2);
    assert!(!read.queue_status().unwrap().dirty);
}

#[test]
fn stale_inventory_proof_cannot_authorize_an_upgrade() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("input");
    fs::create_dir(&root).unwrap();
    save(&root, "known");
    open(&base).reconcile().unwrap();
    let db = base.join("history");
    let staged = base.join("copy");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("UPDATE live_scan_checkpoint SET version_id=0", [])
        .unwrap();
    assert_eq!(
        hhh_core::store::migration::prepare_copy(&db, &staged, KEY),
        Err("incompatible_history")
    );
    assert!(!staged.exists());
    open(&base).reconcile().unwrap();
    hhh_core::store::migration::prepare_copy(&db, &staged, KEY).unwrap();
}
