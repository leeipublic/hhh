use super::*;
use hhh_core::activity::SAMPLE_MS;
use objc2_app_kit::*;
use objc2_foundation::{NSSystemClockDidChangeNotification, NSSystemTimeZoneDidChangeNotification};
use std::time::Duration;

fn synthetic(center: &NSNotificationCenter) -> (MacSignals, Activity) {
    let adapter = MacSignals::register(center, center, || Some(1)).unwrap();
    let run = Execution {
        app: adapter.app,
        launch: 1,
    };
    let mut clock = Activity::default();
    clock.running([run]);
    assert!(clock.grant(run, false));
    (adapter, clock)
}

// Positive control only. A synthetic unlocked endpoint ensures that
// interruptions are effective independently of the real Unknown session.
fn endpoint(adapter: &MacSignals, ms: u64) -> Option<Endpoint> {
    adapter.capture(
        || Some(1),
        |_| {
            Some(Sample {
                frontmost: Some(Execution {
                    app: adapter.app,
                    launch: 1,
                }),
                session: Session::Active(1),
                monotonic_ms: ms,
                local_ms: ms as i64,
                idle_ms: Some(0),
            })
        },
    )
}

#[test]
fn short_transitions_invalidate_both_endpoints_and_unregister() {
    autoreleasepool(|_| {
        let center = NSNotificationCenter::new();
        let (mut adapter, mut clock) = synthetic(&center);
        let counter = adapter.boundaries.generation.clone();
        // SAFETY: private test center with no sender, no system-wide posts.
        let pairs = unsafe {
            [
                [
                    NSWorkspaceDidDeactivateApplicationNotification,
                    NSWorkspaceDidActivateApplicationNotification,
                ],
                [
                    NSWorkspaceSessionDidResignActiveNotification,
                    NSWorkspaceSessionDidBecomeActiveNotification,
                ],
                [
                    NSWorkspaceWillSleepNotification,
                    NSWorkspaceDidWakeNotification,
                ],
                [
                    NSWorkspaceScreensDidSleepNotification,
                    NSWorkspaceScreensDidWakeNotification,
                ],
                [
                    NSWorkspaceWillPowerOffNotification,
                    NSWorkspaceActiveSpaceDidChangeNotification,
                ],
                [
                    NSSystemClockDidChangeNotification,
                    NSSystemTimeZoneDidChangeNotification,
                ],
            ]
        };
        let mut ms = 0;
        assert!(
            adapter
                .deliver(&mut clock, endpoint(&adapter, ms))
                .is_none()
        );
        for pair in pairs {
            for _ in 0..10 {
                let before = counter.load(Ordering::SeqCst);
                ms += SAMPLE_MS;
                let normal = adapter.deliver(&mut clock, endpoint(&adapter, ms)).unwrap();
                assert_eq!(normal.end_ms - normal.start_ms, SAMPLE_MS);
                for name in pair {
                    // SAFETY: notification names above on our own isolated center.
                    unsafe {
                        center.postNotificationName_object(name, None);
                    }
                }
                assert_eq!(counter.load(Ordering::SeqCst), before + 2);
                ms += SAMPLE_MS;
                assert!(
                    adapter
                        .deliver(&mut clock, endpoint(&adapter, ms))
                        .is_none()
                );
            }
        }
        drop(adapter);
        // SAFETY: same private center, now with all subscriptions removed.
        for name in pairs.into_iter().flatten() {
            unsafe {
                center.postNotificationName_object(name, None);
            }
        }
        assert_eq!(counter.load(Ordering::SeqCst), 121);
    })
}

#[test]
fn registration_and_samples_reject_missing_or_replaced_foreground_and_mid_read_interrupts() {
    autoreleasepool(|_| {
        let center = NSNotificationCenter::new();
        for mut values in
            [[None, Some(1)], [Some(1), None], [Some(1), Some(2)]].map(|a| a.into_iter())
        {
            assert!(MacSignals::register(&center, &center, || values.next().unwrap()).is_none());
        }
        let switch = || {
            // SAFETY: synthetic private notification only.
            unsafe {
                center.postNotificationName_object(
                    NSWorkspaceSessionDidResignActiveNotification,
                    None,
                );
            }
        };
        let mut first = true;
        assert!(
            MacSignals::register(&center, &center, || {
                if !first {
                    switch();
                }
                first = false;
                Some(1)
            })
            .is_none()
        );
        let (mut adapter, mut clock) = synthetic(&center);
        let first = endpoint(&adapter, 0);
        assert!(adapter.deliver(&mut clock, first).is_none());
        let stale = endpoint(&adapter, SAMPLE_MS);
        switch();
        assert!(adapter.deliver(&mut clock, stale).is_none());
        let read = endpoint(&adapter, 2 * SAMPLE_MS).unwrap().sample;
        let mut identities = [1, 2].into_iter();
        assert!(
            adapter
                .capture(|| identities.next(), |_| Some(read))
                .is_none()
        );
        assert!(
            adapter
                .capture(
                    || Some(1),
                    |_| {
                        switch();
                        Some(read)
                    }
                )
                .is_none()
        );
        assert!(adapter.capture(|| Some(1), |_| None).is_none());
        assert!(
            adapter
                .deliver(&mut clock, endpoint(&adapter, 2 * SAMPLE_MS))
                .is_none()
        );
        adapter
            .boundaries
            .generation
            .store(u64::MAX, Ordering::SeqCst);
        switch();
        assert!(endpoint(&adapter, 3 * SAMPLE_MS).is_none());
    })
}

#[test]
fn elapsed_seconds_never_round_an_over_limit_signal_down() {
    assert_eq!(idle_ms(0.), Some(0));
    assert_eq!(idle_ms(300.), Some(300_000));
    assert_eq!(idle_ms(300.0001), Some(300_001));
    for bad in [-1., f64::NAN, f64::INFINITY, f64::MAX] {
        assert_eq!(idle_ms(bad), None);
    }
}

#[test]
#[ignore = "opt-in macOS signal availability only, cannot prove lock continuity"]
fn subscribe_to_workspace_without_collecting_activity() {
    let mut adapter = MacSignals::open().expect("unstable or unavailable interactive session");
    let mut clock = Activity::default();
    let period = Duration::from_millis(SAMPLE_MS);
    let mut previous = None;
    for i in 0..3 {
        if i != 0 {
            std::thread::sleep(period);
        }
        let reading = adapter
            .sample()
            .expect("no stable foreground or idle signal");
        assert_eq!(reading.sample.session, Session::Unknown);
        if let Some(last) = previous {
            let elapsed = reading.sample.monotonic_ms - last;
            assert!((SAMPLE_MS..=2 * SAMPLE_MS).contains(&elapsed));
        }
        previous = Some(reading.sample.monotonic_ms);
        assert!(adapter.deliver(&mut clock, Some(reading)).is_none());
    }
    assert_eq!(
        crate::macos::unavailable_reason(),
        Some("session_unverified")
    );
    println!("T20 macOS smoke samples=3 cadence_ms={SAMPLE_MS} session=unknown intervals=0");
}

#[test]
fn lock_round_trip_unknown_start_and_retired_subscription_never_bridge_samples() {
    autoreleasepool(|_| {
        let center = NSNotificationCenter::new();
        let retired = {
            let (old, _) = synthetic(&center);
            endpoint(&old, SAMPLE_MS)
        };
        let (mut adapter, mut clock) = synthetic(&center);
        assert!(adapter.deliver(&mut clock, endpoint(&adapter, 0)).is_none());
        // Both subscriptions start at generation one. An old envelope must
        // invalidate the new clock even when its generation number matches.
        assert!(adapter.deliver(&mut clock, retired).is_none());
        assert!(
            adapter
                .deliver(&mut clock, endpoint(&adapter, 2 * SAMPLE_MS))
                .is_none()
        );
        let mut ms = 2 * SAMPLE_MS;
        for session in [Session::Unknown, Session::Locked, Session::Sleeping] {
            ms += SAMPLE_MS;
            let mut blocked = endpoint(&adapter, ms).unwrap();
            blocked.sample.session = session;
            assert!(adapter.deliver(&mut clock, Some(blocked)).is_none());
            ms += SAMPLE_MS;
            assert!(
                adapter
                    .deliver(&mut clock, endpoint(&adapter, ms))
                    .is_none()
            );
        }
        for _ in 0..10 {
            ms += SAMPLE_MS;
            assert!(
                adapter
                    .deliver(&mut clock, endpoint(&adapter, ms))
                    .is_some()
            );
            // Simulated lock and unlock between ticks. This does not claim
            // either boundary is detectable on a real Mac.
            interrupt(&adapter.boundaries.generation);
            interrupt(&adapter.boundaries.generation);
            ms += SAMPLE_MS;
            assert!(
                adapter
                    .deliver(&mut clock, endpoint(&adapter, ms))
                    .is_none()
            );
        }
    });
}
