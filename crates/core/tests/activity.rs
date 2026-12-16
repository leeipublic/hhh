use hhh_core::activity::{Activity, AppId, Execution, Interval, Sample, Session, union};

const PHOTO: Execution = Execution {
    app: AppId([1; 32]),
    launch: 41,
};
const VECTOR: Execution = Execution {
    app: AppId([2; 32]),
    launch: 42,
};
const DAY: i64 = 86_400_000;

fn at(ms: u64) -> Sample {
    Sample {
        frontmost: Some(PHOTO),
        session: Session::Active(1),
        monotonic_ms: ms,
        idle_ms: Some(0),
        local_ms: DAY - 2_000 + ms as i64,
    }
}

fn allowed() -> Activity {
    let mut a = Activity::default();
    a.running([PHOTO, VECTOR]);
    assert!(a.grant(PHOTO, false));
    a
}

fn during_lock() -> Vec<Interval> {
    let mut a = allowed();
    [
        at(0),
        Sample {
            session: Session::Locked,
            ..at(5_000)
        },
        at(10_000),
    ]
    .into_iter()
    .filter_map(|point| a.sample(point))
    .collect()
}

#[test]
fn activity_12() {
    assert_eq!(union(&during_lock()), 0);
    for interrupted in [
        Sample {
            session: Session::Sleeping,
            ..at(5_000)
        },
        Sample {
            session: Session::Unknown,
            ..at(5_000)
        },
        Sample {
            session: Session::Active(2),
            ..at(5_000)
        },
        Sample {
            idle_ms: None,
            ..at(5_000)
        },
        Sample {
            idle_ms: Some(300_001),
            ..at(5_000)
        },
        Sample {
            frontmost: None,
            ..at(5_000)
        },
        Sample {
            frontmost: Some(VECTOR),
            ..at(5_000)
        },
    ] {
        let mut a = allowed();
        for s in [at(0), interrupted, at(10_000)] {
            assert_eq!(a.sample(s), None);
        }
        assert_eq!(union(&[a.sample(at(15_000)).unwrap()]), 5);
    }
}

#[test]
fn windows_share_an_identity_but_unknown_and_reused_processes_have_no_grant() {
    let mut a = Activity::default();
    let unknown = Execution {
        app: AppId([0; 32]),
        launch: PHOTO.launch,
    };
    a.running([
        PHOTO,
        PHOTO,
        VECTOR,
        unknown,
        Execution { launch: 0, ..PHOTO },
    ]);
    assert_eq!(a.apps(), [PHOTO.app, VECTOR.app].into_iter().collect());
    assert!(!a.enabled(PHOTO));
    assert!(!a.grant(unknown, true));
    assert!(a.grant(PHOTO, false));
    assert!(a.enabled(PHOTO));
    assert!(!a.enabled(VECTOR));
    let restarted = Execution {
        launch: 50,
        ..PHOTO
    };
    a.running([restarted]);
    assert!(!a.enabled(PHOTO));
    assert!(!a.enabled(restarted));
    assert!(!a.grant(PHOTO, true));
    assert!(a.persistent().is_empty());
    assert!(a.grant(restarted, false));
    a.running([]);
    a.running([restarted]);
    assert!(!a.enabled(restarted));
}

#[test]
fn only_explicit_opt_ins_survive_restart_and_revoke_closes_immediately() {
    let mut a = allowed();
    assert!(a.grant(VECTOR, true));
    assert_eq!(a.persistent(), [VECTOR.app]);
    let mut next = Activity::restore(a.persistent());
    assert!(next.apps().is_empty());
    let other = Execution {
        app: PHOTO.app,
        launch: VECTOR.launch,
    };
    let relaunched = Execution {
        launch: 60,
        ..VECTOR
    };
    next.running([other, relaunched]);
    assert!(!next.enabled(other));
    assert!(next.enabled(relaunched));
    let point = |ms| Sample {
        frontmost: Some(relaunched),
        ..at(ms)
    };
    assert!(next.sample(point(0)).is_none());
    assert!(next.sample(point(5_000)).is_some());
    next.revoke(VECTOR.app);
    assert!(next.persistent().is_empty());
    assert!(!next.enabled(relaunched));
    assert!(next.grant(relaunched, false));
    assert!(next.sample(point(10_000)).is_none());
    assert!(next.persistent().is_empty());
}

#[test]
fn missing_signals_and_clock_reversal_never_contribute_time() {
    let mut a = allowed();
    a.sample(at(0));
    assert!(a.sample(at(600_000)).is_none());
    assert!(a.sample(at(610_001)).is_none());
    assert!(a.sample(at(610_000)).is_none());
    a.sample(at(620_000));
    assert!(
        a.sample(Sample {
            local_ms: 5,
            ..at(625_000)
        })
        .is_none()
    );
    a.sample(at(630_000));
    assert!(
        a.sample(Sample {
            local_ms: DAY * 2,
            ..at(635_000)
        })
        .is_none()
    );
    a.sample(at(640_000));
    assert!(
        a.sample(Sample {
            idle_ms: Some(5_001),
            ..at(645_000)
        })
        .is_none()
    );
    a.sample(at(650_000));
    a.interrupt();
    assert!(a.sample(at(655_000)).is_none());
    let mut b = allowed();
    b.sample(Sample {
        idle_ms: Some(290_000),
        ..at(0)
    });
    assert!(
        b.sample(Sample {
            idle_ms: Some(300_000),
            ..at(10_000)
        })
        .is_some()
    );
}

#[test]
fn midnight_and_overlapping_intervals_count_only_the_union() {
    let mut a = allowed();
    a.sample(at(0));
    let first = a.sample(at(5_000)).unwrap();
    let pieces = first.split_midnight();
    assert_eq!(pieces.len(), 2);
    assert_eq!((pieces[0].0, pieces[1].0), (0, 1));
    assert_eq!(union(&[pieces[0].1]), 2);
    assert_eq!(union(&[pieces[1].1]), 3);
    let mut b = allowed();
    b.sample(at(3_500));
    let later = b.sample(at(9_900)).unwrap();
    assert_eq!(union(&[later, first, first]), 9);
    assert_eq!(union(&[]), 0);
    assert_eq!(first.app, PHOTO.app);
    assert_eq!((first.start_ms, first.end_ms), (0, 5_000));
}

#[test]
fn resumed_input_does_not_certify_an_idle_interval() {
    let mut a = allowed();
    a.sample(Sample {
        idle_ms: Some(300_000),
        ..at(0)
    });
    assert!(a.sample(at(5_000)).is_none());
    assert!(a.sample(at(10_000)).is_some());
}

#[test]
fn daily_activity_splits_at_midnight_and_excludes_other_apps() {
    let mut a = allowed();
    a.sample(at(0));
    let i = a.sample(at(5000)).unwrap();
    assert_eq!(
        hhh_core::activity::daily_totals(&[i, i], PHOTO.app)
            .into_iter()
            .collect::<Vec<_>>(),
        [(0, 2), (1, 3)]
    );
    assert!(hhh_core::activity::daily_totals(&[i], VECTOR.app).is_empty());
}

#[test]
fn interruptions_between_samples_and_exact_idle_cutoffs() {
    for idle in [299_000, 300_000, 301_000] {
        let mut clock = allowed();
        clock.sample(Sample {
            idle_ms: Some(idle - 1_000),
            ..at(0)
        });
        assert_eq!(
            clock
                .sample(Sample {
                    idle_ms: Some(idle),
                    ..at(1_000)
                })
                .is_some(),
            idle <= 300_000
        );
    }
    let mut clock = allowed();
    clock.sample(at(0));
    clock.interrupt();
    assert_eq!(clock.sample(at(5000)), None);
    assert_eq!(clock.sample(at(10000)).unwrap().start_ms, 5000);
}

#[test]
fn uncertain_midnight_is_not_assigned_to_one_day() {
    let mut a = allowed();
    a.sample(at(0));
    let interval = a
        .sample(Sample {
            local_ms: DAY + 1000,
            ..at(2000)
        })
        .unwrap();
    assert!(hhh_core::activity::daily_totals(&[interval], PHOTO.app).is_empty());
}

#[test]
fn ledger_rechecks_consent_on_write_and_never_restores_temporary_access() {
    use hhh_core::store::activity_store::Ledger;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger");
    let open = || Ledger::open(&path, [75; 32], [8; 16]).unwrap();
    let mut a = open();
    a.running([PHOTO]);
    a.grant(PHOTO, false).unwrap();
    a.sample(at(0)).unwrap();
    assert!(a.sample(at(5000)).unwrap());
    drop(a);
    let mut a = open();
    a.running([PHOTO]);
    a.sample(at(5000)).unwrap();
    assert!(!a.sample(at(10000)).unwrap());
    assert_eq!(a.totals(PHOTO.app).unwrap().values().sum::<u64>(), 5);
    a.grant(PHOTO, true).unwrap();
    let mut b = open();
    b.running([PHOTO]);
    b.sample(at(0)).unwrap();
    assert!(!b.sample(at(5000)).unwrap());
    assert!(b.sample(at(10000)).unwrap());
    assert_eq!(b.totals(PHOTO.app).unwrap().values().sum::<u64>(), 10);
    a.revoke(PHOTO.app, true).unwrap();
    assert_eq!(b.sample(at(15000)), Err("stale"));
    assert_eq!(b.sample(at(20000)), Err("suspended"));
    assert!(open().totals(PHOTO.app).unwrap().is_empty());
    assert!(Ledger::open(&path, [45; 32], [8; 16]).is_err());
    assert!(
        !std::fs::read(path)
            .unwrap()
            .windows(32)
            .any(|b| b == PHOTO.app.0)
    );
}

#[test]
fn attribution_requires_the_last_live_granted_interval() {
    let mut clock = allowed();
    clock.sample(at(0));
    let span = clock.sample(at(5_000)).unwrap();
    assert!(clock.certifies(PHOTO, 1, span));
    assert!(!clock.certifies(PHOTO, 2, span));
    assert!(!clock.certifies(
        Execution {
            launch: 99,
            ..PHOTO
        },
        1,
        span
    ));
    let mut changed = span;
    changed.end_ms += 1;
    assert!(!clock.certifies(PHOTO, 1, changed));
    clock.interrupt();
    assert!(!clock.certifies(PHOTO, 1, span));
    clock.sample(at(6_000));
    let next = clock.sample(at(10_000)).unwrap();
    clock.revoke(PHOTO.app);
    clock.grant(PHOTO, false);
    assert!(!clock.certifies(PHOTO, 1, next));
}
