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
