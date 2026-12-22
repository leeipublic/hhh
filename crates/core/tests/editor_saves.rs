use hhh_core::{
    activity::{AppId, Execution},
    attribution::{
        Consent,
        save::{Observed, Signal},
    },
};

#[test]
fn one_proof_is_valid_for_only_one_confirmed_save() {
    let caller = Execution {
        app: AppId([7; 32]),
        launch: 2,
    };
    let mut grant = Consent::issue(caller, 3, &[4]).unwrap();
    let observed = Observed {
        execution: caller,
        generation: 3,
        document: 4,
        digest: [5; 32],
    };
    let signal = Signal {
        document: 4,
        digest: [5; 32],
        success: true,
        objects: 3,
        unique_meshes: 1,
    };
    for bad in [
        Signal {
            document: 1,
            ..signal
        },
        Signal {
            success: false,
            ..signal
        },
        Signal {
            digest: [6; 32],
            ..signal
        },
    ] {
        let proof = grant.challenge(1).unwrap();
        assert!(grant.match_save(caller, 2, proof, observed, bad).is_none());
        assert!(
            grant
                .match_save(caller, 2, proof, observed, signal)
                .is_none()
        );
    }
    let p = grant.challenge(5).unwrap();
    assert!(
        grant
            .match_save(caller, 10006, p, observed, signal)
            .is_none()
    );
    let p = grant.challenge(10007).unwrap();
    assert!(
        grant
            .match_save(
                Execution {
                    launch: 6,
                    ..caller
                },
                10008,
                p,
                observed,
                signal
            )
            .is_none()
    );
    let p = grant.challenge(10009).unwrap();
    let result = grant
        .match_save(caller, 10010, p, observed, signal)
        .unwrap();
    assert_eq!((result.objects, result.unique_meshes), (3, 1));
    assert!(
        grant
            .match_save(caller, 10010, p, observed, signal)
            .is_none()
    );
    let p = grant.challenge(10011).unwrap();
    grant.revoke();
    assert!(
        grant
            .match_save(caller, 10012, p, observed, signal)
            .is_none()
    );
}
