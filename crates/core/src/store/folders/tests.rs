//! T10: real file identities and SQLite transactions, independent of event delivery.
use crate::{
    scope::Scope,
    store::{Commit, Store, migration},
    watch::Tracker,
};
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

type Member = (String, String, String);
const KEY: [u8; 32] = [74; 32];
const FROM: &str = "private-original";
#[cfg(windows)]
const TO: &str = r"sub\private-moved";
#[cfg(not(windows))]
const TO: &str = "sub/private-moved";
fn native(s: String) -> String {
    s.replace('/', std::path::MAIN_SEPARATOR_STR)
}
fn members(root: &Path) -> Vec<Member> {
    let scope = Scope::new(root, &[]).unwrap();
    ["a.tscn", "nested/b.tscn"]
        .map(|part| {
            let old = native(format!("{FROM}/{part}"));
            let new = native(format!("{TO}/{part}"));
            let id = scope.open(&root.join(&new)).unwrap().identity;
            (old, new, id)
        })
        .to_vec()
}
fn record(store: &mut Store, epoch: u64, name: &str, identity: &str, previous: Option<i64>) -> i64 {
    store
        .commit(Commit {
            epoch,
            relative: name,
            identity,
            previous,
            hash: if previous.is_some() { "new" } else { "initial" },
            record: &serde_json::json!({"observation":{"source":"local_snapshot","format":"tscn"}}),
            tokens: Some(&[[2; 32]]),
        })
        .unwrap()
        .unwrap()
}
struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
    file: PathBuf,
    epoch: u64,
    moves: Vec<Member>,
}
fn fixture() -> (Fixture, Store) {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("root");
    let file = base.join("history");
    fs::create_dir_all(root.join(FROM).join("nested")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    drop(Tracker::with_key(&root, &file, &[format!("{TO}/excluded").into()], KEY).unwrap());
    let mut store = Store::open(&file, &root, KEY).unwrap();
    let epoch = store.begin_epoch().unwrap();
    store.recover_intents(epoch).unwrap();
    store.set_scan_dirty(epoch, false).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    for part in ["a.tscn", "nested/b.tscn"] {
        let old = native(format!("{FROM}/{part}"));
        fs::write(root.join(&old), b"[gd_scene format=3]\n").unwrap();
        let id = scope.open(&root.join(&old)).unwrap().identity;
        record(&mut store, epoch, &old, &id, None);
    }
    fs::rename(root.join(FROM), root.join(TO)).unwrap();
    let moves = members(&root);
    (
        Fixture {
            temp,
            root,
            file,
            epoch,
            moves,
        },
        store,
    )
}
fn assert_positions(store: &Store, moves: &[Member], moved: bool) {
    for (i, (old, new, identity)) in moves.iter().enumerate() {
        let (present, absent) = if moved { (new, old) } else { (old, new) };
        let h = store.head(present).unwrap().unwrap();
        assert_eq!(h.id, i as i64 + 1);
        assert_eq!(h.identity, *identity);
        assert_eq!(h.tokens, Some(vec![[2; 32]]));
        assert_eq!(h.revision.unwrap().number, if moved { 2 } else { 1 });
        assert!(store.head(absent).unwrap().is_none());
    }
    assert_eq!(store.rows().unwrap().len(), 2);
}
#[test]
fn one_encrypted_subtree_revision_preserves_snapshots_and_survives_backup() {
    let (f, mut store) = fixture();
    let reader = Store::open(&f.file, &f.root, KEY).unwrap();
    let before = store
        .head(&f.moves[1].0)
        .unwrap()
        .unwrap()
        .revision
        .unwrap();
    assert_eq!(
        store.move_folder(f.epoch, FROM, TO, &f.moves, || {
            assert_positions(&reader, &f.moves, false);
            Ok(())
        }),
        Ok(2)
    );
    assert_positions(&reader, &f.moves, true);
    drop(reader);
    let db = Connection::open(&f.file).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*),min(subtree_revision),max(last_seq) FROM live_folder_moves",
            [],
            |r| Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?
            ))
        )
        .unwrap(),
        (1, 1, 4)
    );
    let (old, new, identity) = &f.moves[1];
    let rows = store.rows().unwrap();
    assert_eq!(rows[1]["relative"], *old);
    assert_eq!(rows[1]["currentRelative"], *new);
    for item in fs::read_dir(f.temp.path()).unwrap() {
        let path = item.unwrap().path();
        if path.is_file() {
            let bytes = fs::read(path).unwrap();
            for private in [FROM, TO, identity.as_str()] {
                assert!(
                    !bytes
                        .windows(private.len())
                        .any(|s| s == private.as_bytes())
                );
            }
        }
    }
    drop(db);
    drop(store);
    let copy = f.temp.path().join("backup");
    migration::backup_v1(&f.file, &copy, KEY).unwrap();
    let mut restored = Store::open(&copy, &f.root, KEY).unwrap();
    assert_positions(&restored, &f.moves, true);
    record(&mut restored, f.epoch, new, identity, Some(2));
    let edited = restored.head(new).unwrap().unwrap().revision.unwrap();
    assert_eq!(edited.file_id, before.file_id);
    assert_eq!(edited.number, 3);
    assert_eq!(restored.rows().unwrap()[2]["previous"], 2);
    let db = Connection::open(&f.file).unwrap();
    db.execute_batch("UPDATE live_folder_moves SET payload=zeroblob(length(payload))")
        .unwrap();
    drop(db);
    assert_eq!(
        migration::backup_v1(&f.file, &f.temp.path().join("damaged"), KEY),
        Err("decrypt")
    );
}
#[test]
fn second_child_failure_and_final_validation_roll_back_the_whole_batch() {
    let (f, mut store) = fixture();
    let db = Connection::open(&f.file).unwrap();
    db.execute_batch("CREATE TRIGGER fail_last BEFORE INSERT ON locations WHEN NEW.seq=4 BEGIN SELECT RAISE(ABORT,'stop'); END;").unwrap();
    assert_eq!(
        store.move_folder(f.epoch, FROM, TO, &f.moves, || Ok(())),
        Err("storage")
    );
    db.execute_batch("DROP TRIGGER fail_last").unwrap();
    assert!(!db.table_exists(None, "live_folder_moves").unwrap());
    assert_positions(&store, &f.moves, false);
    assert_eq!(
        store.move_folder(f.epoch, FROM, TO, &f.moves, || Err("unstable")),
        Err("unstable")
    );
    assert_positions(&store, &f.moves, false);
    assert_eq!(
        db.query_row("SELECT count(*) FROM locations", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        store.move_folder(f.epoch, FROM, TO, &f.moves, || Ok(())),
        Ok(2)
    );
    assert_positions(&store, &f.moves, true);
}
#[test]
fn ambiguous_paths_outstanding_work_and_a_displaced_observer_cannot_publish() {
    let (f, mut store) = fixture();
    for path in [&f.moves[1].0, &f.moves[1].1] {
        let seq = store.admit_intent(f.epoch, path).unwrap();
        store.claim_intent(f.epoch, seq, path).unwrap();
        assert_eq!(
            store.move_folder(f.epoch, FROM, TO, &f.moves, || Ok(())),
            Err("stale")
        );
        assert_eq!(store.queue_status().unwrap().pending, 1);
        store.abandon_intent(f.epoch, seq).unwrap();
    }
    for (from, to) in [
        ("", TO),
        (FROM, "PRIVATE-ORIGINAL"),
        ("caf\u{e9}", "cafe\u{301}"),
        (FROM, "sub/../other"),
    ] {
        assert!(
            store
                .move_folder(f.epoch, from, to, &f.moves, || Ok(()))
                .is_err()
        );
    }
    assert_eq!(
        store.move_folder(
            f.epoch,
            FROM,
            TO,
            &vec![f.moves[0].clone(); super::LIMIT + 1],
            || Ok(())
        ),
        Err("limited")
    );
    let mut invalid = f.moves.clone();
    invalid[1].2 = invalid[0].2.clone();
    assert_eq!(
        store.move_folder(f.epoch, FROM, TO, &invalid, || Ok(())),
        Err("stale")
    );
    invalid[1].1 = native(format!("{TO}/excluded/b.tscn"));
    assert_eq!(
        store.move_folder(f.epoch, FROM, TO, &invalid, || Ok(())),
        Err("outside_scope")
    );
    let next = store.begin_epoch().unwrap();
    assert_eq!(
        store.move_folder(f.epoch, FROM, TO, &f.moves, || Ok(())),
        Err("stale")
    );
    fs::create_dir(f.root.join(FROM)).unwrap();
    assert_eq!(
        store.move_folder(next, FROM, TO, &f.moves, || Ok(())),
        Err("stale")
    );
    assert_positions(&store, &f.moves, false);
}

#[test]
fn kill_before_commit_leaves_no_partial_move() {
    const CHILD: &str = "HHH_FOLDER_EXPECTED_EPOCH";
    if let Ok(n) = std::env::var(CHILD) {
        let base = std::env::current_dir().unwrap().canonicalize().unwrap();
        let root = base.join("root");
        let mut store = Store::open(&base.join("history"), &root, KEY).unwrap();
        let _ = store.move_folder(n.parse().unwrap(), FROM, TO, &members(&root), || {
            fs::write("prepared", b"ok").unwrap();
            std::thread::sleep(Duration::from_secs(30));
            Err("timeout")
        });
        panic!("worker not killed");
    }
    let (f, store) = fixture();
    drop(store);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "store::folders::tests::kill_before_commit_leaves_no_partial_move",
        ])
        .current_dir(f.temp.path())
        .env(CHILD, f.epoch.to_string())
        .spawn()
        .unwrap();
    let ready = f.temp.path().join("prepared");
    for _ in 0..1000 {
        if ready.exists() || child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(ready.exists());
    let mut reopened = Store::open(&f.file, &f.root, KEY).unwrap();
    assert_positions(&reopened, &f.moves, false);
    assert_eq!(
        reopened.move_folder(f.epoch, FROM, TO, &f.moves, || Ok(())),
        Ok(2)
    );
    assert_positions(&reopened, &f.moves, true);
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn pending_folder_is_encrypted_and_atomic_with_intent_retirement() {
    let (f, mut store) = fixture();
    for name in [&f.moves[0].0, &f.moves[1].1, "other.docx"] {
        store.admit_intent(f.epoch, name).unwrap();
    }
    let db = Connection::open(&f.file).unwrap();
    db.execute_batch("CREATE TRIGGER stop_retire BEFORE DELETE ON live_intents BEGIN SELECT RAISE(ABORT,'blocked'); END;").unwrap();
    assert!(matches!(
        store.prepare_folder(f.epoch, FROM, TO, &f.moves, [3; 32]),
        Err("storage")
    ));
    assert!(store.pending_folder().unwrap().is_none());
    assert_eq!(store.queue_status().unwrap().pending, 3);
    db.execute_batch("DROP TRIGGER stop_retire").unwrap();
    let pending = store
        .prepare_folder(f.epoch, FROM, TO, &f.moves, [3; 32])
        .unwrap();
    assert_eq!(store.queue_status().unwrap().pending, 1);
    assert!(store.queue_status().unwrap().dirty);
    assert_eq!(store.set_scan_dirty(f.epoch, false), Err("pending"));
    assert_eq!(
        store.finish_folder(f.epoch, &pending, || Err("unstable")),
        Err("unstable")
    );
    assert!(store.pending_folder().unwrap().is_some());
    assert_positions(&store, &f.moves, false);
    for file in fs::read_dir(f.temp.path())
        .unwrap()
        .flatten()
        .filter(|file| file.path().is_file())
    {
        let data = fs::read(file.path()).unwrap();
        for name in [FROM, TO, f.moves[1].2.as_str()] {
            assert!(!data.windows(name.len()).any(|p| p == name.as_bytes()));
        }
    }
    db.execute_batch("UPDATE live_pending_folder SET payload=zeroblob(length(payload))")
        .unwrap();
    assert!(matches!(store.pending_folder(), Err("decrypt")));
    assert_eq!(
        store.finish_folder(f.epoch, &pending, || Ok(())),
        Err("stale")
    );
    assert_positions(&store, &f.moves, false);
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn pending_folder_blocks_upgrade_and_is_cancelled_by_rebind() {
    let (f, mut store) = fixture();
    store
        .prepare_folder(f.epoch, FROM, TO, &f.moves, [4; 32])
        .unwrap();
    assert_eq!(store.set_scan_dirty(f.epoch, false), Err("pending"));
    drop(store);
    assert_eq!(
        migration::prepare_copy(&f.file, &f.temp.path().join("upgrade"), KEY),
        Err("incompatible_history")
    );
    let backup = f.temp.path().join("backup");
    let scope = Scope::new(&f.root, &[]).unwrap();
    migration::rebind_v1(&f.file, &backup, KEY, f.epoch, &scope, &[]).unwrap();
    let current = Store::open(&f.file, &f.root, KEY).unwrap();
    assert!(current.pending_folder().unwrap().is_none());
    assert!(current.queue_status().unwrap().dirty);
    assert_positions(&current, &f.moves, false);
    let copy = Store::open(&backup, &f.root, KEY).unwrap();
    assert!(copy.pending_folder().unwrap().is_some());
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn pending_folder_cannot_overwrite_a_newer_head_or_owner() {
    let (f, mut store) = fixture();
    let ticket = store
        .prepare_folder(f.epoch, FROM, TO, &f.moves, [5; 32])
        .unwrap();
    let epoch = store.begin_epoch().unwrap();
    assert_eq!(
        store.finish_folder(f.epoch, &ticket, || Ok(())),
        Err("stale")
    );
    assert_eq!(store.discard_folder(f.epoch, &ticket), Err("stale"));
    record(&mut store, epoch, &f.moves[0].0, &f.moves[0].2, Some(1));
    assert_eq!(store.finish_folder(epoch, &ticket, || Ok(())), Err("stale"));
    assert!(store.pending_folder().unwrap().is_some());
    assert_eq!(store.head(&f.moves[0].0).unwrap().unwrap().id, 3);
    assert!(store.head(&f.moves[1].1).unwrap().is_none());
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn pending_folder_replay_after_discard_is_stale() {
    let (f, mut store) = fixture();
    let ticket = store
        .prepare_folder(f.epoch, FROM, TO, &f.moves, [6; 32])
        .unwrap();
    let db = Connection::open(&f.file).unwrap();
    db.execute_batch("CREATE TEMP TABLE saved AS SELECT * FROM live_pending_folder")
        .unwrap();
    store.discard_folder(f.epoch, &ticket).unwrap();
    db.execute_batch("INSERT INTO live_pending_folder SELECT * FROM saved")
        .unwrap();
    let replay = store.pending_folder().unwrap().unwrap();
    assert_eq!(
        store.finish_folder(f.epoch, &replay, || Ok(())),
        Err("stale")
    );
    assert_positions(&store, &f.moves, false);
}
