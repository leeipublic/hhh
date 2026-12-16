//! Opt-in local QA. Only temp files created here are observed. Static SHA-256s
//! were generated independently over BLENDER-v300 + LF followed by zeroes.
#![cfg(target_os = "macos")]
use hhh_core::{store::Store, watch::Tracker};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    time::{Duration, Instant},
};

fn peak_bytes() -> i64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the complete output on success. macOS
    // reports this process's high-water mark in bytes, excluding children.
    unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init().ru_maxrss
    }
}

fn measure(mib: u64, expected: &str) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("input");
    fs::create_dir(&root).unwrap();
    let db = temp.path().join("history");
    let big = root.join("a.blend");
    fs::write(&big, b"BLENDER-v300\n").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&big)
        .unwrap()
        .set_len(mib << 20)
        .unwrap();
    let allocated = fs::metadata(&big).unwrap().blocks() * 512;
    assert!(allocated < 8 << 20);
    let start = Instant::now();
    let mut tracker = Tracker::with_key(&root, &db, &[], [54; 32]).unwrap();
    let store = Store::open(&db, &root, [54; 32]).unwrap();
    let saved = Instant::now();
    fs::write(
        root.join("z.tscn"),
        b"[gd_scene format=3]\n[node name=\"small\" type=\"Node\"]\n",
    )
    .unwrap();
    let mut small = None;
    let mut large = None;
    let mut longest = Duration::ZERO;
    while large.is_none() || small.is_none() || tracker.pending() != 0 {
        assert!(
            start.elapsed() < Duration::from_secs(180),
            "issues={:?}",
            tracker.issues()
        );
        let tick = Instant::now();
        tracker.tick(Duration::from_millis(10)).unwrap();
        longest = longest.max(tick.elapsed());
        if tracker.last_insert.take().is_some() {
            if small.is_none() && store.head("z.tscn").unwrap().is_some() {
                small = Some(saved.elapsed());
            }
            if large.is_none()
                && let Some(head) = store.head("a.blend").unwrap()
            {
                assert_eq!(head.hash, expected);
                large = Some(start.elapsed());
            }
        }
    }
    let small = small.unwrap();
    let large = large.unwrap();
    let peak = peak_bytes();
    eprintln!(
        "sparse_MiB={mib} allocated_B={allocated} small_ms={} large_ms={} longest_tick_ms={} peak_process_RSS_B={peak}",
        small.as_millis(),
        large.as_millis(),
        longest.as_millis()
    );
    assert_eq!(tracker.rows().unwrap().len(), 2);
    assert!(small < Duration::from_secs(3));
    assert!(longest < Duration::from_millis(500));
    assert!(peak < 256 << 20);
}

#[test]
#[ignore = "macOS local SSD, isolated peak RSS and latency measurement"]
fn sparse_256_mib_and_live_save() {
    measure(
        256,
        "78f069dcf64544d2bd9c3d71984c1fd2101ffc5d7fce25014d9530b6b5722f82",
    );
}

#[test]
#[ignore = "macOS local SSD, isolated peak RSS and latency measurement"]
fn sparse_2_gib_and_live_save() {
    measure(
        2048,
        "7a5001dbb02013a865e8a8d41ab7c78fd1ec884efc2365db301ec376ab60a536",
    );
}

#[test]
#[ignore = "macOS local SSD: independent projects, 256 MiB sparse PSD"]
fn large_psd_does_not_block_a_second_projects_docx() {
    #[path = "../../../fixtures/docx/mod.rs"]
    mod fixture;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let a = base.join("a");
    let b = base.join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let big = a.join("a.psd");
    fs::write(&big,b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x01\x00\x08\x00\x03").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&big)
        .unwrap()
        .set_len(256 << 20)
        .unwrap();
    let mut large = Tracker::with_key(&a, &base.join("db-a"), &[], [54; 32]).unwrap();
    let mut small = Tracker::with_key(&b, &base.join("db-b"), &[], [55; 32]).unwrap();
    let start = Instant::now();
    fixture::write_docx(&b.join("tiny.docx"), "small", "1");
    let mut ms = None;
    let mut longest = Duration::ZERO;
    while large.pending() > 0 || ms.is_none() {
        let now = Instant::now();
        large.tick(Duration::ZERO).unwrap();
        small.tick(Duration::ZERO).unwrap();
        longest = longest.max(now.elapsed());
        if small.last_insert.take().is_some() {
            ms = Some(start.elapsed().as_millis());
        }
        assert!(start.elapsed() < Duration::from_secs(120));
        std::thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(large.rows().unwrap().len(), 1);
    assert_eq!(small.rows().unwrap().len(), 1);
    eprintln!(
        "sparse_PSD=256MiB small_docx_ms={} total_ms={} max_round_ms={}",
        ms.unwrap(),
        start.elapsed().as_millis(),
        longest.as_millis()
    );
    assert!(ms.unwrap() < 3000 && longest < Duration::from_millis(500));
}
