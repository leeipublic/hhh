use super::*;
fn frame(pid: u32, start: u128) -> Frame {
    let key = Execution {
        session: 1,
        pid,
        start,
    };
    Frame {
        apps: [(key, "app".into())].into(),
        front: Some(key),
    }
}
fn replay() -> Capture {
    let mut c = Capture::new("p", "test");
    c.observe(0, Ok(frame(1, 1)), true);
    c
}
#[test]
fn missed_switch() {
    let mut c = replay();
    c.observe(5000, Ok(frame(2, 1)), false);
    let r = c.snapshot(6000);
    assert_eq!(r.summary.gaps[0].from_ms, 0);
    let payload = super::super::projection::project(&r).unwrap();
    assert_eq!(payload["counts"]["apps"], 2);
    assert_eq!(payload["apps"][0]["durationUnknown"], true);
    assert_eq!(r.summary.apps[&2].foreground, [(5000, 6000)]);
}
#[test]
fn session_switch() {
    let mut c = replay();
    c.observe(1000, Ok(frame(1, 1)), false);
    c.observe(1000, Err(Reason::Session), true);
    c.observe(4000, Ok(frame(1, 1)), true);
    assert_eq!(
        c.snapshot(5000).summary.apps[&1].foreground,
        [(0, 1000), (4000, 5000)]
    );
}
#[test]
fn stale_pid() {
    let mut c = replay();
    c.observe(1000, Ok(frame(1, 2)), true);
    assert_eq!(c.snapshot(2000).summary.apps.len(), 2);
}
#[test]
fn listener_teardown() {
    let mut c = replay();
    c.stop(3000);
    c.observe(4000, Ok(frame(2, 2)), true);
    let r = c.snapshot(6000);
    assert_eq!(r.summary.apps.len(), 1);
    assert_eq!(r.summary.gaps[0].reason, Reason::Stopped);
}

#[test]
fn stalled_before_stop_is_not_foreground() {
    let mut c = replay();
    c.observe(1000, Ok(frame(1, 1)), false);
    c.stop(15000);
    let r = c.snapshot(16000);
    assert_eq!(r.summary.apps[&1].foreground, [(0, 1000)]);
    assert_eq!(r.summary.gaps[0].from_ms, 1000);
    assert_eq!(r.summary.gaps[1].reason, Reason::Stopped);
}

#[test]
fn synthetic_eight_hours_and_one_hundred_transitions() {
    let mut c = replay();
    for i in 1..=100 {
        c.observe(i * 1000, Ok(frame(1 + (i % 2) as u32, 1)), true);
    }
    c.observe(105000, Ok(frame(1, 1)), false);
    c.observe(105000, Err(Reason::Locked), true);
    for ms in (110000..405000).step_by(5000) {
        c.observe(ms, Err(Reason::Locked), false);
    }
    for ms in (405000..=28800000).step_by(5000) {
        c.observe(ms, Ok(frame(1, 1)), ms == 405000);
    }
    let mut db = Store::open(std::path::Path::new(":memory:"), [3; 32]).unwrap();
    c.save(&mut db, 28800000, true).unwrap();
    let r = db.verified(&c.id).unwrap();
    assert_eq!(r.summary.gaps.len(), 1);
    assert_eq!(r.summary.gaps[0].to_ms, Some(405000));
    let fg = &r.summary.apps[&2].foreground;
    assert_eq!(fg.len(), 50);
    for (i, &(a, b)) in fg.iter().enumerate() {
        assert_eq!(a, 1000 + 2000 * i as u64);
        assert_eq!(b, a + 1000);
    }
    let total: u64 = r
        .summary
        .apps
        .values()
        .flat_map(|r| &r.foreground)
        .map(|(a, b)| b - a)
        .sum();
    assert_eq!(total, 28500000);
}
#[test]
fn graceful_exit_seals_last_link() {
    let mut sessions = Sessions::default();
    let mut c = replay();
    c.origin = Instant::now() - std::time::Duration::from_secs(2);
    let id = c.id.clone();
    sessions.live.insert("a".into(), c);
    let mut store = Store::open(std::path::Path::new(":memory:"), [1; 32]).unwrap();
    sessions.link("a", 7);
    sessions.shutdown(&mut store).unwrap();
    let record = store.verified(&id).unwrap();
    assert!(record.links.contains_key(&7));
    assert!(!record.interrupted);
    assert!(sessions.live.is_empty());
}
#[test]
fn trust_ends_at_last_verified_frame_on_native_lock() {
    let mut c = replay();
    c.observe(450, Ok(frame(1, 1)), false);
    c.observe(800, Err(Reason::Locked), true);
    c.observe(1800, Err(Reason::Locked), false);
    c.observe(2500, Ok(frame(1, 1)), true);
    let r = c.snapshot(3000);
    assert_eq!(r.summary.apps[&1].foreground, [(0, 450), (2500, 3000)]);
    assert_eq!(r.summary.gaps[0].from_ms, 450);
    assert_eq!(r.summary.gaps[0].to_ms, Some(2500));
    assert_eq!(r.summary.gaps[0].reason, Reason::Locked);
}
#[test]
fn recover_switch_during_read_without_crossing_a_lock() {
    let mut count = 0;
    let (r, n) = stable_sample(
        || {
            count += 1;
            if count == 1 {
                (Err(Reason::Lost), 1)
            } else {
                (Ok(frame(2, 1)), 0)
            }
        },
        0,
    );
    assert_eq!(count, 2);
    assert_eq!(n, 2);
    assert!(r.is_ok());
    let mut calls = 0;
    let (r, _) = stable_sample(
        || {
            calls += 1;
            (Err(Reason::Locked), 1)
        },
        1,
    );
    assert_eq!(calls, 1);
    assert!(matches!(r, Err(Reason::Locked)));
}

#[test]
fn live_summary_never_projects_wall_time_or_private_identity() {
    let mut c = replay();
    c.observe(450, Ok(frame(1, 1)), false);
    let brief = c.live_view(false);
    assert!(brief.get("apps").is_none());
    let view = c.live_view(true);
    assert_eq!(view["apps"][0]["foreground"], 450);
    assert_eq!(view["apps"][0]["front"], true);
    assert!(!view.to_string().contains("pid"));
    c.observe(800, Err(Reason::Locked), true);
    let locked = c.live_view(true);
    assert_eq!(locked["lastGood"], 450);
    assert_eq!(locked["apps"][0]["running"], 450);
    assert_eq!(locked["reason"], "locked");
    c.stop(900);
    c.observe(2500, Ok(frame(2, 2)), true);
    assert_eq!(c.live_view(true)["count"], 1);
    assert_eq!(c.live_view(true)["stopped"], true);
}
