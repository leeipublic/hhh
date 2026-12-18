//! Tests use disposable credentials, temporary folders and an isolated marker directory.
use super::*;
use std::fs;

const KEY: [u8; 32] = [17; 32];
fn database(base: &Path) -> PathBuf {
    base.join(format!("{}.sqlite", "ac".repeat(32)))
}
fn selected(root: &Path, db: PathBuf) -> Project {
    let mut p = tests::example_project(db);
    p.root = root.to_owned();
    p.canonical = root.canonicalize().unwrap();
    p.identity = Scope::new(root, &[]).unwrap().root_identity().unwrap();
    p.view.id = p.db.file_stem().unwrap().to_str().unwrap().to_owned();
    p.view.rows.clear();
    p
}
fn create(base: &Path) -> Project {
    let root = base.join("original");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("excluded")).unwrap();
    fs::write(root.join("first.tscn"), "[gd_scene format=3]\n").unwrap();
    let mut project = selected(&root, database(base));
    let mut live = Tracker::with_key(&root, &project.db, &["excluded".into()], KEY).unwrap();
    live.reconcile().unwrap();
    project.view.rows = live.rows().unwrap();
    project.view.tracking = true;
    project.tracker = Some(live);
    File::create_new(project.db.with_extension("tracking")).unwrap();
    project
}

#[test]
fn replacement_during_tracking_cancels_both_owners_and_requires_explicit_reconnection() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let mut project = create(&base);
    let id = project.view.id.clone();
    let root = project.root.clone();
    let db = project.db.clone();
    let moved = base.join("moved");
    let mut batch = ImportBatch::open(&root, &db, KEY, &[], &project.identity).unwrap();
    assert!(batch.step_background().unwrap());
    project.importing.batch = Some(batch);
    let mut projects = Projects {
        items: vec![project],
        ..Default::default()
    };
    // On Windows the in-flight reader must release the child file first.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match fs::rename(&root, &moved) {
            Ok(()) => break,
            Err(e)
                if cfg!(windows)
                    && e.kind() == std::io::ErrorKind::PermissionDenied
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(e) => panic!("rename failed: {e}"),
        }
    }
    fs::create_dir(&root).unwrap();
    fs::write(root.join("different.tscn"), "[gd_scene format=3]\n").unwrap();
    projects.service_round();
    assert!(projects.items.is_empty());
    assert!(projects.unavailable.contains(&id));
    assert!(db.with_extension("paused").exists());
    assert!(!db.with_extension("tracking").exists());
    assert_eq!(
        projects.reconnect_selected(selected(&root, db.clone()), |_| Ok(KEY)),
        Err("root_changed")
    );
    let stale = selected(&moved, base.join("other.sqlite"));
    fs::rename(&moved, base.join("actual")).unwrap();
    fs::create_dir(&moved).unwrap();
    assert_eq!(
        projects.reconnect_selected(stale, |_| Ok(KEY)),
        Err("root_changed")
    );
    assert_eq!(database_root(&db, KEY).unwrap(), root);
    assert_eq!(
        projects.reconnect_selected(
            selected(&base.join("actual"), base.join("other.sqlite")),
            |_| Ok(KEY)
        ),
        Ok(id)
    );
    assert_eq!(projects.items[0].view.rows.len(), 1);
    assert!(!projects.items[0].view.tracking);
}

pub(super) fn checkpoint(db: &Path, stage: &str) {
    if std::env::var_os("HHH_REBIND_TEST_DB").as_deref() != Some(db.as_os_str())
        || std::env::var("HHH_REBIND_TEST_STAGE").as_deref() != Ok(stage)
    {
        return;
    }
    fs::write(db.with_extension("ready"), []).unwrap();
    std::thread::sleep(Duration::from_secs(30));
    panic!("test parent did not stop the child");
}

fn restart(base: &Path) -> Projects {
    let mut projects = Projects::default();
    projects.restore_with(
        base,
        |_| Ok(KEY),
        |root| {
            Scope::new(&root, &[])?;
            let db = if root == base.join("original") {
                database(base)
            } else {
                base.join("new.sqlite")
            };
            Ok(selected(&root, db))
        },
    );
    projects
}

#[test]
fn interrupted_rebind_recovers_one_paused_registration() {
    use std::{process::Command, time::Instant};
    if let Some(db) = std::env::var_os("HHH_REBIND_TEST_DB") {
        let base = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(database(&base), PathBuf::from(db));
        assert!(base.join("isolated").is_file());
        let mut projects = Projects::default();
        projects.unavailable.insert("ac".repeat(32));
        let _ = projects.reconnect_selected(
            selected(&base.join("moved"), base.join("new.sqlite")),
            |_| Ok(KEY),
        );
        panic!("did not reach requested interruption point");
    }
    for stage in ["before", "after"] {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let project = create(&base);
        let db = project.db.clone();
        let original = project.root.clone();
        let id = project.view.id.clone();
        let old_epoch = matching_grant(&db, KEY, &project.verified_scope().unwrap())
            .unwrap()
            .0;
        let moved = base.join("moved");
        drop(project);
        fs::rename(&original, &moved).unwrap();
        fs::write(base.join("isolated"), []).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .current_dir(&base)
            .args([
                "--exact",
                "runtime::reconnection::interrupted_rebind_recovers_one_paused_registration",
            ])
            .env("HHH_REBIND_TEST_DB", &db)
            .env("HHH_REBIND_TEST_STAGE", stage)
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !db.with_extension("ready").is_file() && start.elapsed() < Duration::from_secs(10) {
            assert!(child.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        assert!(db.with_extension("ready").is_file());
        assert!(db.with_extension("paused").is_file());
        assert!(!db.with_extension("tracking").exists());
        let scope = Scope::new(&moved, &[]).unwrap();
        let mut restored = restart(&base);
        if stage == "before" {
            assert_eq!(database_root(&db, KEY).unwrap(), original);
            assert_eq!(matching_grant(&db, KEY, &scope), Ok((old_epoch, false)));
            assert!(restored.items.is_empty());
            assert!(restored.unavailable.contains(&id));
            assert_eq!(
                restored.reconnect_selected(selected(&moved, base.join("new.sqlite")), |_| Ok(KEY)),
                Ok(id.clone())
            );
        }
        assert_eq!(database_root(&db, KEY).unwrap(), moved);
        assert_eq!(matching_grant(&db, KEY, &scope), Ok((old_epoch + 1, true)));
        assert!(restored.unavailable.is_empty());
        assert_eq!(restored.items.len(), 1);
        let p = &restored.items[0];
        assert_eq!((&p.db, &p.view.id, &p.root), (&db, &id, &moved));
        assert!(p.tracker.is_none() && !p.view.tracking);
        assert_eq!(p.view.rows.len(), 1);
        assert!(!base.join("new.sqlite").exists());
        let mut store = Store::open(&db, &moved, KEY).unwrap();
        assert_eq!(store.admit_intent(old_epoch, "first.tscn"), Err("stale"));
        drop(store);
        fs::write(moved.join("excluded/hidden.tscn"), "[gd_scene format=3]\n").unwrap();
        let mut resumed = Tracker::with_key(&moved, &db, &[], KEY).unwrap();
        resumed.reconcile().unwrap();
        assert_eq!(resumed.rows().unwrap().len(), 1);
    }
}

#[test]
fn startup_uses_one_project_credential_for_restore_and_initial_album() {
    // Use real project path derivation without changing the test runner's home.
    if std::env::var_os("HHH_TEST_STARTUP_CHILD").is_none() {
        let dir = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("startup_uses_one_project_credential_for_restore_and_initial_album")
            .arg("--nocapture")
            .env("HHH_TEST_STARTUP_CHILD", "1")
            .env("HOME", dir.path())
            .env("LOCALAPPDATA", dir.path())
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(result.success());
        return;
    }
    crate::test_edition();
    let base = std::env::current_dir().unwrap().canonicalize().unwrap();
    let root = base.join("book");
    fs::create_dir(&root).unwrap();
    let db = database_path(&root).unwrap();
    assert!(
        db.parent()
            .unwrap()
            .canonicalize()
            .unwrap()
            .starts_with(&base)
    );
    drop(Tracker::with_key(&root, &db, &[], KEY).unwrap());

    for active in [false, true] {
        let marker = db.with_extension(if active { "tracking" } else { "paused" });
        File::create_new(&marker).unwrap();
        let reads = std::cell::Cell::new(0);
        let read = |path: &Path| {
            assert_eq!(path, db);
            reads.set(reads.get() + 1);
            Ok(KEY)
        };
        let mut projects = Projects::default();
        projects.restore_with(db.parent().unwrap(), read, Project::new);
        assert_eq!(projects.items.len(), 1);
        assert!(!projects.items[0].view.tracking);
        assert!(projects.items[0].index.queued);
        let id = projects.items[0].view.id.clone();
        for op in ["list", "image", "image"] {
            projects.album(&id, op, read).unwrap();
        }
        assert_eq!(reads.get(), 1);
        if active {
            // A write must never rely on the initial display credential.
            assert!(matches!(
                projects.album(&id, "delete", |_| Err("denied")),
                Err("denied")
            ));
        } else {
            projects.items[0].startup.as_mut().unwrap().loaded = std::time::UNIX_EPOCH;
            projects.service_round();
        }
        assert!(projects.items[0].startup.is_none());
        assert!(matches!(
            projects.album(&id, "list", |_| Err("denied")),
            Err("denied")
        ));
        drop(projects);
        fs::remove_file(db.with_extension("paused")).unwrap();
    }
}

#[test]
fn startup_denies_same_name_replacement_and_nested_registration() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let p = create(&base);
    let db = p.db.clone();
    let original = p.root.clone();
    let id = p.view.id.clone();
    drop(p);
    let parent = base.join("registered");
    let moved = parent.join("moved");
    fs::create_dir(&parent).unwrap();
    fs::rename(&original, &moved).unwrap();
    fs::create_dir(&original).unwrap();
    let mut restored = restart(&base);
    assert!(restored.items.is_empty());
    assert!(restored.unavailable.contains(&id));
    assert!(db.with_extension("paused").is_file());
    assert_eq!(
        restored.check_unavailable(&selected(&original, db.clone()), |_| Ok(KEY)),
        Err("root_changed")
    );
    assert_eq!(
        restored.check_unavailable(&selected(&moved, base.join("new.sqlite")), |_| Ok(KEY)),
        Err("root_changed")
    );
    restored
        .items
        .push(selected(&parent, base.join("parent.sqlite")));
    assert_eq!(
        restored.reconnect_selected(selected(&moved, base.join("new.sqlite")), |_| Ok(KEY)),
        Err("nested_root")
    );
    assert_eq!(database_root(&db, KEY).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn denied_access_pauses_just_that_project_even_if_permission_returns() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let p = create(&base);
    let root = p.root.clone();
    let db = p.db.clone();
    let other = base.join("other");
    fs::create_dir(&other).unwrap();
    let mut sibling = selected(&other, base.join("other.sqlite"));
    sibling.tracker = Some(Tracker::with_key(&other, &sibling.db, &[], [23; 32]).unwrap());
    sibling.view.tracking = true;
    let mut projects = Projects {
        items: vec![p, sibling],
        ..Default::default()
    };
    let access = fs::metadata(&root).unwrap().permissions();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o000)).unwrap();
    projects.service_round();
    fs::set_permissions(&root, access).unwrap();
    assert_eq!(projects.items.len(), 1);
    assert_eq!(projects.items[0].root, other);
    assert!(projects.items[0].tracker.is_some());
    assert!(db.with_extension("paused").is_file());
    drop(projects);
    let restored = restart(&base);
    assert_eq!(restored.items.len(), 1);
    assert!(restored.items[0].tracker.is_none());
    assert_eq!(restored.items[0].view.rows.len(), 1);
}

#[test]
fn interrupted_folder_import_reopens_paused_and_keeps_the_explicit_edit_revision() {
    use crate::fixture;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("original");
    fs::create_dir(&root).unwrap();
    for (i, text) in ["a", "ab", "abcd"].into_iter().enumerate() {
        fixture::write_docx(&root.join(format!("private-{i}.docx")), text, "private");
    }
    let db = database(&base);
    let identity = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let begin = || ImportBatch::open(&root, &db, KEY, &[], &identity).unwrap();
    let mut batch = begin();
    File::create_new(db.with_extension("paused")).unwrap();
    while batch.report.processed < 2 {
        assert!(batch.step().unwrap());
    }
    drop(batch);
    let mut projects = restart(&base);
    assert_eq!(projects.items.len(), 1);
    let id = projects.items[0].view.id.clone();
    let status = |p: &mut Projects| {
        p.import(serde_json::from_value(serde_json::json!({"project":id,"kind":"status"})).unwrap())
            .unwrap()
    };
    let info = status(&mut projects);
    assert_eq!(info["running"], false);
    assert_eq!(info["resumable"], true);
    assert_eq!(info["report"]["total"], 3);
    assert_eq!(info["report"]["processed"], 2);
    assert_eq!(info["report"]["rechecking"], 2);
    assert!(!info.to_string().contains("private"));
    assert!(!projects.items[0].view.tracking);
    let mut store = Store::open(&db, &root, KEY).unwrap();
    let input = |rev: usize| {
        serde_json::from_value(serde_json::json!({"project":id,"kind":"date","later":1,"day":"2017-02-03","day_source":"manual","revision":rev})).unwrap()
    };
    let p = &mut projects.items[0];
    p.apply_edit(&mut store, input(0)).unwrap();
    assert_eq!(p.apply_edit(&mut store, input(0)), Err("stale"));
    let mut one = ImportBatch::one(
        &root,
        &db,
        KEY,
        &[],
        &identity,
        &root.join("private-0.docx"),
    )
    .unwrap();
    while one.step().unwrap() {}
    p.importing.report = one.report;
    p.importing.single_file = true;
    p.load_history(&store, false).unwrap();
    let info = status(&mut projects);
    assert_eq!(info["report"]["total"], 1);
    assert_eq!(info["single_file"], true);
    assert_eq!(info["resume_report"]["processed"], 2);
    let mut batch = begin();
    while batch.step().unwrap() {}
    let mut after = restart(&base);
    let info = status(&mut after);
    assert_eq!(info["resumable"], false);
    let rows = &after.items[0].view.rows;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["history_revision"], 1);
    assert_eq!(rows[0]["evidence"]["assigned_source"], "manual");
    assert_eq!(rows[0]["record"]["observation"]["date"], "2017-02-03");
    assert!(!after.items[0].view.tracking);
}

#[test]
fn legacy_nested_history_restores_in_both_orders_without_rebinding() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let parent = base.join("parent");
    let child = parent.join("child");
    fs::create_dir_all(&child).unwrap();
    let a = database(&base);
    let b = base.join(format!("{}.sqlite", "bd".repeat(32)));
    for (root, db) in [(&parent, &a), (&child, &b)] {
        fs::write(root.join("scene.tscn"), "[gd_scene format=3]\n").unwrap();
        let mut tracker = Tracker::with_key(root, db, &[], KEY).unwrap();
        tracker.reconcile().unwrap();
        File::create_new(db.with_extension("paused")).unwrap();
    }
    let select = |root: PathBuf| {
        Ok(selected(
            &root,
            if root == parent { a.clone() } else { b.clone() },
        ))
    };
    for order in [[&a, &b], [&b, &a]] {
        let mut projects = Projects::default();
        for db in order {
            projects.reopen(db, false, KEY, select).unwrap();
        }
        assert_eq!(projects.items.len(), 2);
        for p in &projects.items {
            assert!(!p.view.tracking && p.index.queued);
            assert_eq!(p.view.rows.len(), 1);
            assert_eq!(database_root(&p.db, KEY).unwrap(), p.root);
            assert!(p.db.with_extension("paused").is_file());
            assert!(p.children.is_empty() && p.exclusions.as_ref().unwrap().is_empty());
        }
        assert_eq!(projects.check(&projects.items[0]), Err("nested_root"));
        let id = projects.items[1].view.id.clone();
        assert_eq!(projects.items[0].view.recording_peers, vec![id.clone()]);
        projects.items[0].reserve(&[], None, None).unwrap();
        assert_eq!(projects.begin(&id, &[], None), Err("recording_overlap"));
        assert_eq!(projects.tracking(&id, true), Err("recording_overlap"));
        projects.items[0].index.request = None;
        projects.items[0].view.tracking = true;
        assert_eq!(
            projects.check_recording_peers(&id),
            Err("recording_overlap")
        );
        projects.items[0].view.tracking = false;
        assert_eq!(projects.check_recording_peers(&id), Ok(()));
    }
    let mut projects = Projects::default();
    projects.restore_with(&base, |_| Ok(KEY), select);
    assert!(projects.unavailable.is_empty());
    assert_eq!(projects.items.len(), 2);
}
