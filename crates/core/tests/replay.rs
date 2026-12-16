//! Check real local history against the write sequence, without the OS vault.
use hhh_core::{store::Store, watch::Tracker};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::fs;

#[test]
fn replay_repeated_save_and_revert_have_distinct_predecessors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let file = root.join("single.tscn");
    let db = temp.path().join("qa.sqlite");
    let key = [19; 32];
    let mut tracker = Tracker::with_key(&root, &db, &[], key).unwrap();
    let a = "[gd_scene format=3]\n\n[node name=\"single\" type=\"Node2D\"]\n";
    let b = format!("{a}\n[node name=\"N1\" type=\"Node2D\" parent=\".\"]\n");
    let mut ids = Vec::new();
    for (bytes, expected) in [(a, 1), (a, 1), (&b, 2), (a, 3)] {
        fs::write(&file, bytes).unwrap();
        tracker.reconcile().unwrap();
        let rows = tracker.rows().unwrap();
        assert_eq!(rows.len(), expected);
        let head = Store::open(&db, &root, key)
            .unwrap()
            .head("single.tscn")
            .unwrap()
            .unwrap();
        assert_eq!(
            head.hash,
            Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert_eq!(rows.last().unwrap()["id"], head.id);
        ids.push(head.id);
    }
    assert_eq!(ids[0], ids[1]);
    // Verify actual stored edges, not just a change of displayed state.
    let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut q = conn
        .prepare("SELECT previous FROM versions ORDER BY id")
        .unwrap();
    let edges: Vec<Option<i64>> = q
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(edges, [None, Some(ids[0]), Some(ids[2])]);
}
