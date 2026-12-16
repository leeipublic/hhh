use hhh_core::attribution::{Consent, Focus, classify};
use std::collections::BTreeMap;
#[test]
fn two_documents_cannot_both_receive_an_intersection() {
    let active = Focus {
        launch: 17,
        generation: 4,
        document: None,
        start: 1000,
        end: 11000,
    };
    let a = Focus {
        document: Some(11),
        start: 0,
        end: 7000,
        ..active
    };
    let b = Focus {
        document: Some(12),
        start: 5000,
        end: 12000,
        ..active
    };
    assert_eq!(
        classify(active, &[b, a, a]),
        Some(BTreeMap::from([
            (None, 2000),
            (Some(11), 4000),
            (Some(12), 4000)
        ]))
    );
    let unknown = Focus {
        document: None,
        start: 2000,
        end: 3000,
        ..active
    };
    assert_eq!(classify(active, &[a, unknown]).unwrap()[&None], 5000);
    for bad in [
        Focus { launch: 18, ..a },
        Focus { generation: 3, ..a },
        Focus { end: 0, ..a },
    ] {
        assert_eq!(classify(active, &[bad]), None);
    }
}

#[test]
fn one_use_document_authorization_cannot_outlive_revocation_or_a_launch() {
    use hhh_core::activity::{Activity, AppId, Execution, Sample, Session};
    let app = Execution {
        app: AppId([1; 32]),
        launch: 3,
    };
    let mut clock = Activity::default();
    clock.running([app]);
    assert!(clock.grant(app, false));
    let sample = |ms| Sample {
        frontmost: Some(app),
        session: Session::Active(1),
        monotonic_ms: ms,
        idle_ms: Some(0),
        local_ms: ms as i64,
    };
    clock.sample(sample(10));
    let active = clock.sample(sample(5010)).unwrap();
    let focus = Focus {
        launch: 3,
        generation: 9,
        document: Some(45),
        start: 10,
        end: 5010,
    };
    let mut grant = Consent::issue(app, 9, &[45]).unwrap();
    let key = grant.challenge(10).unwrap();
    assert!(
        grant
            .receive(Execution { launch: 4, ..app }, 5010, key, active, &[focus])
            .is_none()
    );
    assert!(grant.receive(app, 5010, key, active, &[focus]).is_none());
    let key = grant.challenge(10).unwrap();
    assert!(
        grant
            .receive(
                app,
                5010,
                key,
                active,
                &[Focus {
                    document: Some(12),
                    ..focus
                }]
            )
            .is_none()
    );
    let key = grant.challenge(10).unwrap();
    assert!(grant.receive(app, 10011, key, active, &[focus]).is_none());
    let key = grant.challenge(10).unwrap();
    assert_eq!(
        grant.receive(app, 5010, key, active, &[focus]).unwrap()[&Some(45)],
        5000
    );
    assert!(grant.receive(app, 5010, key, active, &[focus]).is_none());
    assert!(grant.challenge(10).is_none());
    grant.revoke();
    assert!(grant.challenge(5010).is_none());
}
