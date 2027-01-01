use super::*;
fn db() -> Store {
    Store::open(Path::new(":memory:"), [2; 32]).unwrap()
}
fn sample() -> Record {
    Record {
        project: "secret".into(),
        summary: Summary {
            end: 5000,
            ..Default::default()
        },
        ..Default::default()
    }
}
#[test]
fn tampered_tail() {
    let mut s = db();
    s.append("x", 1, &sample()).unwrap();
    assert!(s.append("x", 1, &sample()).is_err());
    s.seal("x").unwrap();
    assert_eq!(s.verified("x").unwrap().summary.end, 5000);
    s.conn.execute("DELETE FROM batches", []).unwrap();
    assert!(s.verified("x").is_err());
}
#[test]
fn crash_before_seal() {
    let mut s = db();
    s.append("x", 1, &sample()).unwrap();
    assert!(s.verified("x").is_err());
    s.recover().unwrap();
    let r = s.verified("x").unwrap();
    assert_eq!(r.summary.end, 5000);
    assert_eq!(r.summary.gaps[0].to_ms, None);
}
#[test]
fn recovery_moves_a_damaged_session_aside_and_continues() {
    let mut s = db();
    s.append("x", 1, &sample()).unwrap();
    s.append("y", 1, &sample()).unwrap();
    let payload = |s: &Store| -> Vec<u8> {
        s.conn
            .query_row("SELECT payload FROM sessions WHERE id='x'", [], |r| {
                r.get(0)
            })
            .unwrap()
    };
    let before = payload(&s);
    s.conn
        .execute("DELETE FROM batches WHERE id='x'", [])
        .unwrap();
    s.recover().unwrap();
    assert_eq!(s.ids("damaged").unwrap(), ["x"]);
    assert_eq!(payload(&s), before);
    assert!(s.ids("recording").unwrap().is_empty());
    assert!(s.verified("y").unwrap().interrupted);
    assert!(s.verified("x").is_err());
    // A record that is really damaged is tried again and moved aside again.
    s.recover().unwrap();
    assert_eq!(s.ids("damaged").unwrap(), ["x"]);
    assert_eq!(payload(&s), before);
}
#[test]
fn recovery_retries_sessions_moved_aside_under_a_wrong_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app-sessions.sqlite");
    let mut s = Store::open(&path, [1; 32]).unwrap();
    s.append("x", 1, &sample()).unwrap();
    s.append("y", 1, &sample()).unwrap();
    drop(s);
    let mut wrong = Store::open(&path, [2; 32]).unwrap();
    wrong.recover().unwrap();
    assert_eq!(wrong.ids("damaged").unwrap().len(), 2);
    drop(wrong);
    let mut s = Store::open(&path, [1; 32]).unwrap();
    s.recover().unwrap();
    assert!(s.ids("damaged").unwrap().is_empty());
    assert!(s.ids("recording").unwrap().is_empty());
    for id in ["x", "y"] {
        assert!(s.verified(id).unwrap().interrupted);
    }
}
#[test]
fn wrong_key() {
    let mut s = db();
    s.append("x", 1, &sample()).unwrap();
    s.seal("x").unwrap();
    s.key = [0; 32];
    assert!(s.verified("x").is_err());
}
#[test]
fn erase_is_session_wide() {
    let mut s = db();
    s.append("x", 1, &sample()).unwrap();
    s.seal("x").unwrap();
    s.erase("x").unwrap();
    assert!(s.verified("x").is_err());
    assert_eq!(
        s.conn
            .query_row("select count(*) from batches", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
}

#[test]
fn recording_preferences_persist_encrypted_and_refuse_stale_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("settings.sqlite");
    let data = br#"{"mode":"interval","seconds":10}"#;
    let s = Store::open(&file, [3; 32]).unwrap();
    s.save_recording_choice("a", None, &[], data).unwrap();
    drop(s);
    let s = Store::open(&file, [3; 32]).unwrap();
    assert_eq!(
        s.recording_choice("a").unwrap().as_deref(),
        Some(data.as_slice())
    );
    assert_eq!(s.recording_choice("b").unwrap(), None);
    assert_eq!(
        s.save_recording_choice("a", None, &[], b"wrong"),
        Err("stale")
    );
    s.set_preference("ask").unwrap();
    assert_eq!(
        s.save_recording_choice("a", Some(data), &[], b"wrong"),
        Err("stale")
    );
    let bytes = s.recording_blob("recording.v1.a").unwrap().unwrap();
    assert!(!bytes.windows(data.len()).any(|v| v == data));
    s.conn
        .execute(
            "INSERT INTO preferences VALUES ('recording.v1.b',?)",
            [bytes],
        )
        .unwrap();
    assert_eq!(s.recording_choice("b"), Err("damaged"));
}
