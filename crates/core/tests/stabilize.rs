use hhh_core::watch::Tracker;
use std::{
    fs,
    time::{Duration, Instant},
};
#[test]
#[ignore = "wall-clock benchmark on local SSD"]
fn simultaneous_checks_overlap() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    for i in 0..13 {
        fs::write(
            root.join(format!("scene{i}.tscn")),
            format!("[gd_scene format=3]\n[node name=\"Item{i}\" type=\"Node\"]\n"),
        )
        .unwrap();
    }
    let mut tracker =
        Tracker::with_key(&root, &temp.path().join("db.sqlite"), &[], [7; 32]).unwrap();
    tracker.overlap_checks();
    let start = Instant::now();
    while tracker.pending() > 0 {
        tracker.tick(Duration::from_millis(50)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(20));
    }
    let elapsed = start.elapsed();
    assert_eq!(tracker.rows().unwrap().len(), 13);
    eprintln!("13 rescan completions: {elapsed:?}");
    assert!(elapsed < Duration::from_secs(3));
}
