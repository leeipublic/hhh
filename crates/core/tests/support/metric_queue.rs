//! Two disposable databases simulate the local approval queue and independent
//! receipts. A lost response must not roll back a committed receipt.
use super::{Outcome, classify, corpus, trial};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
enum Registry {
    Unsupported,
    Accepted,
    Retired,
}
use Registry::*;

fn open(path: &std::path::Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS items (
        id INTEGER PRIMARY KEY, raw BLOB NOT NULL, digest BLOB NOT NULL,
        closed INTEGER NOT NULL DEFAULT 0
    )",
    )
    .unwrap();
    db
}

fn read(db: &Connection, id: i64) -> Result<Vec<u8>, &'static str> {
    let (raw, digest, closed): (Vec<u8>, Vec<u8>, bool) = db
        .query_row(
            "SELECT raw,digest,closed FROM items WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .unwrap()
        .ok_or("absent")?;
    if closed {
        return Err("closed");
    }
    if digest != Sha256::digest(&raw).as_slice() {
        return Err("changed");
    }
    classify(&raw)?;
    Ok(raw)
}
fn approve(db: &Connection, id: i64, preview: &[u8], raw: &[u8], consent: bool) -> Outcome {
    let kind = classify(raw)?;
    if !consent || preview != raw {
        return Err("preview");
    }
    let digest = Sha256::digest(raw);
    if db
        .execute(
            "INSERT OR IGNORE INTO items(id,raw,digest) VALUES(?,?,?)",
            params![id, raw, digest.as_slice()],
        )
        .unwrap()
        == 0
    {
        return if read(db, id)? == raw {
            Ok("duplicate")
        } else {
            Err("key_conflict")
        };
    }
    Ok(kind)
}
fn close(db: &Connection, id: i64) {
    assert_eq!(
        db.execute("UPDATE items SET closed=1 WHERE id=?", [id])
            .unwrap(),
        1
    );
}

fn send(
    local: &Connection,
    server: &Connection,
    id: i64,
    registry: Registry,
    lose_reply: bool,
) -> Outcome {
    let raw = read(local, id)?;
    if classify(&raw)? == "trial" && !matches!(registry, Accepted) {
        return Err("unsupported");
    }
    let outcome = approve(server, id, &raw, &raw, true)?;
    if lose_reply {
        return Err("offline");
    }
    close(local, id);
    Ok(outcome)
}

#[test]
fn rollout_restart_replay_and_retirement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.db");
    let remote = dir.path().join("receipts.db");
    let local = open(&path);
    let server = open(&remote);
    let legacy = corpus()
        .into_iter()
        .find(|c| c.expected == "legacy")
        .unwrap()
        .raw
        .into_bytes();
    let zero = trial(0).to_string().into_bytes();
    let mut revised = zero.clone();
    revised.push(b' ');
    assert_eq!(approve(&local, 1, &legacy, &legacy, true), Ok("legacy"));
    assert_eq!(approve(&local, 2, &zero, &zero, false), Err("preview"));
    assert_eq!(approve(&local, 2, &zero, &revised, true), Err("preview"));
    assert_eq!(read(&local, 2), Err("absent"));
    assert_eq!(approve(&local, 2, &zero, &zero, true), Ok("trial"));
    assert_eq!(
        approve(&local, 2, &revised, &revised, true),
        Err("key_conflict")
    );
    assert_eq!(approve(&local, 3, &revised, &revised, true), Ok("trial"));
    assert_eq!(
        send(&local, &server, 2, Unsupported, false),
        Err("unsupported")
    );
    assert_eq!(read(&server, 2), Err("absent"));
    assert_eq!(send(&local, &server, 1, Unsupported, true), Err("offline"));
    assert_eq!(send(&local, &server, 2, Accepted, true), Err("offline"));
    drop((local, server));
    let local = open(&path);
    let server = open(&remote);
    for (id, expected) in [(1, &legacy), (2, &zero)] {
        assert_eq!(&read(&local, id).unwrap(), expected);
        assert_eq!(&read(&server, id).unwrap(), expected);
        assert_eq!(send(&local, &server, id, Accepted, false), Ok("duplicate"));
        assert_eq!(send(&local, &server, id, Accepted, false), Err("closed"));
    }
    assert_eq!(
        server
            .query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i32>(0))
            .unwrap(),
        2
    );
    assert_eq!(send(&local, &server, 3, Retired, false), Err("unsupported"));
    assert_eq!(read(&server, 3), Err("absent"));
    assert_eq!(read(&server, 2), Ok(zero.clone()));
    close(&server, 2);
    assert_eq!(approve(&server, 2, &zero, &zero, true), Err("closed"));
    assert_eq!(read(&server, 1), Ok(legacy));
    local
        .execute("UPDATE items SET raw=? WHERE id=3", [zero])
        .unwrap();
    assert_eq!(send(&local, &server, 3, Accepted, false), Err("changed"));
    assert_eq!(read(&server, 3), Err("absent"));
}

#[test]
fn comparison_and_capabilities_are_required_before_preview() {
    fn preview(
        local: bool,
        registry: Registry,
        comparison: Option<u32>,
    ) -> Result<Vec<u8>, &'static str> {
        if !local || !matches!(registry, Accepted) {
            return Err("unsupported");
        }
        let raw = trial(comparison.ok_or("missing_basis")?)
            .to_string()
            .into_bytes();
        classify(&raw)?;
        Ok(raw)
    }
    for state in [Unsupported, Retired] {
        assert_eq!(preview(true, state, Some(0)), Err("unsupported"));
    }
    assert_eq!(preview(false, Accepted, Some(0)), Err("unsupported"));
    assert_eq!(preview(true, Accepted, None), Err("missing_basis"));
    assert_eq!(preview(true, Accepted, Some(u32::MAX)), Err("invalid"));
    assert_eq!(
        preview(true, Accepted, Some(0)),
        Ok(trial(0).to_string().into_bytes())
    );
}
