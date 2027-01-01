//! The media store's write order, bindings, recovery and deletion, with
//! synthetic samples. A "crash" stops a write or deletion at a step and
//! drops the store, as if the app died there; reopening runs recovery.

use super::clock::{Span, ms};
use super::recovery::Recovery;
use super::run::GapReason;
use super::store::*;
use super::timeline::MarkerSource;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const PROJECT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const KEY: [u8; 32] = [7; 32];
const SERVICE: &str = "hhh.test.project.v1";
const WORK: &str = "work-1";

fn open(dir: &Path) -> Store {
    open_project(dir, PROJECT)
}

fn open_project(dir: &Path, project: &str) -> Store {
    let mut store = Store::open_as(dir, KEY, project, SERVICE).expect("open");
    store.set_probe(Box::new(|_| None));
    store
}

fn temp() -> TempDir {
    tempfile::tempdir().expect("temp dir")
}

fn span(start: i64, end: i64) -> Span {
    Span::new(ms(start), ms(end)).expect("non-empty span")
}

/// Samples every `step` ms from `start`, a key frame every `key_every`,
/// each `len` bytes of a pattern that differs per sample.
fn samples(start: i64, count: i64, step: i64, key_every: i64, len: usize) -> Vec<EncodedSample> {
    (0..count)
        .map(|i| {
            let pts = ms(start + i * step);
            EncodedSample {
                pts_us: pts,
                duration_us: ms(step),
                key: i % key_every == 0,
                data: (0..len)
                    .map(|b| (b as i64 * 31 + pts / 1000) as u8)
                    .collect(),
            }
        })
        .collect()
}

struct Fixture {
    dir: TempDir,
    store: Store,
    run: i64,
    track: i64,
    generation: u64,
}

fn fixture() -> Fixture {
    let dir = temp();
    let mut store = open(dir.path());
    let run = store.start_run(WORK, &RunDetail::default()).unwrap();
    let generation = super::run::next_generation();
    let track = store
        .add_track(run, generation, 0, &TrackDetail::default())
        .unwrap();
    Fixture {
        dir,
        store,
        run,
        track,
        generation,
    }
}

impl Fixture {
    /// Samples every 100 ms with a key frame every 500 ms.
    fn write(&self, seq: u64, start: i64, end: i64) -> SegmentWrite {
        SegmentWrite {
            run: self.run,
            track: self.track,
            generation: self.generation,
            seq,
            span: span(start, end),
            format: b"avcC-test".to_vec(),
            samples: samples(start, (end - start) / 100, 100, 5, 1000),
        }
    }

    fn reopen(self) -> Fixture {
        let Fixture {
            dir,
            store,
            run,
            track,
            generation,
        } = self;
        drop(store);
        let store = open(dir.path());
        Fixture {
            dir,
            store,
            run,
            track,
            generation,
        }
    }
}

fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .collect();
    out.sort();
    out
}

fn blob_of(store: &Store, segment: i64) -> PathBuf {
    let name: String = store
        .db
        .query_row(
            "SELECT blob FROM media_segment WHERE id=?1",
            [segment],
            |r| r.get(0),
        )
        .unwrap();
    store.blob_path(&name, "blob").unwrap()
}

fn pts(read: &SegmentRead) -> Vec<i64> {
    read.samples.iter().map(|s| s.pts_us / 1000).collect()
}

#[test]
fn media_dir_sits_beside_the_records_folder() {
    let records = Path::new("/data/hhh-test/records");
    assert_eq!(
        media_dir(records, PROJECT).unwrap(),
        Path::new("/data/hhh-test/media").join(PROJECT)
    );
    let upper = PROJECT.to_uppercase();
    let escape = format!("../{}", &PROJECT[3..]);
    for bad in ["", "abc", &PROJECT[1..], &upper, &escape] {
        assert_eq!(media_dir(records, bad), Err("project"), "{bad}");
    }
    assert!(Store::open_as(&temp().path().join("x"), KEY, "abc", SERVICE).is_err());
}

/// `Store::open` takes the service from the installed edition; only
/// `lib.rs` installs one in tests, so this uses the same service directly.
#[test]
fn the_index_is_bound_to_edition_project_and_key() {
    let dir = temp();
    drop(open(dir.path()));
    drop(open(dir.path()));
    // Another edition, another project or another key cannot open it.
    assert_eq!(
        Store::open_as(dir.path(), KEY, PROJECT, "other.service").err(),
        Some("key")
    );
    assert_eq!(
        Store::open_as(dir.path(), KEY, OTHER, SERVICE).err(),
        Some("key")
    );
    assert_eq!(
        Store::open_as(dir.path(), [8; 32], PROJECT, SERVICE).err(),
        Some("key")
    );
}

#[test]
fn reads_start_at_the_key_frame_before_the_range() {
    let mut f = fixture();
    let id = f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    let read = |from, to| f.store.read_samples(id, span(from, to)).unwrap();
    assert_eq!(pts(&read(620, 650)), [500, 600]);
    assert_eq!(pts(&read(450, 520)), [0, 100, 200, 300, 400, 500]);
    assert_eq!(pts(&read(0, 1000)).len(), 10);
    assert!(read(1000, 2000).samples.is_empty());
    let whole = read(0, 1000);
    assert_eq!(whole.format, b"avcC-test");
    assert_eq!(whole.samples, f.write(1, 0, 1000).samples);
    let info = f.store.segments_in(f.track, span(0, 1)).unwrap();
    assert_eq!(info.len(), 1);
    assert_eq!((info[0].id, info[0].samples, info[0].seq), (id, 10, 1));
    assert_eq!(
        info[0].byte_len,
        std::fs::metadata(blob_of(&f.store, id)).unwrap().len()
    );
}

#[test]
fn a_still_shows_until_the_next_sample_or_the_segment_end() {
    let mut f = fixture();
    // Smart stills at 0 s and 60 s, each captured as a 250 ms frame.
    let mut write = f.write(1, 0, 90_000);
    write.samples = [0, 60_000]
        .into_iter()
        .map(|at| EncodedSample {
            pts_us: ms(at),
            duration_us: ms(250),
            key: true,
            data: vec![1; 10],
        })
        .collect();
    let id = f.store.write_segment(write).unwrap();
    let read = |from, to| f.store.read_samples(id, span(from, to)).unwrap();
    // At 30 s the first still is on screen.
    assert_eq!(pts(&read(30_000, 31_000)), [0]);
    assert_eq!(pts(&read(30_000, 61_000)), [0, 60_000]);
    assert_eq!(pts(&read(70_000, 71_000)), [60_000]);
    // Durations are the time on screen.
    let all = read(0, 90_000).samples;
    let durations: Vec<_> = all.iter().map(|s| s.duration_us).collect();
    assert_eq!(durations, [ms(60_000), ms(30_000)]);
}

#[test]
fn samples_across_chunk_boundaries_decrypt_only_what_they_need() {
    let mut f = fixture();
    // 10 samples of 300 KB: about three chunks.
    let mut write = f.write(1, 0, 1000);
    write.samples = samples(0, 10, 100, 5, 300_000);
    let expected = write.samples.clone();
    let id = f.store.write_segment(write).unwrap();
    let read = f.store.read_samples(id, span(700, 800)).unwrap();
    assert_eq!(read.samples, expected[5..=7]);
    // A damaged first chunk does not stop reading from the last one.
    let path = blob_of(&f.store, id);
    let mut bytes = std::fs::read(&path).unwrap();
    let header_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    bytes[12 + header_len + 100] ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(
        f.store.read_samples(id, span(700, 800)).unwrap().samples,
        expected[5..=7]
    );
    assert_eq!(
        f.store.read_samples(id, span(0, 100)).err(),
        Some("damaged")
    );
    assert_eq!(f.store.verify_segment(id).err(), Some("damaged"));
}

#[test]
fn segments_must_follow_the_track_and_never_overlap() {
    let mut f = fixture();
    f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    // Half-open: the next segment may start where the last one ended.
    f.store.write_segment(f.write(2, 1000, 2000)).unwrap();
    let next = || f.write(3, 3000, 4000);
    let cases: Vec<(SegmentWrite, &str)> = vec![
        (f.write(3, 500, 1500), "overlap"),
        (f.write(2, 3000, 4000), "duplicate"),
        (
            SegmentWrite {
                generation: f.generation + 1_000_000,
                ..next()
            },
            "generation",
        ),
        (
            SegmentWrite {
                run: f.run + 1,
                ..next()
            },
            "run",
        ),
        (
            SegmentWrite {
                track: f.track + 1,
                ..next()
            },
            "track",
        ),
        (
            SegmentWrite {
                samples: samples(3100, 10, 100, 5, 10),
                ..next()
            },
            "samples",
        ),
        (
            SegmentWrite {
                samples: Vec::new(),
                ..next()
            },
            "samples",
        ),
        (
            SegmentWrite {
                samples: samples(2900, 10, 100, 5, 10)[1..].to_vec(),
                ..next()
            },
            "key_frame",
        ),
        (
            SegmentWrite {
                span: Span::new(-ms(100), ms(50)).unwrap(),
                samples: samples(-100, 1, 100, 5, 10),
                ..next()
            },
            "range",
        ),
    ];
    for (write, err) in cases {
        assert_eq!(f.store.write_segment(write).err(), Some(err), "{err}");
    }
    let mut unordered = f.write(3, 3000, 4000);
    unordered.samples.swap(1, 2);
    assert_eq!(f.store.write_segment(unordered).err(), Some("samples"));
    // Nothing refused left a file behind.
    assert_eq!(files(f.dir.path(), "blob").len(), 2);
    assert!(files(f.dir.path(), "part").is_empty());
    // After the track ends, only footage before the end is accepted.
    f.store.end_track(f.track, ms(2500)).unwrap();
    assert_eq!(
        f.store.write_segment(f.write(3, 2000, 3000)).err(),
        Some("range")
    );
    f.store.write_segment(f.write(3, 2000, 2500)).unwrap();
    // A stopped run takes nothing more and cannot be restarted.
    f.store.set_run_state(f.run, RunState::Stopped).unwrap();
    assert_eq!(
        f.store.write_segment(f.write(4, 2500, 2600)).err(),
        Some("stopped")
    );
    assert_eq!(
        f.store.set_run_state(f.run, RunState::Recording).err(),
        Some("state")
    );
    assert_eq!(
        f.store
            .add_track(f.run, 9, ms(3000), &TrackDetail::default())
            .err(),
        Some("stopped")
    );
}

#[test]
fn queries_order_runs_tracks_segments_and_gaps() {
    let mut f = fixture();
    let detail = TrackDetail {
        profile: "1080p30".into(),
        mask_revision: 2,
    };
    let second = f.store.add_track(f.run, 77, ms(500), &detail).unwrap();
    let run2 = f
        .store
        .start_run(
            WORK,
            &RunDetail {
                scope_revision: 3,
                origin_utc_ms: 1_700_000_000_000,
                consent_revision: 1,
                mode: "smart".into(),
            },
        )
        .unwrap();
    let third = f
        .store
        .add_track(run2, 78, 0, &TrackDetail::default())
        .unwrap();
    let other = f.store.start_run("work-2", &RunDetail::default()).unwrap();
    f.store
        .add_track(other, 79, 0, &TrackDetail::default())
        .unwrap();
    let tracks = f.store.tracks_for_work(WORK).unwrap();
    let ids: Vec<i64> = tracks.iter().map(|t| t.id).collect();
    assert_eq!(ids, [f.track, second, third]);
    assert_eq!(tracks[1].detail, detail);
    assert_eq!((tracks[1].ordinal, tracks[2].run_order), (2, 2));
    let runs = f.store.runs_for(WORK).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].detail.mode, "smart");
    for (seq, start) in [(1, 0), (2, 1000), (3, 2000)] {
        f.store
            .write_segment(f.write(seq, start, start + 1000))
            .unwrap();
    }
    let found: Vec<u64> = f
        .store
        .segments_in(f.track, span(1000, 2001))
        .unwrap()
        .iter()
        .map(|s| s.seq)
        .collect();
    assert_eq!(found, [2, 3]);
    f.store
        .add_gap(f.run, None, span(100, 200), GapReason::Paused)
        .unwrap();
    f.store
        .add_gap(f.run, Some(second), span(300, 400), GapReason::Signal)
        .unwrap();
    f.store
        .add_gap(f.run, Some(f.track), span(50, 60), GapReason::Permission)
        .unwrap();
    assert_eq!(
        f.store
            .add_gap(run2, Some(f.track), span(0, 1), GapReason::Paused)
            .err(),
        Some("track")
    );
    let reasons: Vec<GapReason> = f
        .store
        .gaps_for_track(f.track)
        .unwrap()
        .iter()
        .map(|g| g.reason)
        .collect();
    assert_eq!(reasons, [GapReason::Permission, GapReason::Paused]);
    assert_eq!(f.store.gaps_for_run(f.run).unwrap().len(), 3);
}

/// Stops a second segment's write at `step` and reopens the store.
fn crash_during_write(step: Step) -> Fixture {
    let mut f = fixture();
    f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    f.store.crash_at(Some(step));
    assert_eq!(
        f.store.write_segment(f.write(2, 1000, 2000)).err(),
        Some("crash")
    );
    f.reopen()
}

#[test]
fn a_crash_at_any_write_step_leaves_no_partial_or_duplicate_footage() {
    // (step, segments kept, temporary files found, orphan blobs found)
    let cases = [
        (Step::Reserved, 1, 0, 0),
        (Step::Written, 1, 1, 0),
        (Step::Synced, 1, 1, 0),
        (Step::Renamed, 1, 0, 1),
        (Step::DirSynced, 1, 0, 1),
        (Step::Committed, 2, 0, 0),
    ];
    for (step, kept, partial, orphans) in cases {
        let mut f = crash_during_write(step);
        let found = f.store.recovered();
        let segments = f.store.segments_in(f.track, span(0, 10_000)).unwrap();
        assert_eq!(segments.len(), kept, "{step:?}");
        assert_eq!(files(f.dir.path(), "blob").len(), kept, "{step:?}");
        assert!(files(f.dir.path(), "part").is_empty(), "{step:?}");
        assert_eq!(
            (found.partial, found.orphans, found.interrupted),
            (partial, orphans, 1),
            "{step:?}"
        );
        for segment in segments {
            f.store.verify_segment(segment.id).unwrap();
        }
        // The track ends at its last committed footage and never resumes.
        let track = &f.store.tracks_for_work(WORK).unwrap()[0];
        assert_eq!(track.end_us, Some(ms(1000 * kept as i64)), "{step:?}");
        assert_eq!(
            f.store.runs_for(WORK).unwrap()[0].state,
            RunState::Interrupted
        );
        assert_eq!(
            f.store.write_segment(f.write(3, 2000, 3000)).err(),
            Some("stopped")
        );
        assert_eq!(f.store.space().unwrap().reserved, 0);
        // A second open finds nothing more to repair.
        let f = f.reopen();
        assert_eq!(f.store.recovered(), Recovery::default(), "{step:?}");
    }
}

#[test]
fn recovery_turns_missing_and_damaged_blobs_into_gaps() {
    let mut f = fixture();
    let a = f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    let b = f.store.write_segment(f.write(2, 1000, 2000)).unwrap();
    let c = f.store.write_segment(f.write(3, 2000, 3000)).unwrap();
    let d = f.store.write_segment(f.write(4, 3000, 4000)).unwrap();
    std::fs::remove_file(blob_of(&f.store, a)).unwrap();
    // Truncated by one byte.
    let path = blob_of(&f.store, b);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    // A tampered header.
    let path = blob_of(&f.store, c);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[20] ^= 0x40;
    std::fs::write(&path, &bytes).unwrap();
    let revision = f.store.input_revision(WORK).unwrap();
    let f = f.reopen();
    let found = f.store.recovered();
    assert_eq!((found.missing, found.damaged), (1, 2));
    let kept: Vec<i64> = f
        .store
        .segments_in(f.track, span(0, 10_000))
        .unwrap()
        .iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(kept, [d]);
    let gaps: Vec<(Span, GapReason)> = f
        .store
        .gaps_for_track(f.track)
        .unwrap()
        .iter()
        .map(|g| (g.span, g.reason))
        .collect();
    assert_eq!(
        gaps,
        [
            (span(0, 1000), GapReason::Damaged),
            (span(1000, 2000), GapReason::Damaged),
            (span(2000, 3000), GapReason::Damaged),
        ]
    );
    assert!(f.store.input_revision(WORK).unwrap() > revision);
    assert_eq!(files(f.dir.path(), "blob").len(), 1);
}

#[test]
fn a_truncated_blob_is_refused_even_when_the_index_agrees() {
    let mut f = fixture();
    let mut write = f.write(1, 0, 1000);
    write.samples = samples(0, 10, 100, 5, 300_000);
    let id = f.store.write_segment(write).unwrap();
    // Cut the last chunk off and make the index claim the shorter size.
    let path = blob_of(&f.store, id);
    let bytes = std::fs::read(&path).unwrap();
    let cut = bytes.len() - (3_000_000 - 2 * CHUNK) - 28;
    std::fs::write(&path, &bytes[..cut]).unwrap();
    f.store
        .db
        .execute(
            "UPDATE media_segment SET byte_len=?2 WHERE id=?1",
            [id, cut as i64],
        )
        .unwrap();
    assert_eq!(
        f.store.read_samples(id, span(0, 100)).err(),
        Some("damaged")
    );
}

#[test]
fn a_blob_bound_elsewhere_is_refused() {
    // Two stores with the same layout: run 1, track 1, the same generation.
    let mut a = fixture();
    let dir_b = temp();
    let mut b = open_project(dir_b.path(), OTHER);
    let run = b.start_run(WORK, &RunDetail::default()).unwrap();
    let track = b
        .add_track(run, a.generation, 0, &TrackDetail::default())
        .unwrap();
    assert_eq!((run, track), (a.run, a.track));
    let in_a = a.store.write_segment(a.write(1, 0, 1000)).unwrap();
    let in_b = b.write_segment(a.write(1, 0, 1000)).unwrap();
    // Another project's blob under this project's name.
    std::fs::copy(blob_of(&a.store, in_a), blob_of(&b, in_b)).unwrap();
    assert_eq!(b.read_samples(in_b, span(0, 1000)).err(), Some("damaged"));
    // Another track's blob of the same size, swapped in the index.
    let second = a
        .store
        .add_track(a.run, a.generation, 0, &TrackDetail::default())
        .unwrap();
    let other = a
        .store
        .write_segment(SegmentWrite {
            track: second,
            ..a.write(1, 0, 1000)
        })
        .unwrap();
    let swap = |store: &Store, x: i64, y: i64| {
        let name = |id| -> String {
            store
                .db
                .query_row("SELECT blob FROM media_segment WHERE id=?1", [id], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        let (nx, ny) = (name(x), name(y));
        store
            .db
            .execute_batch(&format!(
                "UPDATE media_segment SET blob='tmp' WHERE id={x};
                 UPDATE media_segment SET blob='{nx}' WHERE id={y};
                 UPDATE media_segment SET blob='{ny}' WHERE id={x};"
            ))
            .unwrap();
    };
    swap(&a.store, in_a, other);
    assert_eq!(
        a.store.read_samples(in_a, span(0, 1000)).err(),
        Some("damaged")
    );
    assert_eq!(
        a.store.read_samples(other, span(0, 1000)).err(),
        Some("damaged")
    );
    // A blob claiming another time range in the index.
    swap(&a.store, in_a, other);
    a.store
        .db
        .execute("UPDATE media_segment SET start_us=1 WHERE id=?1", [in_a])
        .unwrap();
    assert_eq!(
        a.store.read_samples(in_a, span(0, 1000)).err(),
        Some("damaged")
    );
    // A name that is not one of ours never reaches the file system.
    a.store
        .db
        .execute(
            "UPDATE media_segment SET blob='../index' WHERE id=?1",
            [other],
        )
        .unwrap();
    assert_eq!(
        a.store.read_samples(other, span(0, 1000)).err(),
        Some("damaged")
    );
}

#[test]
fn space_is_reserved_before_writing_and_limits_stop_video_only() {
    let mut f = fixture();
    let one = f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    let size = f.store.used_bytes().unwrap();
    assert_eq!(
        size,
        std::fs::metadata(blob_of(&f.store, one)).unwrap().len()
    );
    f.store.set_limits(Limits {
        project: size * 2 + size / 2,
        device_reserve: 0,
    });
    assert!(!f.store.space().unwrap().warn);
    f.store.write_segment(f.write(2, 1000, 2000)).unwrap();
    let space = f.store.space().unwrap();
    assert!(space.warn && !space.full, "{space:?}");
    assert_eq!(
        f.store.write_segment(f.write(3, 2000, 3000)).err(),
        Some("limit")
    );
    assert!(files(f.dir.path(), "part").is_empty());
    assert_eq!(files(f.dir.path(), "blob").len(), 2);
    // Reservations for both windows are counted together.
    f.store.set_limits(Limits {
        project: size * 4,
        device_reserve: 0,
    });
    let held = f.store.reserve(size + 1).unwrap();
    assert_eq!(f.store.reserve(size).err(), Some("limit"));
    assert_eq!(
        f.store.write_segment(f.write(3, 2000, 3000)).err(),
        Some("limit")
    );
    drop(held);
    f.store.write_segment(f.write(3, 2000, 3000)).unwrap();
    // The device keeps its reserve whatever the project limit says.
    f.store.set_limits(Limits::default());
    f.store.set_probe(Box::new(|_| Some(DEVICE_RESERVE + 10)));
    assert_eq!(
        f.store.write_segment(f.write(4, 3000, 4000)).err(),
        Some("disk")
    );
    f.store.set_probe(Box::new(|_| Some(DEVICE_RESERVE)));
    assert!(f.store.space().unwrap().full);
    f.store.set_probe(Box::new(|_| Some(DEVICE_RESERVE * 2)));
    f.store.write_segment(f.write(4, 3000, 4000)).unwrap();
    assert_eq!(f.store.space().unwrap().reserved, 0);
}

#[test]
fn markers_are_idempotent_and_links_check_their_revision() {
    let mut f = fixture();
    let marker = MarkerWrite {
        work: WORK,
        row: 42,
        run: Some(f.run),
        observed_us: Some(ms(1200)),
        committed_at_ms: 1_700_000_000_000,
        source: MarkerSource::LocalSnapshot,
        basis: "observed",
    };
    let id = f.store.upsert_marker(marker).unwrap();
    let again = MarkerWrite {
        observed_us: None,
        ..marker
    };
    assert_eq!(f.store.upsert_marker(again).unwrap(), id);
    let markers = f.store.markers_for(WORK).unwrap();
    assert_eq!(markers.len(), 1);
    assert_eq!(
        (markers[0].observed_us, markers[0].source),
        (Some(ms(1200)), MarkerSource::LocalSnapshot)
    );
    let track = f.track;
    let mut set = |basis, expected| f.store.set_link(id, track, basis, expected);
    assert_eq!(set(Some(LinkBasis::Confirmed), 0), Ok(1));
    assert_eq!(set(Some(LinkBasis::Rejected), 0), Err("revision"));
    assert_eq!(set(None, 1), Ok(2));
    // A cleared link keeps counting, so an old view cannot win again.
    assert_eq!(set(Some(LinkBasis::Rejected), 0), Err("revision"));
    assert_eq!(set(Some(LinkBasis::Rejected), 2), Ok(3));
    let links = f.store.links_for(WORK).unwrap();
    assert_eq!(
        (links.len(), links[0].basis, links[0].revision),
        (1, LinkBasis::Rejected, 3)
    );
    // A track of another session cannot be linked.
    let run = f.store.start_run("work-2", &RunDetail::default()).unwrap();
    let foreign = f
        .store
        .add_track(run, 5, 0, &TrackDetail::default())
        .unwrap();
    assert_eq!(
        f.store.set_link(id, foreign, Some(LinkBasis::Confirmed), 0),
        Err("work")
    );
    assert_eq!(f.store.set_link(id + 9, f.track, None, 0), Err("link"));
    // The file history dropped the row.
    assert!(f.store.forget_marker(WORK, 42).unwrap());
    assert!(f.store.links_for(WORK).unwrap().is_empty());
    assert!(f.store.markers_for(WORK).unwrap().is_empty());
}

#[test]
fn edit_jobs_reuse_results_for_the_same_inputs() {
    let mut f = fixture();
    f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    let job = f.store.create_job(WORK, b"30s split", 1).unwrap();
    assert_eq!(f.store.create_job(WORK, b"30s split", 1).unwrap(), job);
    assert_ne!(f.store.create_job(WORK, b"60s split", 1).unwrap(), job);
    assert_ne!(f.store.create_job(WORK, b"30s split", 2).unwrap(), job);
    let info = f.store.job(job).unwrap().unwrap();
    assert_eq!(info.settings, b"30s split");
    assert_eq!(info.input_revision, f.store.input_revision(WORK).unwrap());
    assert_eq!((info.state, info.output), (JobState::Queued, None));
    f.store.set_job(job, JobState::Rendering, 2000).unwrap();
    let info = f.store.job(job).unwrap().unwrap();
    assert_eq!((info.state, info.progress), (JobState::Rendering, 1000));
    // New footage moves the revision, so the same settings plan anew.
    f.store.write_segment(f.write(2, 1000, 2000)).unwrap();
    assert_ne!(f.store.create_job(WORK, b"30s split", 1).unwrap(), job);
    let spans = [
        EditSpan {
            output_start: 0,
            output_end: 30,
            lane: 0,
            track: f.track,
            segment: Some(1),
            source: span(0, 1000),
        },
        EditSpan {
            output_start: 30,
            output_end: 45,
            lane: 0,
            track: f.track,
            segment: None,
            source: span(1000, 1500),
        },
    ];
    f.store.set_spans(job, &spans).unwrap();
    assert_eq!(f.store.spans(job).unwrap(), spans);
    // Results are encrypted and read by range across chunks.
    let data: Vec<u8> = (0..(CHUNK * 2 + 77)).map(|i| (i % 253) as u8).collect();
    let first = f.store.write_output(job, &data).unwrap();
    assert_eq!(f.store.output_len(first).unwrap(), data.len() as u64);
    let at = CHUNK - 10;
    assert_eq!(
        f.store.read_output(first, at as u64, 20).unwrap(),
        data[at..at + 20]
    );
    assert_eq!(
        f.store.read_output(first, 0, data.len() as u64 + 1).err(),
        Some("range")
    );
    // A new result replaces the old one only once it is stored.
    let second = f.store.write_output(job, b"short").unwrap();
    assert_eq!(f.store.job(job).unwrap().unwrap().output, Some(second));
    assert_eq!(f.store.read_output(first, 0, 1).err(), Some("output"));
    assert_eq!(f.store.read_output(second, 0, 5).unwrap(), b"short");
    assert_eq!(files(f.dir.path(), "blob").len(), 3);
}

/// A result streamed in small pieces on a reader is sealed a chunk at a
/// time and reads back the same before and after its commit; the job
/// points at it only once committed.
#[test]
fn a_streamed_result_reads_back_and_counts_only_once_committed() {
    let mut f = fixture();
    let job = f.store.create_job(WORK, b"split", 1).unwrap();
    for len in [0, 5, CHUNK, CHUNK * 2 + 77] {
        let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        let before = f.store.job(job).unwrap().unwrap().output;
        let reader = f.store.reader().unwrap();
        let mut writer = reader.output_writer(job).unwrap();
        for piece in data.chunks(4099) {
            writer.write(piece).unwrap();
        }
        assert_eq!(files(f.dir.path(), "part").len(), 1, "{len}");
        let finished = writer.finish().unwrap();
        assert!(files(f.dir.path(), "part").is_empty(), "{len}");
        assert_eq!(finished.data_len(), len as u64);
        assert_eq!(
            reader.read_finished(&finished, 0, len as u64).unwrap(),
            data
        );
        assert_eq!(f.store.job(job).unwrap().unwrap().output, before);
        let id = f.store.commit_output(finished).unwrap();
        assert_eq!(f.store.job(job).unwrap().unwrap().output, Some(id));
        assert_eq!(f.store.output_len(id).unwrap(), len as u64);
        assert_eq!(f.store.read_output(id, 0, len as u64).unwrap(), data);
        assert_eq!(files(f.dir.path(), "blob").len(), 1, "{len}");
        assert_eq!(f.store.space().unwrap().reserved, 0);
    }
}

/// A result dropped while written, finished but never committed, refused
/// because its job went, or offered to another project's store leaves no
/// file and holds no space.
#[test]
fn an_unfinished_lost_or_refused_result_leaves_no_file() {
    let mut f = fixture();
    let job = f.store.create_job(WORK, b"split", 1).unwrap();
    let finished = |store: &Store| {
        let mut writer = store.output_writer(job).unwrap();
        writer.write(&vec![1; CHUNK + 5]).unwrap();
        writer.finish().unwrap()
    };
    {
        let mut writer = f.store.output_writer(job).unwrap();
        writer.write(&vec![1; CHUNK + 5]).unwrap();
        assert_eq!(files(f.dir.path(), "part").len(), 1);
    }
    assert!(files(f.dir.path(), "part").is_empty());
    drop(finished(&f.store));
    assert!(files(f.dir.path(), "blob").is_empty());
    let other_dir = temp();
    let mut other = open_project(other_dir.path(), OTHER);
    assert_eq!(
        other.commit_output(finished(&f.store)).err(),
        Some("output")
    );
    assert!(files(f.dir.path(), "blob").is_empty());
    let late = finished(&f.store);
    f.store.discard_job(job).unwrap();
    assert_eq!(f.store.commit_output(late).err(), Some("job"));
    assert!(files(f.dir.path(), "blob").is_empty());
    assert!(files(f.dir.path(), "part").is_empty());
    assert_eq!(f.store.space().unwrap().reserved, 0);
}

/// A crash while a result is written leaves nothing after a restart, and
/// the job has no result.
#[test]
fn a_crash_while_a_result_is_written_leaves_nothing_after_restart() {
    // (step, temporary files found, orphan blobs found)
    let cases = [
        (Step::Written, 1, 0),
        (Step::Synced, 1, 0),
        (Step::Renamed, 0, 1),
        (Step::DirSynced, 0, 1),
    ];
    for (step, partial, orphans) in cases {
        let mut f = fixture();
        let job = f.store.create_job(WORK, b"split", 1).unwrap();
        f.store.crash_at(Some(step));
        assert_eq!(
            f.store.write_output(job, &vec![3; CHUNK + 1]).err(),
            Some("crash")
        );
        let f = f.reopen();
        let found = f.store.recovered();
        assert_eq!(
            (found.partial, found.orphans),
            (partial, orphans),
            "{step:?}"
        );
        assert!(files(f.dir.path(), "part").is_empty(), "{step:?}");
        assert!(files(f.dir.path(), "blob").is_empty(), "{step:?}");
        assert_eq!(f.store.job(job).unwrap().unwrap().output, None);
    }
}

/// The render worker's sink lays a result out straight into the store; it
/// reads back sample for sample before and after the commit, and writes
/// nothing once cancelled.
#[test]
fn a_result_sink_streams_into_the_store() {
    use super::jobs::{RESULT, ResultSink, ResultSource};
    use super::render::{SampleSink, SampleSource};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut f = fixture();
    let job = f.store.create_job(WORK, b"split", 1).unwrap();
    let wanted = samples(0, 300, 33, 30, 9000);
    let reader = f.store.reader().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut sink = ResultSink::new(reader.output_writer(job).unwrap(), cancel);
    for sample in &wanted {
        sink.put(sample.clone()).unwrap();
    }
    sink.finish(b"avcC-result", 640, 360).unwrap();
    let finished = sink.into_inner().unwrap().finish().unwrap();
    let all = Span {
        start: 0,
        end: i64::MAX,
    };
    let read = |source: &ResultSource| {
        let info = &source.tracks()[0];
        assert_eq!((info.width, info.height), (640, 360));
        assert_eq!(info.avcc, b"avcC-result");
        let runs = source.runs(RESULT, all).unwrap();
        assert_eq!(runs.len(), 1);
        runs[0].samples.clone()
    };
    let stop = Arc::new(AtomicBool::new(false));
    let pending = ResultSource::pending(reader, finished, stop.clone()).unwrap();
    assert_eq!(read(&pending), wanted);
    // A cancelled job's result stops reading, so its check ends at once.
    stop.store(true, Ordering::Release);
    assert!(pending.runs(RESULT, all).is_err());
    let id = f
        .store
        .commit_output(pending.into_finished().unwrap())
        .unwrap();
    let stored = ResultSource::stored(f.store.reader().unwrap(), id).unwrap();
    assert_eq!(read(&stored), wanted);

    let cancel = Arc::new(AtomicBool::new(false));
    let mut sink = ResultSink::new(Vec::new(), cancel.clone());
    sink.put(wanted[0].clone()).unwrap();
    cancel.store(true, Ordering::Release);
    assert!(sink.put(wanted[1].clone()).is_err());
    assert!(sink.finish(b"avcC", 1, 1).is_err());
    assert!(sink.into_inner().is_none());
}

/// A chunk the store cannot reserve stops the render as `space`, not as an
/// encoder failure, and the unfinished result leaves no file.
#[test]
fn a_result_out_of_space_is_named_space() {
    use super::jobs::ResultSink;
    use super::render::SampleSink;
    let mut f = fixture();
    let job = f.store.create_job(WORK, b"split", 1).unwrap();
    let used = f.store.used_bytes().unwrap();
    f.store.set_limits(Limits {
        project: used + (64 << 10),
        device_reserve: 0,
    });
    let reader = f.store.reader().unwrap();
    let mut sink = ResultSink::new(reader.output_writer(job).unwrap(), Default::default());
    let failed = samples(0, 30, 33, 30, 256 << 10)
        .into_iter()
        .find_map(|sample| sink.put(sample).err());
    assert!(failed.is_some());
    assert_eq!(sink.reason(), "space");
    drop(sink);
    assert!(files(f.dir.path(), "part").is_empty());
    assert!(files(f.dir.path(), "blob").is_empty());
}

/// A result finished after its footage was deleted is refused before it
/// gets a blob name, and its file goes.
#[test]
fn a_result_is_not_named_once_its_footage_is_deleted() {
    use super::jobs::ResultSink;
    use super::render::SampleSink;
    let (mut f, _, job) = deletion_fixture();
    let reader = f.store.reader().unwrap();
    let mut sink = ResultSink::new(reader.output_writer(job).unwrap(), Default::default());
    for sample in samples(0, 10, 33, 30, 300_000) {
        sink.put(sample).unwrap();
    }
    sink.finish(b"avcC", 1, 1).unwrap();
    let writer = sink.into_inner().unwrap();
    f.store.delete(&Target::Track(f.track)).unwrap();
    let blobs = files(f.dir.path(), "blob");
    assert!(writer.finish().is_err());
    assert!(files(f.dir.path(), "part").is_empty());
    assert_eq!(files(f.dir.path(), "blob"), blobs);
}

/// Two tracks with footage, a marker linked to the first, and a job with a
/// result that maps frames from the first.
fn deletion_fixture() -> (Fixture, i64, i64) {
    let mut f = fixture();
    let second = f
        .store
        .add_track(f.run, f.generation, 0, &TrackDetail::default())
        .unwrap();
    for seq in 1..=2u64 {
        let start = (seq as i64 - 1) * 1000;
        f.store
            .write_segment(f.write(seq, start, start + 1000))
            .unwrap();
        f.store
            .write_segment(SegmentWrite {
                track: second,
                ..f.write(seq, start, start + 1000)
            })
            .unwrap();
    }
    let marker = f
        .store
        .upsert_marker(MarkerWrite {
            work: WORK,
            row: 1,
            run: Some(f.run),
            observed_us: Some(ms(100)),
            committed_at_ms: 1,
            source: MarkerSource::LocalSnapshot,
            basis: "observed",
        })
        .unwrap();
    f.store
        .set_link(marker, f.track, Some(LinkBasis::Confirmed), 0)
        .unwrap();
    let job = f.store.create_job(WORK, b"split", 1).unwrap();
    f.store
        .set_spans(
            job,
            &[EditSpan {
                output_start: 0,
                output_end: 10,
                lane: 0,
                track: f.track,
                segment: None,
                source: span(0, 1000),
            }],
        )
        .unwrap();
    f.store.write_output(job, b"rendered").unwrap();
    f.store
        .add_gap(f.run, Some(f.track), span(10, 20), GapReason::Paused)
        .unwrap();
    (f, second, job)
}

#[test]
fn deleting_a_track_removes_its_footage_results_and_links_only() {
    let (mut f, second, job) = deletion_fixture();
    let impact = f.store.deletion_impact(&Target::Track(f.track)).unwrap();
    assert_eq!(
        (
            impact.tracks.as_slice(),
            impact.segments,
            impact.jobs.as_slice()
        ),
        ([f.track].as_slice(), 2, [job].as_slice())
    );
    assert!(impact.bytes > 0);
    let revision = f.store.input_revision(WORK).unwrap();
    f.store.delete(&Target::Track(f.track)).unwrap();
    assert!(f.store.input_revision(WORK).unwrap() > revision);
    let ids: Vec<i64> = f
        .store
        .tracks_for_work(WORK)
        .unwrap()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, [second]);
    assert!(
        f.store
            .segments_in(f.track, span(0, 10_000))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        f.store.segments_in(second, span(0, 10_000)).unwrap().len(),
        2
    );
    assert!(f.store.links_for(WORK).unwrap().is_empty());
    assert!(f.store.job(job).unwrap().is_none());
    assert_eq!(f.store.markers_for(WORK).unwrap().len(), 1);
    assert_eq!(files(f.dir.path(), "blob").len(), 2);
    assert_eq!(f.store.delete(&Target::Track(f.track)).err(), Some("track"));
}

#[test]
fn deleting_a_session_resumes_after_a_crash() {
    for step in [None, Some(Step::Marked), Some(Step::Removed)] {
        let (mut f, second, job) = deletion_fixture();
        f.store.crash_at(step);
        let result = f.store.delete(&Target::Work(WORK.into()));
        assert_eq!(result.err(), step.map(|_| "crash"));
        // Meanwhile nothing of the session is shown or written.
        assert!(f.store.tracks_for_work(WORK).unwrap().is_empty());
        assert!(
            f.store
                .segments_in(second, span(0, 10_000))
                .unwrap()
                .is_empty()
        );
        assert!(f.store.write_segment(f.write(9, 5000, 6000)).is_err());
        let f = f.reopen();
        assert_eq!(f.store.recovered().deletions, usize::from(step.is_some()));
        assert!(f.store.runs_for(WORK).unwrap().is_empty());
        assert!(f.store.markers_for(WORK).unwrap().is_empty());
        assert!(f.store.job(job).unwrap().is_none());
        assert!(f.store.gaps_for_run(f.run).unwrap().is_empty());
        assert_eq!(f.store.used_bytes().unwrap(), 0);
        assert!(files(f.dir.path(), "blob").is_empty(), "{step:?}");
        let left: i64 = f
            .store
            .db
            .query_row(
                "SELECT (SELECT COUNT(*) FROM media_deletion)+(SELECT COUNT(*) FROM media_segment)
                 +(SELECT COUNT(*) FROM media_track)+(SELECT COUNT(*) FROM media_output)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "{step:?}");
    }
}

/// 10 s of 30 fps at 4 Mbps with a key frame every 2 s, written five times
/// and then read at 100 random instants:
/// `cargo test -p hhh-desktop --lib media::store_tests::throughput -- --ignored --nocapture`
#[test]
#[ignore = "measurement"]
fn throughput() {
    use std::time::Instant;
    let mut f = fixture();
    let frame = 4_000_000 / 8 / 30;
    let base: Vec<EncodedSample> = (0..300i64)
        .map(|i| {
            let key = i % 60 == 0;
            // Five key frames of 4 frames' size keep the 4 Mbps average.
            let len = if key { frame * 4 } else { frame * 280 / 295 };
            EncodedSample {
                pts_us: i * 1_000_000 / 30,
                duration_us: 1_000_000 / 30,
                key,
                data: (0..len).map(|b| (b * 7 + i as usize) as u8).collect(),
            }
        })
        .collect();
    let bytes: usize = base.iter().map(|s| s.data.len()).sum();
    let mut writes = Vec::new();
    let mut id = 0;
    for seq in 1..=5u64 {
        let offset = (seq as i64 - 1) * 10_000_000;
        let mut samples = base.clone();
        for sample in &mut samples {
            sample.pts_us += offset;
        }
        let write = SegmentWrite {
            run: f.run,
            track: f.track,
            generation: f.generation,
            seq,
            span: Span::new(offset, offset + 10_000_000).unwrap(),
            format: b"avcC".to_vec(),
            samples,
        };
        let started = Instant::now();
        id = f.store.write_segment(write).unwrap();
        writes.push(started.elapsed().as_secs_f64());
    }
    writes.sort_by(f64::total_cmp);
    let mut reads = Vec::new();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for _ in 0..100 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let at = 40_000_000 + (seed % 10_000_000) as i64;
        let started = Instant::now();
        let read = f
            .store
            .read_samples(id, Span::new(at, at + 1).unwrap())
            .unwrap();
        reads.push((started.elapsed().as_secs_f64(), read.samples.len()));
    }
    reads.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mean = reads.iter().map(|r| r.1).sum::<usize>() as f64 / reads.len() as f64;
    println!(
        "segment {:.2} MB; write median {:.1} ms ({:.0} MB/s), max {:.1} ms; \
         random seek median {:.2} ms, p95 {:.2} ms, max {:.2} ms, {:.1} samples per seek",
        bytes as f64 / 1e6,
        writes[2] * 1e3,
        bytes as f64 / 1e6 / writes[2],
        writes[4] * 1e3,
        reads[50].0 * 1e3,
        reads[95].0 * 1e3,
        reads[99].0 * 1e3,
        mean,
    );
}

/// How long opening takes when recovery checks 1,000 committed segments,
/// about 2.8 hours of one window at 10 s per segment:
/// `cargo test -p hhh-desktop --lib media::store_tests::open_scan -- --ignored --nocapture`
#[test]
#[ignore = "measurement"]
fn open_scan() {
    use std::time::Instant;
    let mut f = fixture();
    for seq in 0..1000u64 {
        let start = seq as i64 * 1000;
        let mut write = f.write(seq, start, start + 1000);
        write.samples.truncate(1);
        f.store.write_segment(write).unwrap();
    }
    let mut times = Vec::new();
    let mut f = f;
    for _ in 0..5 {
        let started = Instant::now();
        f = f.reopen();
        times.push(started.elapsed().as_secs_f64());
        assert_eq!(f.store.recovered().damaged, 0);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "open with 1000 segments: median {:.1} ms, max {:.1} ms",
        times[2] * 1e3,
        times[4] * 1e3
    );
}

/// A blob that opens with the indexed size but cannot be read is the
/// device's failure, not damage: recovery stops and keeps the segment.
#[cfg(unix)]
#[test]
fn a_read_error_stops_recovery_instead_of_discarding_footage() {
    let mut f = fixture();
    let id = f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    // A directory in the blob's place opens, but every read fails.
    let path = blob_of(&f.store, id);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let len = std::fs::metadata(&path).unwrap().len() as i64;
    f.store
        .db
        .execute(
            "UPDATE media_segment SET byte_len=?2 WHERE id=?1",
            [id, len],
        )
        .unwrap();
    assert_eq!(f.store.verify_segment(id).err(), Some("storage"));
    let Fixture { dir, store, .. } = f;
    drop(store);
    assert_eq!(
        Store::open_as(dir.path(), KEY, PROJECT, SERVICE).err(),
        Some("storage")
    );
    let index = rusqlite::Connection::open(dir.path().join("index.sqlite")).unwrap();
    let (segments, gaps): (i64, i64) = index
        .query_row(
            "SELECT (SELECT COUNT(*) FROM media_segment),(SELECT COUNT(*) FROM media_gap)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((segments, gaps), (1, 0));
    assert!(path.is_dir());
}

/// A damaged result and its job's failure commit together: a crash before
/// the file goes leaves a failed job without a result, never a ready one.
#[test]
fn a_damaged_result_fails_its_job_in_the_same_commit() {
    let mut f = fixture();
    f.store.write_segment(f.write(1, 0, 1000)).unwrap();
    let job = f.store.create_job(WORK, b"split", 1).unwrap();
    let output = f.store.write_output(job, b"rendered").unwrap();
    f.store.set_job(job, JobState::Ready, 1000).unwrap();
    let name: String = f
        .store
        .db
        .query_row("SELECT blob FROM media_output WHERE id=?1", [output], |r| {
            r.get(0)
        })
        .unwrap();
    let path = f.store.blob_path(&name, "blob").unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[20] ^= 0x40;
    std::fs::write(&path, &bytes).unwrap();
    f.store.crash_at(Some(Step::Committed));
    assert_eq!(super::recovery::recover(&mut f.store).err(), Some("crash"));
    let info = f.store.job(job).unwrap().unwrap();
    assert_eq!((info.state, info.output), (JobState::Failed, None));
    assert!(path.exists());
    let f = f.reopen();
    assert_eq!(
        (f.store.recovered().orphans, f.store.recovered().damaged),
        (1, 0)
    );
    assert!(!path.exists());
    let info = f.store.job(job).unwrap().unwrap();
    assert_eq!((info.state, info.output), (JobState::Failed, None));
}

/// IDs of deleted rows never come back, even after a reopen, so a stale
/// confirmation or a late render cannot reach newer footage or results.
#[test]
fn deleted_ids_are_never_reused() {
    let mut f = fixture();
    let newest = f
        .store
        .add_track(f.run, f.generation, 0, &TrackDetail::default())
        .unwrap();
    f.store.delete(&Target::Track(newest)).unwrap();
    let job = f.store.create_job(WORK, b"split", 1).unwrap();
    f.store.discard_job(job).unwrap();
    let mut f = f.reopen();
    let run = f.store.start_run(WORK, &RunDetail::default()).unwrap();
    let track = f
        .store
        .add_track(run, f.generation, 0, &TrackDetail::default())
        .unwrap();
    assert!(track > newest, "{track} after {newest}");
    assert_eq!(f.store.delete(&Target::Track(newest)).err(), Some("track"));
    let again = f.store.create_job(WORK, b"split", 1).unwrap();
    assert!(again > job, "{again} after {job}");
    // A render of the discarded job cannot store under the new one.
    assert_eq!(f.store.write_output(job, b"stale").err(), Some("job"));
    assert!(f.store.job(again).unwrap().unwrap().output.is_none());
}

/// A session deletion that stopped part way is finished before a new run
/// starts in that session, and never reaches footage recorded since.
#[test]
fn an_unfinished_session_deletion_never_takes_later_footage() {
    let (mut f, _, _) = deletion_fixture();
    // Removing the files fails, so the deletion stays pending.
    f.store.crash_at(Some(Step::Removed));
    assert_eq!(
        f.store.delete(&Target::Work(WORK.into())).err(),
        Some("crash")
    );
    // A run cannot start while the deletion cannot finish.
    assert_eq!(
        f.store.start_run(WORK, &RunDetail::default()).err(),
        Some("crash")
    );
    f.store.crash_at(None);
    let run = f.store.start_run(WORK, &RunDetail::default()).unwrap();
    let pending: i64 = f
        .store
        .db
        .query_row("SELECT COUNT(*) FROM media_deletion", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending, 0);
    let generation = super::run::next_generation();
    let track = f
        .store
        .add_track(run, generation, 0, &TrackDetail::default())
        .unwrap();
    f.store
        .write_segment(SegmentWrite {
            run,
            track,
            generation,
            ..f.write(1, 0, 1000)
        })
        .unwrap();
    let f = f.reopen();
    assert_eq!(f.store.recovered().deletions, 0);
    let ids: Vec<i64> = f
        .store
        .tracks_for_work(WORK)
        .unwrap()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, [track]);
    assert_eq!(f.store.segments_in(track, span(0, 1000)).unwrap().len(), 1);
    assert_eq!(files(f.dir.path(), "blob").len(), 1);
}

/// Finishing a marked session deletion leaves a run it did not mark, with
/// its track and markers, even one beside the pending deletion.
#[test]
fn finishing_a_session_deletion_touches_only_what_it_marked() {
    let (mut f, _, _) = deletion_fixture();
    let run = f.store.start_run(WORK, &RunDetail::default()).unwrap();
    let track = f
        .store
        .add_track(run, f.generation, 0, &TrackDetail::default())
        .unwrap();
    f.store
        .upsert_marker(MarkerWrite {
            work: WORK,
            row: 2,
            run: Some(run),
            observed_us: None,
            committed_at_ms: 2,
            source: MarkerSource::LocalSnapshot,
            basis: "observed",
        })
        .unwrap();
    f.store.crash_at(Some(Step::Removed));
    assert_eq!(
        f.store.delete(&Target::Work(WORK.into())).err(),
        Some("crash")
    );
    f.store.crash_at(None);
    // As if the run had started after the deletion was marked.
    f.store
        .db
        .execute_batch(&format!(
            "UPDATE media_run SET state='recording' WHERE id={run};
             UPDATE media_track SET state='live' WHERE id={track};"
        ))
        .unwrap();
    let f = f.reopen();
    assert_eq!(f.store.recovered().deletions, 1);
    let runs: Vec<i64> = f
        .store
        .runs_for(WORK)
        .unwrap()
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(runs, [run]);
    let tracks: Vec<i64> = f
        .store
        .tracks_for_work(WORK)
        .unwrap()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(tracks, [track]);
    let rows: Vec<i64> = f
        .store
        .markers_for(WORK)
        .unwrap()
        .iter()
        .map(|m| m.row)
        .collect();
    assert_eq!(rows, [2]);
    assert!(files(f.dir.path(), "blob").is_empty());
}

/// A render that finishes after a track it read was deleted cannot store
/// spans or a result from that footage.
#[test]
fn a_render_finishing_after_its_track_was_deleted_is_refused() {
    let (mut f, second, done) = deletion_fixture();
    f.store.set_job(done, JobState::Ready, 1000).unwrap();
    // Under way, holding the first track's footage, no spans recorded yet.
    let running = f.store.create_job(WORK, b"timelapse", 1).unwrap();
    f.store.set_job(running, JobState::Rendering, 500).unwrap();
    // Finished from the second track only.
    let other = f.store.create_job(WORK, b"other", 1).unwrap();
    let from = |track| EditSpan {
        output_start: 0,
        output_end: 10,
        lane: 0,
        track,
        segment: None,
        source: span(0, 1000),
    };
    f.store.set_spans(other, &[from(second)]).unwrap();
    f.store.set_job(other, JobState::Ready, 1000).unwrap();
    let impact = f.store.deletion_impact(&Target::Track(f.track)).unwrap();
    assert_eq!(impact.jobs, [done, running]);
    f.store.delete(&Target::Track(f.track)).unwrap();
    assert!(f.store.job(running).unwrap().is_none());
    assert!(f.store.job(other).unwrap().is_some());
    assert_eq!(
        f.store.set_spans(running, &[from(f.track)]).err(),
        Some("job")
    );
    assert_eq!(f.store.write_output(running, b"late").err(), Some("job"));
    // A job planned with the deleted track's ID cannot map frames from it.
    let late = f.store.create_job(WORK, b"timelapse", 1).unwrap();
    assert_eq!(
        f.store.set_spans(late, &[from(f.track)]).err(),
        Some("stale")
    );
    assert!(f.store.spans(late).unwrap().is_empty());
    f.store.set_spans(late, &[from(second)]).unwrap();
    // While a deletion in the session is unfinished, nothing is stored.
    let kept = f.store.create_job(WORK, b"kept", 1).unwrap();
    f.store.set_job(kept, JobState::Ready, 1000).unwrap();
    f.store.crash_at(Some(Step::Removed));
    assert_eq!(f.store.delete(&Target::Track(second)).err(), Some("crash"));
    f.store.crash_at(None);
    assert!(f.store.job(kept).unwrap().is_some());
    assert_eq!(f.store.write_output(kept, b"late").err(), Some("stale"));
    // The second track's files went before the stop; no result was added.
    assert!(files(f.dir.path(), "blob").is_empty());
}

#[test]
fn report_guard_accepts_idle_ticks_and_rejects_media_writes() {
    let dir = temp();
    let mut store = open(dir.path());
    let shared = super::service::Shared::default();
    let mut guard = store.report_guard().unwrap();
    let epoch = shared.epoch(PROJECT);
    shared.block(PROJECT);
    assert_ne!(shared.epoch(PROJECT), epoch);
    drop(guard.lock().unwrap());
    store.start_run(WORK, &RunDetail::default()).unwrap();
    assert_eq!(guard.lock().err(), Some("report_stale"));
}

#[test]
fn window_images_are_sealed_scoped_and_independent_of_video() {
    let mut f = fixture();
    let gate = super::gate::Gate::open(0, 2);
    let mut stamp = ImageStamp {
        stream: "stream".into(),
        track: f.track,
        generation: 2,
        seq: 0,
        pts: 1,
        at: 5,
        scope: 1,
    };
    let a = b"\x89PNG\r\n\x1a\nprivate synthetic pixels";
    let b = b"\x89PNG\r\n\x1a\ndifferent pixels";
    assert_eq!(f.store.keep_image(WORK, &stamp, a, &gate), Ok(true));
    assert_eq!(f.store.keep_image(WORK, &stamp, a, &gate), Ok(false));
    let first = f.store.images(None).unwrap().pop().unwrap();
    let sealed: Vec<u8> = f
        .store
        .db
        .query_row("SELECT png FROM window_image", [], |r| r.get(0))
        .unwrap();
    assert!(!sealed.windows(a.len()).any(|w| w == a));
    assert!(f.store.image(&first.id, Some("other")).is_err());
    for (seq, png) in [(1, b.as_slice()), (2, a.as_slice())] {
        stamp.seq = seq;
        stamp.pts += 1;
        assert_eq!(f.store.keep_image(WORK, &stamp, png, &gate), Ok(true));
    }
    f.store.delete(&Target::Track(f.track)).unwrap();
    assert_eq!(f.store.images(None).unwrap().len(), 3);
    assert_eq!(f.store.image(&first.id, None).unwrap(), a);
    stamp.seq += 1;
    stamp.pts += 1;
    f.store.set_probe(Box::new(|_| Some(1)));
    assert_eq!(f.store.keep_image(WORK, &stamp, b, &gate), Err("disk"));
    gate.revoke(10);
    assert_eq!(f.store.keep_image(WORK, &stamp, b, &gate), Err("stale"));
    let impact = f.store.deletion_impact(&Target::Work(WORK.into())).unwrap();
    assert_eq!(impact.images, 3);
    assert_eq!(impact.bytes, f.store.used_bytes().unwrap());
    f.store.delete(&Target::Work(WORK.into())).unwrap();
    assert!(f.store.images(None).unwrap().is_empty());
}
