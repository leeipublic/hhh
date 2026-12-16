use hhh_core::app_session::*;
fn key(pid: u32) -> Execution {
    Execution {
        session: 1,
        pid,
        start: 1,
    }
}
fn snap(ids: &[u32], front: u32) -> Event {
    Event::Snapshot(
        ids.iter().map(|&id| (key(id), id)).collect(),
        Some(key(front)),
    )
}
#[test]
fn minute_preserves_unknown() {
    let mut t = Timeline::default();
    for (sec, e) in [
        (0, snap(&[1], 1)),
        (5, Event::Launch(key(3), 3)),
        (10, Event::Launch(key(2), 2)),
        (12, Event::Foreground(Some(key(2)))),
        (18, Event::Foreground(Some(key(1)))),
        (25, Event::Exit(key(3))),
        (30, Event::Exit(key(2))),
        (40, Event::Interrupt(Reason::Locked)),
        (50, snap(&[1], 1)),
    ] {
        t.apply(sec * 1000, e).unwrap();
    }
    let s = t.finish(60000).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/app-session/minute.json")).unwrap();
    for app in expected["apps"].as_array().unwrap() {
        let row = &s.apps[&(app["id"].as_u64().unwrap() as u32)];
        assert_eq!(serde_json::json!(row.running), app["running"]);
        assert_eq!(serde_json::json!(row.foreground), app["foreground"]);
    }
    assert_eq!(serde_json::json!(s.gaps), expected["gaps"]);
}
#[test]
fn same_name_pid_reuse() {
    let mut t = Timeline::default();
    t.apply(0, snap(&[1], 1)).unwrap();
    let next = Execution { start: 2, ..key(1) };
    t.apply(2, Event::Exit(key(1))).unwrap();
    t.apply(3, Event::Launch(next, 2)).unwrap();
    t.apply(4, Event::Exit(key(1))).unwrap();
    let s = t.finish(6).unwrap();
    assert_eq!(s.apps[&1].running, [(0, 2)]);
    assert_eq!(s.apps[&2].running, [(3, 6)]);
}
#[test]
fn duplicate_event() {
    let mut t = Timeline::default();
    t.apply(0, snap(&[1], 1)).unwrap();
    t.apply(2, Event::Launch(key(2), 1)).unwrap();
    t.apply(2, Event::Launch(key(2), 1)).unwrap();
    t.apply(3, Event::Exit(key(1))).unwrap();
    assert_eq!(t.finish(4).unwrap().apps[&1].running, [(0, 4)]);
}
#[test]
fn lost_transition() {
    let mut t = Timeline::default();
    t.apply(0, snap(&[1], 1)).unwrap();
    t.apply(2, Event::Foreground(None)).unwrap();
    t.apply(5, Event::Foreground(Some(key(7)))).unwrap();
    assert!(t.apply(3, snap(&[1], 1)).is_err());
    t.apply(8, snap(&[1], 1)).unwrap();
    let s = t.finish(10).unwrap();
    assert_eq!(s.apps[&1].foreground, [(0, 2), (8, 10)]);
    assert_eq!(s.gaps[0].from_ms, 5);
}
