//! The Windows surface decodes asynchronously on the panel's thread.
//! Exercise that thread without showing or capturing any window.

use super::*;
use std::time::{Duration, Instant};

fn status(surface: &NativeSurface) -> i32 {
    // SAFETY: the borrowed surface owns this live native handle.
    unsafe { hhh_player_status(surface.0.as_ptr()) }
}

fn wait_for_frame(surface: &NativeSurface) {
    let start = Instant::now();
    while status(surface) == 0 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(status(surface), 1);
}

#[test]
fn a_new_seek_discards_pre_roll_and_keeps_the_segment_format() {
    let (info, samples) = synth(1, 0, 1, RED, (320, 240));
    let mut surface = NativeSurface::headless().unwrap();
    surface.format(&info).unwrap();
    for target in [15, 0, 21, 3] {
        surface.flush();
        assert_eq!(status(&surface), 0);
        for (i, sample) in samples.iter().take(target + 1).enumerate() {
            surface.enqueue(sample, i == target).unwrap();
        }
        let at = samples[target].pts_us;
        surface.set_clock(at, 0.0);
        wait_for_frame(&surface);
        assert_eq!(surface.clock(), Some((at, 0.0)));
    }
    // Dropping a seek before the clock is installed must not decode its queue.
    surface.flush();
    surface.enqueue(&samples[0], true).unwrap();
    surface.flush();
    surface.set_clock(0, 0.0);
    assert_eq!(status(&surface), 0);
}

#[test]
fn a_stalled_seek_has_a_bounded_queue_and_can_be_replaced() {
    let (info, samples) = synth(1, 0, 1, BLUE, (320, 240));
    let mut surface = NativeSurface::headless().unwrap();
    surface.flush();
    surface.format(&info).unwrap();
    assert!((0..1024).any(|_| surface.enqueue(&samples[0], true).is_err()));
    assert!(!surface.ready());
    surface.flush();
    surface.enqueue(&samples[0], true).unwrap();
    surface.set_clock(0, 0.0);
    wait_for_frame(&surface);
    assert!(surface.ready());
}

#[test]
fn a_truncated_sample_never_reaches_the_export_destination() {
    let (info, mut samples) = synth(1, 0, 1, BLUE, (320, 240));
    samples[1].data = vec![0, 0, 0, 32, 0x41];
    let source = Memory {
        tracks: vec![(info, samples)],
        reads: RefCell::default(),
    };
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("기록.mp4");
    std::fs::write(&existing, b"original").unwrap();
    assert!(matches!(
        export_mp4(&source, 1, dir.path(), "기록", &AtomicBool::new(false)),
        Err(ExportError::Failed(_))
    ));
    assert_eq!(std::fs::read(existing).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
