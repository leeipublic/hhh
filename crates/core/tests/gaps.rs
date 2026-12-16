//! Recovery never infers a missing state or overwrites a newer live intent.
use hhh_core::store::queue::Queue;
use std::fs;
#[allow(dead_code)]
#[path = "support/rename.rs"]
mod rename;

#[test]
fn stale_inventory_cannot_erase_a_newer_save_or_resume_checkpoint() {
    let (dir, mut q, root) = rename::fixture(1);
    let file = root.join("1.tscn");
    let scan = q.start_scan().unwrap();
    assert_eq!(q.finish_scan(scan), Ok(0));
    assert!(!q.needs_scan().unwrap());
    let scan = q.start_scan().unwrap();
    q.admit(&file, 0).unwrap();
    assert_eq!(q.finish_scan(scan), Err("stale"));
    assert!(q.needs_scan().unwrap());
    let ticket = q.claim(0).unwrap().unwrap();
    assert!(q.start_scan().is_err());
    q.finish(&ticket).unwrap();
    let prior = q.start_scan().unwrap();
    drop(q);
    let mut resumed = Queue::resume(&dir.path().join("copy"), &root, rename::KEY).unwrap();
    assert!(resumed.needs_scan().unwrap());
    assert_eq!(resumed.finish_scan(prior), Err("stale"));
}

#[test]
fn changed_bytes_require_a_real_recheck_and_missing_files_are_not_deletions() {
    let (_dir, mut q, root) = rename::fixture(2);
    let file = root.join("2.tscn");
    let scan = q.start_scan().unwrap();
    fs::write(&file, b"first unseen state").unwrap();
    assert_eq!(q.finish_scan(scan), Err("unstable"));
    fs::write(&file, b"final state").unwrap();
    let scan = q.start_scan().unwrap();
    assert_eq!(q.finish_scan(scan), Ok(1));
    let ticket = q.claim(0).unwrap().unwrap();
    assert_eq!(ticket.path(), file);
    q.finish(&ticket).unwrap();
    assert!(q.needs_scan().unwrap());
    fs::remove_file(root.join("1.tscn")).unwrap();
    assert_eq!(q.start_scan().err(), Some("incomplete"));
    assert!(q.needs_scan().unwrap());
}

#[test]
fn root_loss_and_ambiguous_enumeration_keep_the_watermark_invalid() {
    let (_dir, mut q, root) = rename::fixture(1);
    let file = root.join("1.tscn");
    let scan = q.start_scan().unwrap();
    fs::hard_link(&file, root.join("linked.tscn")).unwrap();
    assert!(q.finish_scan(scan).is_err());
    assert!(q.needs_scan().unwrap());
    fs::rename(&root, root.with_file_name("detached")).unwrap();
    fs::create_dir(&root).unwrap();
    assert!(q.start_scan().is_err());
    assert!(q.needs_scan().unwrap());
}

#[test]
fn windows_of_excluded_or_unsupported_files_do_not_count_as_work() {
    let (_dir, mut q, root) = rename::fixture(1);
    fs::create_dir(root.join("private")).unwrap();
    fs::write(root.join("private/x.tscn"), b"excluded").unwrap();
    fs::write(root.join("swap.tmp"), b"temporary").unwrap();
    let scan = q.start_scan().unwrap();
    assert_eq!(q.finish_scan(scan), Ok(0));
    assert!(!q.needs_scan().unwrap());
}

#[test]
#[ignore = "local filesystem scale rehearsal"]
fn restart_896_heads_and_overflow_4096_candidates() {
    let (dir, mut q, root) = rename::fixture(896);
    let began = std::time::Instant::now();
    let first = q.start_scan().unwrap();
    assert_eq!(q.finish_scan(first), Ok(0));
    drop(q);
    let copy = dir.path().join("copy");
    let mut resumed = Queue::resume(&copy, &root, rename::KEY).unwrap();
    let second = resumed.start_scan().unwrap();
    assert_eq!(resumed.finish_scan(second), Ok(0));
    assert!(!resumed.needs_scan().unwrap());
    eprintln!(
        "896 heads, two paired scans including reopen: {:?}",
        began.elapsed()
    );
    for i in 897..=4097 {
        fs::write(root.join(format!("{i}.tscn")), b"synthetic").unwrap();
    }
    assert_eq!(resumed.start_scan().err(), Some("limited"));
    assert!(resumed.needs_scan().unwrap());
    drop(resumed);
    let rows = hhh_core::store::migration::read_rows(&copy, rename::KEY).unwrap();
    assert_eq!(rows.len(), 896);
}
