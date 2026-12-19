//! Synthetic cases for the shared rules. Times are written in whole
//! milliseconds for readability and converted to microseconds exactly.

use super::clock::{RunClock, SourceClock, Span, drift_exceeds, ms};
use super::edit::{self, Allocation, Piece, RenderCheck};
use super::gate::{Admitted, Gate};
use super::run::{GapReason, Run, subtract};
use super::timeline::{Cover, Marker, MarkerSource, TrackRange, candidates, coverage, covered_us};

fn span(start: i64, end: i64) -> Span {
    Span::new(ms(start), ms(end)).expect("non-empty span")
}

#[test]
fn marker_candidates_follow_the_first_observation() {
    let tracks = [
        TrackRange {
            id: "A",
            work: "w1",
            span: span(0, 3000),
        },
        TrackRange {
            id: "B",
            work: "w1",
            span: span(1000, 5000),
        },
        TrackRange {
            id: "C",
            work: "w2",
            span: span(0, 5000),
        },
    ];
    let live = MarkerSource::LocalSnapshot;
    let cases: [(MarkerSource, Option<i64>, &[&str]); 7] = [
        (live, Some(1200), &["A", "B"]),
        (live, Some(2900), &["A", "B"]),
        (live, Some(3000), &["B"]),
        (live, Some(5000), &[]),
        (MarkerSource::Rescan, Some(1200), &[]),
        (MarkerSource::HistoricalImport, Some(1200), &[]),
        (live, None, &[]),
    ];
    for (source, observed, expected) in cases {
        let marker = Marker {
            work: "w1",
            source,
            observed: observed.map(ms),
        };
        assert_eq!(
            candidates(&tracks, &marker),
            expected,
            "{source:?} {observed:?}"
        );
    }
}

#[test]
fn frame_gate_checks_generation_range_and_arrival() {
    let a = Admitted {
        start: ms(0),
        stop: ms(3000),
        generation: 1,
    };
    let b = Admitted {
        start: ms(1000),
        stop: ms(5000),
        generation: 2,
    };
    let samples = [
        (a, 1, 2950, 2999, true),
        (a, 1, 2999, 3030, false),
        (a, 1, 3000, 3000, false),
        (b, 1, 4000, 4001, false),
        (b, 2, 4000, 4001, true),
        (b, 2, 5000, 5000, false),
        (b, 2, 6200, 6210, false),
    ];
    for (active, generation, frame, arrival, accepted) in samples {
        assert_eq!(
            active.admits(generation, ms(frame), ms(arrival)),
            accepted,
            "{generation} {frame} {arrival}"
        );
    }
}

#[test]
fn device_ticks_convert_from_their_own_anchor() {
    let clock = SourceClock::new(ms(1500), 8_000_000, 10_000_000).unwrap();
    assert_eq!(clock.run_us(10_500_000), Some(ms(1750)));
    assert_eq!(clock.run_us(8_000_000), Some(ms(1500)));
    // Before the anchor: the device clock went back.
    assert_eq!(clock.run_us(7_999_999), None);
    // Rounds to the nearest microsecond, half away from zero.
    let odd = SourceClock::new(0, 0, 3).unwrap();
    assert_eq!(odd.run_us(1), Some(333_333));
    assert_eq!(odd.run_us(2), Some(666_667));
    // Wide intermediate values never overflow silently.
    let nanos = SourceClock::new(i64::MAX - 10, 0, 1_000_000_000).unwrap();
    assert_eq!(nanos.run_us(i64::MAX), None);
    assert!(SourceClock::new(0, 0, 0).is_none());
}

#[test]
fn split_coverage_keeps_each_window_footage() {
    let covers = coverage(&[
        vec![span(0, 2000), span(4000, 5000)],
        vec![span(1000, 3000), span(4000, 5000)],
    ]);
    let expected = [
        (0, 1000, vec![0]),
        (1000, 2000, vec![0, 1]),
        (2000, 3000, vec![1]),
        (4000, 5000, vec![0, 1]),
    ]
    .map(|(start, end, lanes)| Cover {
        span: span(start, end),
        lanes,
    });
    assert_eq!(covers, expected);
    assert_eq!(covered_us(&covers), ms(4000));
    // Touching ranges of one lane merge; an empty lane adds nothing.
    let merged = coverage(&[vec![span(0, 1000), span(1000, 2000)], vec![]]);
    assert_eq!(
        merged,
        [Cover {
            span: span(0, 2000),
            lanes: vec![0]
        }]
    );
}

#[test]
fn smart_threshold_counts_tiles_before_debounce() {
    let cases: [(&[f32], bool); 4] = [
        (&[0.0, 0.0, 0.0], false),
        (&[8.0, 7.0, 0.0], false),
        (&[8.0, 8.0, 0.0], true),
        (&[32.0, 0.0, 0.0], true),
    ];
    for (means, expected) in cases {
        assert_eq!(edit::changed(means), expected, "{means:?}");
    }
}

#[test]
fn tile_means_average_rgb_per_tile() {
    let size = edit::THUMB_W * edit::THUMB_H * 4;
    let before = vec![0u8; size];
    let mut after = before.clone();
    // One full 10×10 tile in the top-left corner turns red by 240.
    for y in 0..10 {
        for x in 0..10 {
            after[(y * edit::THUMB_W + x) * 4] = 240;
            after[(y * edit::THUMB_W + x) * 4 + 3] = 255; // alpha is ignored
        }
    }
    let means = edit::tile_means(&before, &after).unwrap();
    assert_eq!(means.len(), edit::TILES_X * edit::TILES_Y);
    assert_eq!(means[0], 80.0);
    assert!(means[1..].iter().all(|&mean| mean == 0.0));
    assert!(edit::changed(&means));
    assert!(edit::tile_means(&before, &after[1..]).is_none());
}

#[test]
fn frames_are_allocated_by_weight_after_pins() {
    let piece = |seconds: i64| Piece {
        duration_us: ms(seconds * 1000),
        pinned: 15,
        change: 0.0,
        marker: 0.0,
    };
    assert_eq!(
        edit::allocate(ms(15_000), 30, &[piece(4), piece(16)]),
        Ok(vec![155, 295])
    );
    assert_eq!(edit::frame_count(ms(60_000), 30), 1800);
    // Leftover frames go to the largest remainder, the earlier piece on ties.
    let even = [piece(1), piece(1), piece(1)].map(|p| Piece { pinned: 0, ..p });
    assert_eq!(edit::allocate(ms(100), 10, &even), Ok(vec![1, 0, 0]));
    // Weights are clamped to 0–1.
    let loud = Piece {
        change: 5.0,
        marker: -1.0,
        ..piece(4)
    };
    assert_eq!(
        edit::allocate(ms(15_000), 30, &[loud, piece(16)]),
        edit::allocate(
            ms(15_000),
            30,
            &[
                Piece {
                    change: 1.0,
                    marker: 0.0,
                    ..piece(4)
                },
                piece(16)
            ]
        )
    );
    assert_eq!(
        edit::allocate(ms(1000), 30, &[piece(4), piece(16)]),
        Ok(vec![15, 15])
    );
    assert_eq!(
        edit::allocate(ms(900), 30, &[piece(4), piece(16)]),
        Err(Allocation::TooManyPinned {
            needed: 30,
            available: 27
        })
    );
    let total: u32 = edit::allocate(ms(37_000), 30, &[piece(3), piece(7), piece(11)])
        .unwrap()
        .iter()
        .sum();
    assert_eq!(total, 1110);
}

#[test]
fn exclusions_win_over_pins() {
    let pins = [500, 1000, 1500, 2000, 3100, 4000, 5000].map(ms);
    let kept = edit::usable_pins(span(0, 5000), &[span(1000, 2000), span(3000, 4000)], &pins);
    assert_eq!(kept, [500, 2000, 4000].map(ms));
}

#[test]
fn a_render_is_kept_only_when_still_current() {
    let check = |job_revision, current_revision, deleted, cancelled, verified| {
        edit::accept_render(RenderCheck {
            job_revision,
            current_revision,
            deleted,
            cancelled,
            verified,
        })
    };
    assert!(check(3, 3, false, false, true));
    assert!(!check(3, 4, false, false, true));
    assert!(!check(3, 3, true, false, true));
    assert!(!check(3, 3, false, true, true));
    assert!(!check(3, 3, false, false, false));
}

/// A session with two windows of one app, a save, a stop of one window and
/// a paused session, driven by a fake clock (§8 of the plan).
#[test]
fn two_windows_one_save_one_stop_then_pause() {
    let mut run = Run::default();
    let first = run.add(ms(0)).unwrap().id;
    let second = run.add(ms(1000)).unwrap().id;
    let (g1, g2) = (
        run.track(first).unwrap().generation,
        run.track(second).unwrap().generation,
    );
    assert_ne!(g1, g2);

    // A save first observed at 1.2 s and committed at 2.1 s: both windows
    // were recording, and neither is the save's author yet.
    let ranges = |run: &Run, now| -> Vec<(u64, Span)> {
        run.tracks
            .iter()
            .filter_map(|t| Some((t.id, t.span(now)?)))
            .collect()
    };
    let now = ms(2100);
    let ids: Vec<String> = ranges(&run, now)
        .iter()
        .map(|(id, _)| id.to_string())
        .collect();
    let tracks: Vec<TrackRange> = ranges(&run, now)
        .iter()
        .zip(&ids)
        .map(|((_, span), id)| TrackRange {
            id,
            work: "w1",
            span: *span,
        })
        .collect();
    let save = Marker {
        work: "w1",
        source: MarkerSource::LocalSnapshot,
        observed: Some(ms(1200)),
    };
    assert_eq!(
        candidates(&tracks, &save),
        [first.to_string(), second.to_string()]
    );

    // The first window stops at 3 s.
    let gate1 = run.track(first).unwrap().gate.clone();
    let gate2 = run.track(second).unwrap().gate.clone();
    assert_eq!(run.stop_track(first, ms(3000)), Some(ms(3000)));
    assert!(
        !gate1.admits(g1, ms(3000), ms(3000)),
        "a frame at the stop instant"
    );
    assert!(
        !gate1.admits(g1, ms(2990), ms(3010)),
        "a late frame from before the stop"
    );
    assert!(
        gate1.keeps(g1, ms(2990)),
        "an admitted frame before the stop is sealed"
    );
    assert!(
        gate2.admits(g2, ms(4000), ms(4001)),
        "the other window keeps recording"
    );
    // Stopping again never moves the stop later.
    assert_eq!(run.stop_track(first, ms(3500)), Some(ms(3000)));

    // A gap in the second window between 3.5 s and 3.8 s.
    run.gap(second, span(3500, 3800), GapReason::Signal)
        .unwrap();
    assert_eq!(
        run.track(second).unwrap().footage(ms(4500)),
        [span(1000, 3500), span(3800, 4500)]
    );

    // The session pauses at 5 s. Resuming does not reopen anything: every
    // frame before a new approval is refused, and the old run takes no window.
    run.stop_all(ms(5000));
    assert!(!gate2.admits(g2, ms(5000), ms(5001)));
    assert!(!gate2.admits(g2, ms(6200), ms(6210)));
    assert!(run.add(ms(6000)).is_none());
    let mut resumed = Run::default();
    let again = resumed.add(ms(7000)).unwrap();
    assert_ne!(again.generation, g2);
    assert!(
        !again.gate.admits(g2, ms(7100), ms(7101)),
        "an old generation stays refused"
    );
    assert!(again.gate.admits(again.generation, ms(7100), ms(7101)));
}

#[test]
fn revoking_drops_pending_frames() {
    let gate = Gate::open(ms(0), 9);
    assert!(gate.keeps(9, ms(100)));
    gate.revoke(ms(200));
    assert!(!gate.keeps(9, ms(100)), "pending frames are discarded");
    assert!(!gate.is_open());
    let mut run = Run::default();
    let id = run.add(ms(0)).unwrap().id;
    let generation = run.track(id).unwrap().generation;
    run.revoke_all(ms(50));
    assert!(!run.track(id).unwrap().gate.keeps(generation, ms(10)));
    assert!(run.add(ms(60)).is_none());
}

#[test]
fn subtracting_holes_keeps_order() {
    let pieces = subtract(span(0, 10), [span(8, 20), span(2, 4), span(3, 5)]);
    assert_eq!(pieces, [span(0, 2), span(5, 8)]);
    assert_eq!(subtract(span(0, 10), []), [span(0, 10)]);
}

#[test]
fn drift_beyond_the_limit_is_reported() {
    assert!(!drift_exceeds(1_000, ms(10_000), 11_000, ms(100)));
    assert!(!drift_exceeds(1_000, ms(10_000), 11_100, ms(100)));
    assert!(drift_exceeds(1_000, ms(10_000), 11_101, ms(100)));
    assert!(
        drift_exceeds(1_000, ms(10_000), 10_800, ms(100)),
        "the wall clock went back"
    );
    let clock = RunClock::start(super::super::now_ms() as i64);
    assert!(clock.now_us() >= 0);
    assert!(!clock.drifted(super::super::now_ms() as i64));
}
