//! T04 / AT18. Exercise the explicit reader choice on disposable databases.
//! Each migration call must recover its decision from disk without a live handle.
use hhh_core::{
    store::{
        Store,
        migration::{self, CopyState, activate_copy, read_selected_rows, rollback_copy},
        queue::Queue,
    },
    watch::Tracker,
};
use rusqlite::Connection;
use serde_json::Value;
use std::{fs, path::PathBuf};

const KEY: [u8; 32] = [82; 32];
const WRONG: [u8; 32] = [83; 32];

struct Trial {
    _dir: tempfile::TempDir,
    root: PathBuf,
    source: PathBuf,
    copy: PathBuf,
    backup: PathBuf,
    rows: Vec<Value>,
}

impl Trial {
    fn new(batch: u16) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("input");
        let source = base.join("history");
        let copy = base.join("stage");
        let backup = base.join("safe");
        fs::create_dir(&root).unwrap();
        for name in ["private-a", "private-b"] {
            fs::write(
                root.join(format!("{name}.tscn")),
                format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
            )
            .unwrap();
        }
        let mut tracker = Tracker::with_key(&root, &source, &[], KEY).unwrap();
        tracker.reconcile().unwrap();
        let rows = tracker.rows().unwrap();
        assert_eq!(rows.len(), 2);
        drop(tracker);
        migration::backup_v1(&source, &backup, KEY).unwrap();
        let status = migration::stage_upgrade(&source, &copy, KEY, batch).unwrap();
        assert_eq!(status.complete, batch >= 2);
        Self {
            _dir: dir,
            root,
            source,
            copy,
            backup,
            rows,
        }
    }

    fn activate(&self) -> Result<(), &'static str> {
        activate_copy(&self.source, &self.copy, &self.backup, KEY)
    }

    fn rollback(&self) -> Result<(), &'static str> {
        rollback_copy(&self.source, &self.copy, &self.backup, KEY)
    }

    fn selected(&self) -> Result<Vec<Value>, &'static str> {
        read_selected_rows(&self.source, &self.copy, &self.backup, KEY)
    }

    fn state(&self) -> CopyState {
        migration::staged_status(&self.source, &self.copy, KEY)
            .unwrap()
            .2
    }

    fn protected_bytes(&self) -> [Vec<u8>; 2] {
        [&self.source, &self.backup].map(|path| fs::read(path).unwrap())
    }

    fn assert_originals(&self, before: &[Vec<u8>; 2]) {
        for path in [&self.source, &self.backup] {
            assert_eq!(migration::read_status(path, KEY).unwrap().schema, 1);
            assert_eq!(migration::read_rows(path, KEY).unwrap(), self.rows);
        }
        assert!(
            &self.protected_bytes() == before,
            "source or backup changed"
        );
    }
}

#[test]
fn incomplete_copy_requires_resume_then_explicit_selection_and_reversion() {
    let f = Trial::new(1);
    let before = f.protected_bytes();
    assert!(f.activate().is_err());
    assert!(f.selected().is_err());
    assert!(migration::resume_upgrade(&f.copy, KEY, 1).unwrap().complete);
    assert!(matches!(f.state(), CopyState::Staged));
    assert!(f.selected().is_err());

    f.activate().unwrap();
    assert!(matches!(f.state(), CopyState::Selected));
    assert_eq!(f.selected().unwrap(), f.rows);
    assert!(Store::open(&f.copy, &f.root, KEY).is_err());
    f.assert_originals(&before);

    f.rollback().unwrap();
    assert!(matches!(f.state(), CopyState::Reverted));
    assert_eq!(f.selected().unwrap(), f.rows);
    assert_eq!(migration::read_status(&f.copy, KEY).unwrap().schema, 2);
    assert_eq!(migration::read_rows(&f.copy, KEY).unwrap(), f.rows);
    f.assert_originals(&before);
}

#[test]
fn wrong_key_wrong_snapshot_and_aliases_never_replace_a_vault() {
    let f = Trial::new(2);
    let before = f.protected_bytes();
    // A real backup signed with the same key, with the same project and
    // versions, but from a later epoch. Counts and displayed rows cannot tell.
    let other = f.source.with_file_name("other");
    migration::backup_v1(&f.source, &other, KEY).unwrap();
    Store::open(&other, &f.root, KEY)
        .unwrap()
        .begin_epoch()
        .unwrap();
    assert_eq!(migration::read_rows(&other, KEY).unwrap(), f.rows);
    let unrelated = fs::read(&other).unwrap();
    assert!(activate_copy(&f.source, &f.copy, &f.backup, WRONG).is_err());
    assert!(activate_copy(&f.source, &other, &f.backup, KEY).is_err());
    for bad in [&other, &f.source, &f.copy] {
        assert!(activate_copy(&f.source, &f.copy, bad, KEY).is_err());
    }
    assert!(matches!(f.state(), CopyState::Staged));
    f.activate().unwrap();
    assert!(read_selected_rows(&f.source, &f.copy, &f.backup, WRONG).is_err());
    assert!(rollback_copy(&f.source, &f.copy, &f.backup, WRONG).is_err());
    assert!(rollback_copy(&f.source, &f.copy, &other, KEY).is_err());
    assert!(matches!(f.state(), CopyState::Selected));
    assert_eq!(f.selected().unwrap(), f.rows);
    assert!(fs::read(&other).unwrap() == unrelated);
    f.assert_originals(&before);
}

#[test]
fn live_writer_prevents_switching_even_when_idle() {
    let f = Trial::new(2);
    let writer = Store::open(&f.source, &f.root, KEY).unwrap();
    assert!(f.activate().is_err());
    drop(writer);
    f.activate().unwrap();
    let writer = Store::open(&f.source, &f.root, KEY).unwrap();
    assert!(f.rollback().is_err());
    drop(writer);
    assert!(matches!(f.state(), CopyState::Selected));
    f.rollback().unwrap();
}

#[test]
fn same_rows_after_a_source_write_are_stale() {
    for active in [false, true] {
        let f = Trial::new(2);
        if active {
            f.activate().unwrap();
        }
        Store::open(&f.source, &f.root, KEY)
            .unwrap()
            .begin_epoch()
            .unwrap();
        let changed = f.protected_bytes();
        assert!(matches!(f.state(), CopyState::Stale));
        assert!(f.activate().is_err());
        assert!(f.selected().is_err());
        assert!(f.rollback().is_err());
        f.assert_originals(&changed);
    }
}

#[test]
fn intact_foreign_keys_do_not_prove_the_file_mapping() {
    for active in [false, true] {
        let f = Trial::new(2);
        let before = f.protected_bytes();
        if active {
            f.activate().unwrap();
        }
        let db = Connection::open(&f.copy).unwrap();
        assert_eq!(db.execute(
            "UPDATE version_files SET logical_file_id=(SELECT logical_file_id FROM version_files WHERE version=2) WHERE version=1",
            [],
        ).unwrap(), 1);
        assert!(
            !db.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
        drop(db);
        assert!(f.activate().is_err());
        assert!(f.selected().is_err());
        f.assert_originals(&before);
    }
}

#[test]
fn a_new_v2_job_survives_a_refused_rollback() {
    let f = Trial::new(2);
    let before = f.protected_bytes();
    f.activate().unwrap();
    let file = f.root.join("private-a.tscn");
    let mut queue = Queue::resume(&f.copy, &f.root, KEY).unwrap();
    queue.admit(&file, 0).unwrap();
    drop(queue);
    assert!(matches!(f.state(), CopyState::ForwardOnly));
    assert!(f.rollback().is_err());
    assert!(matches!(f.state(), CopyState::ForwardOnly));
    assert_eq!(migration::read_rows(&f.copy, KEY).unwrap(), f.rows);
    let mut reopened = Queue::resume(&f.copy, &f.root, KEY).unwrap();
    let ticket = reopened.claim(0).unwrap().unwrap();
    assert_eq!(ticket.path(), file);
    reopened.finish(&ticket).unwrap();
    drop(reopened);
    // Emptying the queue does not make it safe to rewind.
    assert!(f.rollback().is_err());
    f.assert_originals(&before);
}

#[test]
#[ignore = "10,000 synthetic encrypted versions, run separately on local storage"]
fn ten_thousand_versions_survive_reader_switch_and_restore() {
    use hhh_core::store::Commit;
    use std::time::Instant;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let source = base.join("source");
    let copy = base.join("stage");
    let backup = base.join("safe");
    let restored = base.join("restore");
    let root = base.join("input");
    fs::create_dir(&root).unwrap();
    let mut writer = Store::open(&source, &root, KEY).unwrap();
    let epoch = writer.begin_epoch().unwrap();
    let document: Value = serde_json::from_str(include_str!(
        "../../../fixtures/contracts/approved-docx.json"
    ))
    .unwrap();
    let mut record = document["record"].clone();
    let cache = [[0x61; 32]; 48];
    for id in 1..=10_000i64 {
        let file = (id - 1) / 10;
        let first = (id - 1) % 10 == 0;
        let hash = format!("{id:064x}");
        record["delivered_file_sha256"] = Value::String(hash.clone());
        let committed = writer
            .commit(Commit {
                epoch,
                relative: &format!("batch/{file}.docx"),
                identity: &format!("test-{file}"),
                hash: &hash,
                record: &record,
                previous: (!first).then_some(id - 1),
                tokens: Some(&cache),
            })
            .unwrap();
        assert_eq!(committed, Some(id));
    }
    let expected = writer.rows().unwrap();
    drop(writer);
    assert_eq!(expected.len(), 10_000);
    let start = Instant::now();
    migration::backup_v1(&source, &backup, KEY).unwrap();
    let mut status = migration::stage_upgrade(&source, &copy, KEY, 2500).unwrap();
    for prefix in [2500, 5000, 7500] {
        assert_eq!(status.mapped, prefix);
        assert!(!status.complete);
        status = migration::resume_upgrade(&copy, KEY, 2500).unwrap();
    }
    assert!(status.complete);
    assert_eq!(status.mapped, 10_000);
    let staged_ms = start.elapsed().as_millis();
    let start = Instant::now();
    activate_copy(&source, &copy, &backup, KEY).unwrap();
    let switch_ms = start.elapsed().as_millis();
    assert!(read_selected_rows(&source, &copy, &backup, KEY).unwrap() == expected);
    rollback_copy(&source, &copy, &backup, KEY).unwrap();
    migration::restore_v1(&copy, &backup, &restored, KEY).unwrap();
    for original in [&restored, &source, &backup] {
        assert!(migration::read_rows(original, KEY).unwrap() == expected);
    }
    println!(
        "mapped=10000/10000 batches=4 source_bytes={} copy_bytes={} backup_and_stage_ms={staged_ms} activate_ms={switch_ms}",
        fs::metadata(&source).unwrap().len(),
        fs::metadata(&copy).unwrap().len()
    );
}

#[test]
fn selected_reader_rechecks_missing_backup_and_replaced_root() {
    let f = Trial::new(2);
    f.activate().unwrap();
    let saved = f.backup.with_extension("saved");
    fs::rename(&f.backup, &saved).unwrap();
    assert!(f.selected().is_err());
    assert!(!f.backup.exists());
    fs::rename(&saved, &f.backup).unwrap();
    assert_eq!(f.selected().unwrap(), f.rows);
    let old = f.root.with_extension("old");
    fs::rename(&f.root, &old).unwrap();
    fs::create_dir(&f.root).unwrap();
    assert!(f.selected().is_err());
    assert!(f.rollback().is_err());
    assert!(fs::read_dir(&f.root).unwrap().next().is_none());
    assert_eq!(migration::read_rows(&f.source, KEY).unwrap(), f.rows);
}
