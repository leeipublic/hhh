use super::*;
use hhh_core::activity::{AppId, Session};
use std::sync::{Arc, Mutex};

const APP: Execution = Execution {
    app: AppId([7; 32]),
    launch: 8,
};
fn key(_: &std::path::Path) -> Result<[u8; 32]> {
    Ok([9; 32])
}
fn unavailable() -> Option<&'static str> {
    Some("session_unverified")
}
#[derive(Default)]
struct Lab {
    live: Vec<(Execution, String)>,
    endpoint: Option<Sample>,
    calls: usize,
    events: Vec<bool>,
    lost: bool,
    reject_listen: bool,
}
struct Fake(Arc<Mutex<Lab>>);
impl Signals for Fake {
    fn inventory(&mut self) -> Result<(Vec<(Execution, String)>, i64)> {
        let lab = self.0.lock().unwrap();
        if lab.lost {
            return Err("enumeration");
        }
        Ok((lab.live.clone(), 0))
    }
    fn listen(&mut self, on: bool) -> Result<()> {
        if on && self.0.lock().unwrap().reject_listen {
            return Err("listener");
        }
        self.0.lock().unwrap().events.push(on);
        Ok(())
    }
    fn endpoint(&mut self) -> Result<Option<Sample>> {
        let mut l = self.0.lock().unwrap();
        l.calls += 1;
        Ok(l.endpoint)
    }
}
fn setup() -> (tempfile::TempDir, Arc<Mutex<Lab>>, Monitor) {
    let tmp = tempfile::tempdir().unwrap();
    let lab = Arc::new(Mutex::new(Lab {
        live: vec![(APP, "Test editor".into())],
        ..Lab::default()
    }));
    let m = Monitor::new(Box::new(Fake(lab.clone())), tmp.path().join("clock"), key);
    (tmp, lab, m)
}
fn token(m: &mut Monitor) -> String {
    m.handle(Action::Support).unwrap().apps[0].token.clone()
}
fn point(ms: u64, generation: u64) -> Sample {
    Sample {
        monotonic_ms: ms,
        local_ms: ms as i64,
        idle_ms: Some(0),
        session: Session::Active(generation),
        frontmost: Some(APP),
    }
}
#[test]
fn disabled_cannot_be_armed_by_ipc() {
    let temp = tempfile::tempdir().unwrap();
    let host = Host::new(
        None,
        temp.path().join("clock"),
        |_| panic!("vault"),
        unavailable,
    );
    assert_eq!(
        serde_json::to_value(host.call(Action::Support).unwrap()).unwrap(),
        serde_json::json!({"status":"disabled","reason":"session_unverified","apps":[],"canManage":false})
    );
    for cmd in [
        Action::Grant("fake".into(), true),
        Action::Delete("fake".into()),
        Action::Revoke("fake".into()),
    ] {
        assert!(matches!(host.call(cmd), Err("unsupported")));
    }
    assert_eq!(temp.path().read_dir().unwrap().count(), 0);
}
#[test]
fn permission_is_launch_bound_and_clocks_stop_on_loss() {
    let (_tmp, lab, mut m) = setup();
    let first = token(&mut m);
    m.tick().unwrap();
    assert!(!m.path.exists());
    assert_eq!(lab.lock().unwrap().calls, 0);
    m.handle(Action::Grant(first.clone(), false)).unwrap();
    lab.lock().unwrap().live[0].0.launch += 1;
    assert!(matches!(
        m.handle(Action::Grant(first, true)),
        Err("stale_launch")
    ));
    assert_eq!(m.handle(Action::Support).unwrap().apps[0].mode, "off");
    assert_eq!(lab.lock().unwrap().events, [true, false]);
    assert!(m.deadline.is_none());
}
#[test]
fn one_timer_drops_unknown_time_and_deletes_only_local_history() {
    let (_tmp, lab, mut m) = setup();
    let first = token(&mut m);
    m.handle(Action::Grant(first.clone(), true)).unwrap();
    for p in [
        Some(point(0, 1)),
        Some(point(5000, 1)),
        None,
        Some(point(15000, 2)),
        Some(point(20000, 3)),
        Some(point(25000, 3)),
    ] {
        lab.lock().unwrap().endpoint = p;
        m.tick().unwrap();
    }
    let view = m.handle(Action::Support).unwrap();
    assert_eq!(view.apps[0].seconds, Some(10));
    assert_eq!(view.apps[0].mode, "remember");
    assert_eq!(lab.lock().unwrap().events, [true]);
    let view = m.handle(Action::Revoke(first.clone())).unwrap();
    assert!(view.apps[0].seconds.is_none());
    assert!(m.deadline.is_none());
    assert_eq!(m.ledger.as_ref().unwrap().totals(APP.app).unwrap()[&0], 10);
    m.handle(Action::Delete(first)).unwrap();
    assert!(
        m.ledger
            .as_ref()
            .unwrap()
            .totals(APP.app)
            .unwrap()
            .is_empty()
    );
    assert!(
        !std::fs::read(&m.path)
            .unwrap()
            .windows(11)
            .any(|w| w == b"Test editor")
    );
}
#[test]
fn restart_restores_only_explicit_persistence_and_interrupts_on_error() {
    let (_tmp, lab, mut m) = setup();
    let first = token(&mut m);
    m.handle(Action::Grant(first.clone(), true)).unwrap();
    let path = m.path.clone();
    drop(m);
    let host = Host::new(
        Some(Box::new(Fake(lab.clone()))),
        path.clone(),
        key,
        unavailable,
    );
    let view = host.call(Action::Support).unwrap();
    assert_ne!(view.apps[0].token, first);
    assert_eq!(view.apps[0].mode, "remember");
    let now = view.apps[0].token.clone();
    host.call(Action::Grant(now, false)).unwrap();
    lab.lock().unwrap().lost = true;
    assert!(host.call(Action::Support).is_err());
    assert_eq!(host.call(Action::Support).unwrap().status, "interrupted");
    lab.lock().unwrap().lost = false;
    let host = Host::new(Some(Box::new(Fake(lab))), path, key, unavailable);
    assert_eq!(host.call(Action::Support).unwrap().apps[0].mode, "off");
}
#[test]
fn key_failure_or_duplicate_display_names_fail_closed() {
    let (_tmp, lab, mut m) = setup();
    let t = token(&mut m);
    m.key = |_| Err("vault");
    assert!(matches!(m.handle(Action::Grant(t, true)), Err("vault")));
    assert!(!m.path.exists());
    lab.lock().unwrap().live.push((
        Execution {
            app: AppId([9; 32]),
            launch: 1,
        },
        "TEST EDITOR".into(),
    ));
    assert!(matches!(m.handle(Action::Support), Err("ambiguous")));
    assert!(lab.lock().unwrap().events.is_empty());
}

#[test]
fn failed_subscription_cannot_enable_persistence_on_restart() {
    let (_tmp, lab, mut m) = setup();
    let first = token(&mut m);
    lab.lock().unwrap().reject_listen = true;
    assert!(matches!(
        m.handle(Action::Grant(first, true)),
        Err("listener")
    ));
    assert!(m.deadline.is_none());
    let path = m.path.clone();
    drop(m);
    assert!(
        !Ledger::open(&path, [9; 32], [7; 16])
            .unwrap()
            .remembered(APP.app)
    );
}

#[test]
fn unverified_platform_allows_only_explicit_local_cleanup() {
    let (_tmp, lab, mut m) = setup();
    let first = token(&mut m);
    m.handle(Action::Grant(first, true)).unwrap();
    for t in [0, 5000] {
        lab.lock().unwrap().endpoint = Some(point(t, 1));
        m.tick().unwrap();
    }
    let path = m.path.clone();
    drop(m);
    let host = Host::new(None, path.clone(), key, unavailable);
    let status = host.call(Action::Support).unwrap();
    assert!(status.can_manage && status.apps.is_empty());
    assert_eq!(host.call(Action::Reset(false)).unwrap().status, "disabled");
    let db = Ledger::open(&path, [9; 32], [8; 16]).unwrap();
    assert!(!db.remembered(APP.app));
    assert_eq!(db.totals(APP.app).unwrap()[&0], 5);
    host.call(Action::Reset(true)).unwrap();
    assert!(db.totals(APP.app).is_err());
    let db = Ledger::open(&path, [9; 32], [10; 16]).unwrap();
    assert!(db.totals(APP.app).unwrap().is_empty());
}
