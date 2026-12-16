use hhh_core::{
    activity::{Activity, AppId, Execution, Sample, Session},
    attribution::{Adapter, Focus, Journal, Project, Target},
};
use std::collections::BTreeMap;

const APP: Execution = Execution {
    app: AppId([29; 32]),
    launch: 345,
};
const ORIGIN: [u8; 16] = [41; 16];
const A: Target = Target {
    project: [31; 16],
    logical_file: Some([33; 16]),
};
const B: Target = Target {
    project: A.project,
    logical_file: Some([34; 16]),
};
const P: Target = Target {
    project: A.project,
    logical_file: None,
};
const OTHER: Target = Target {
    project: [32; 16],
    logical_file: A.logical_file,
};
fn sample(t: u64) -> Sample {
    Sample {
        frontmost: Some(APP),
        session: Session::Active(4),
        monotonic_ms: t,
        local_ms: 86_398_000 + t as i64,
        idle_ms: Some(0),
    }
}
fn focus(document: Option<u64>, start: u64, end: u64) -> Focus {
    Focus {
        launch: APP.launch,
        generation: 4,
        document,
        start,
        end,
    }
}
fn adapter(clock: &Activity) -> Option<Adapter> {
    Adapter::grant(clock, APP, 4, ORIGIN, &[(1, A), (2, B), (3, P), (4, OTHER)])
}
fn start() -> (Activity, Adapter) {
    let mut clock = Activity::default();
    clock.running([APP]);
    assert!(adapter(&clock).is_none());
    assert!(clock.grant(APP, false));
    assert!(clock.sample(sample(0)).is_none());
    let granted = adapter(&clock).unwrap();
    (clock, granted)
}

#[test]
fn half_open_intersections_never_credit_an_unknown_tab_or_two_projects() {
    let (mut clock, mut bridge) = start();
    let proof = bridge.challenge(0).unwrap();
    let active = clock.sample(sample(10000)).unwrap();
    let evidence = [
        focus(Some(1), 0, 6000),
        focus(Some(1), 0, 6000),
        focus(Some(2), 3000, 8000),
        focus(Some(4), 5000, 9000),
        focus(None, 1000, 2000),
    ];
    let batch = bridge
        .receive(&clock, APP, 4, 10000, proof, active, &evidence)
        .unwrap();
    assert_eq!(
        batch.totals(),
        BTreeMap::from([
            (Some(A), 2000),
            (Some(P), 2000),
            (Some(OTHER), 1000),
            (None, 5000)
        ])
    );
    assert_eq!(
        batch
            .spans()
            .iter()
            .map(|s| (s.start_ms, s.end_ms, s.target))
            .collect::<Vec<_>>(),
        [
            (0, 1000, A),
            (2000, 3000, A),
            (3000, 5000, P),
            (8000, 9000, OTHER)
        ]
    );
    assert_ne!(batch.spans()[0].session, batch.spans()[1].session);
    assert!(
        bridge
            .receive(&clock, APP, 4, 10000, proof, active, &evidence)
            .is_none()
    );
}

#[test]
fn untrusted_or_discontinuous_frames_close_the_document_grant() {
    for fault in 0..12 {
        let (mut clock, mut bridge) = start();
        let mut caller = APP;
        let mut proof = bridge.challenge(0).unwrap();
        let mut now = 5000;
        let mut generation = 4;
        let mut signals = vec![focus(Some(1), 0, 5000)];
        let active = clock.sample(sample(5000)).unwrap();
        match fault {
            0 => caller.launch += 1,
            1 => generation += 1,
            2 => proof.0[0] ^= 1,
            3 => proof.1 += 1,
            4 => now = 10001,
            5 => signals[0].document = Some(9),
            6 => signals[0].generation = 3,
            7 => signals[0].end = 5001,
            8 => clock.revoke(APP.app),
            9 => bridge.revoke(),
            10 => {
                bridge.challenge(1).unwrap();
            }
            _ => signals.resize(4097, signals[0]),
        }
        assert!(
            bridge
                .receive(&clock, caller, generation, now, proof, active, &signals)
                .is_none()
        );
        assert!(bridge.challenge(10002).is_none());
    }
    let (clock, _) = start();
    assert!(Adapter::grant(&clock, APP, 4, ORIGIN, &[(1, A), (1, OTHER)]).is_none());
    let restarted = Activity::restore(clock.persistent());
    assert!(adapter(&restarted).is_none());
}

#[test]
fn two_database_recovery_midnight_sessions_and_deletion_are_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source");
    let dst = dir.path().join("first");
    let other = dir.path().join("second");
    let journal = || Journal::open(&src, [3; 32]).unwrap();
    let project = || Project::open(&dst, [4; 32], A.project).unwrap();
    let mut source = journal();
    let (mut clock, mut bridge) = start();
    let mut keys = vec![];
    let mut totals = BTreeMap::<Option<Target>, u64>::new();
    for index in 0..120 {
        let t = index * 5000;
        let proof = bridge.challenge(t).unwrap();
        let active = clock.sample(sample(t + 5000)).unwrap();
        let doc = match index {
            0..48 => Some(1),
            48..84 => Some(2),
            84..96 => Some(3),
            _ => None,
        };
        let batch = bridge
            .receive(
                &clock,
                APP,
                4,
                t + 5000,
                proof,
                active,
                &[focus(doc, t, t + 5000)],
            )
            .unwrap();
        for (target, ms) in batch.totals() {
            *totals.entry(target).or_default() += ms;
        }
        let key = source.record(&clock, &bridge, &batch).unwrap();
        assert_eq!(source.record(&clock, &bridge, &batch).unwrap(), key);
        if let Some(id) = key {
            keys.push((id, batch))
        }
    }
    assert_eq!(
        totals,
        BTreeMap::from([
            (Some(A), 240000),
            (Some(B), 180000),
            (Some(P), 60000),
            (None, 120000)
        ])
    );
    assert_eq!(keys.len(), 96);
    drop(source);
    let mut source = journal();
    let mut second = Project::open(&other, [5; 32], OTHER.project).unwrap();
    source.replay(&mut second).unwrap();
    assert!(second.sessions().unwrap().is_empty());
    let mut first = project();
    let db = rusqlite::Connection::open(&dst).unwrap();
    db.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON activity_spans WHEN (SELECT count(*) FROM activity_spans)=2 BEGIN SELECT RAISE(ABORT,'interrupted'); END").unwrap();
    assert_eq!(source.replay(&mut first), Err("storage"));
    assert!(first.sessions().unwrap().is_empty());
    db.execute_batch("DROP TRIGGER fail").unwrap();
    drop(db);
    source.replay(&mut first).unwrap();
    source.replay(&mut first).unwrap();
    let sessions = first.sessions().unwrap();
    assert_eq!(sessions.len(), 3);
    assert_eq!(
        sessions[0].daily_ms,
        BTreeMap::from([(0, 2000), (1, 238000)])
    );
    assert_eq!(sessions[1].daily_ms[&1], 180000);
    assert_eq!(sessions[2].daily_ms[&1], 60000);
    assert_eq!(sessions[2].target, P);
    drop(first);
    assert!(Project::open(&dst, [4; 32], OTHER.project).is_err());
    assert!(Project::open(&dst, [8; 32], A.project).is_err());
    let (key, batch) = &keys[3];
    source.erase(*key).unwrap();
    drop(source);
    let mut source = journal();
    assert_eq!(source.record(&clock, &bridge, batch), Err("stale"));
    let mut first = project();
    source.replay(&mut first).unwrap();
    source.replay(&mut first).unwrap();
    let remaining = first.sessions().unwrap();
    assert_eq!(remaining.len(), 4);
    assert_eq!(
        remaining
            .iter()
            .flat_map(|s| s.daily_ms.values())
            .sum::<u64>(),
        475000
    );
    for file in [&src, &dst, &other] {
        let raw = std::fs::read(file).unwrap();
        for marker in ["logical_file", "session", "start_ms", "origin", "project"] {
            assert!(!raw.windows(marker.len()).any(|s| s == marker.as_bytes()));
        }
    }
}

#[test]
fn pause_and_save_as_invalidate_uncommitted_batches_without_disabling_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("journal"), [3; 32]).unwrap();
    let (mut clock, mut bridge) = start();
    let proof = bridge.challenge(0).unwrap();
    let active = clock.sample(sample(5000)).unwrap();
    let batch = bridge
        .receive(
            &clock,
            APP,
            4,
            5000,
            proof,
            active,
            &[focus(Some(1), 0, 5000)],
        )
        .unwrap();
    bridge.revoke();
    assert!(clock.enabled(APP));
    assert_eq!(journal.record(&clock, &bridge, &batch), Err("revoked"));
    let fresh = Adapter::grant(&clock, APP, 4, ORIGIN, &[(1, OTHER)]).unwrap();
    assert_eq!(journal.record(&clock, &fresh, &batch), Err("revoked"));
    let mut project = Project::open(&dir.path().join("project"), [4; 32], A.project).unwrap();
    journal.replay(&mut project).unwrap();
    assert!(project.sessions().unwrap().is_empty());
}

#[test]
fn app_regrant_never_reactivates_a_document_permit_or_pending_batch() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("source"), [3; 32]).unwrap();
    let (mut clock, mut bridge) = start();
    let proof = bridge.challenge(0).unwrap();
    let active = clock.sample(sample(5000)).unwrap();
    let batch = bridge
        .receive(
            &clock,
            APP,
            4,
            5000,
            proof,
            active,
            &[focus(Some(1), 0, 5000)],
        )
        .unwrap();
    clock.revoke(APP.app);
    assert!(clock.grant(APP, false));
    assert_eq!(journal.record(&clock, &bridge, &batch), Err("revoked"));
    clock.sample(sample(6000));
    let proof = bridge.challenge(6000).unwrap();
    let next = clock.sample(sample(10000)).unwrap();
    assert!(
        bridge
            .receive(
                &clock,
                APP,
                4,
                10000,
                proof,
                next,
                &[focus(Some(1), 6000, 10000)]
            )
            .is_none()
    );
}

#[test]
fn changed_or_stale_intervals_cannot_be_classified() {
    for stale in [false, true] {
        let (mut clock, mut bridge) = start();
        let proof = bridge.challenge(0).unwrap();
        let mut active = clock.sample(sample(5000)).unwrap();
        if stale {
            clock.sample(sample(10000));
        } else {
            active.end_ms -= 100;
        }
        assert!(
            bridge
                .receive(
                    &clock,
                    APP,
                    4,
                    10000,
                    proof,
                    active,
                    &[focus(Some(1), 0, 4900)]
                )
                .is_none()
        );
    }
}
