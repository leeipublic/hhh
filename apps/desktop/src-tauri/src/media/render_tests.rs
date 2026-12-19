//! Planning, job and orchestration rules with in-memory streams and a fake
//! engine. They run on every OS without the screen-recording feature.

use super::*;
use crate::media::clock::ms;
use crate::media::edit::{self, Aspect, Fit, Mark, Pick, Rect, Why};
use std::cell::RefCell;

fn span(start: i64, end: i64) -> Span {
    Span::new(ms(start), ms(end)).expect("non-empty span")
}

/// Stored streams kept in memory, read the way the store reads them.
#[derive(Default)]
pub(crate) struct Memory {
    pub tracks: Vec<(TrackInfo, Vec<EncodedSample>)>,
    pub reads: RefCell<Vec<(u64, Span)>>,
}

impl SampleSource for Memory {
    fn tracks(&self) -> Vec<TrackInfo> {
        self.tracks.iter().map(|(info, _)| info.clone()).collect()
    }
    fn samples(&self, track: u64, span: Span) -> Result<Vec<EncodedSample>, String> {
        self.reads.borrow_mut().push((track, span));
        let (_, samples) = self
            .tracks
            .iter()
            .find(|(info, _)| info.id == track)
            .ok_or("no track")?;
        // Samples are in time order: search, as the store's index does.
        let at = samples.partition_point(|s| s.pts_us <= span.start);
        let first = samples[..at]
            .iter()
            .rposition(|s| s.key)
            .unwrap_or(at.min(samples.partition_point(|s| s.pts_us < span.start)));
        Ok(samples[first..]
            .iter()
            .take_while(|s| s.pts_us < span.end)
            .cloned()
            .collect())
    }
}

/// Collects a render; becomes a stored track only on `finish`.
#[derive(Default)]
pub(crate) struct Collect {
    pub samples: Vec<EncodedSample>,
    pub done: Option<TrackInfo>,
    pub aborted: bool,
}

impl SampleSink for Collect {
    fn put(&mut self, sample: EncodedSample) -> Result<(), String> {
        self.samples.push(sample);
        Ok(())
    }
    fn finish(&mut self, avcc: &[u8], width: u32, height: u32) -> Result<(), String> {
        let end = self.samples.last().map_or(1, |s| s.pts_us + s.duration_us);
        self.done = Some(TrackInfo {
            id: 1000,
            span: Span::new(0, end).ok_or("empty")?,
            width,
            height,
            avcc: avcc.to_vec(),
        });
        Ok(())
    }
    fn abort(&mut self) {
        self.samples.clear();
        self.aborted = true;
    }
}

/// Synthetic encoded stream: `fps` samples a second over `span`, a
/// keyframe every `gop` samples. The payload names the track and time.
pub(crate) fn stream(track: u64, span: Span, fps: i64, gop: usize) -> Vec<EncodedSample> {
    let step = 1_000_000 / fps;
    (0..)
        .map(|i| span.start + i * step)
        .take_while(|&pts| pts < span.end)
        .enumerate()
        .map(|(i, pts)| EncodedSample {
            pts_us: pts,
            duration_us: step,
            key: i % gop == 0,
            data: format!("{track}@{pts}").into_bytes(),
        })
        .collect()
}

fn info(id: u64, span: Span) -> TrackInfo {
    TrackInfo {
        id,
        span,
        width: 1920,
        height: 1080,
        avcc: vec![id as u8],
    }
}

/// Marks a scene change every `every` ms, cycling through `scenes`.
fn marks(span: Span, every: i64, scenes: u64) -> Vec<Mark> {
    (span.start..span.end)
        .step_by(ms(every) as usize)
        .enumerate()
        .map(|(i, at)| Mark {
            at,
            change: 0.2,
            scene: i as u64 % scenes,
        })
        .collect()
}

fn track(id: u64, range: Span, holes: Vec<Span>) -> TrackInput {
    TrackInput {
        id,
        span: range,
        width: 1920,
        height: 1080,
        holes,
        marks: marks(range, 1000, 7),
    }
}

/// Every frame's `(cell, track, instant)` in order.
fn frames(output: &Output) -> Vec<Vec<(usize, u64, Us)>> {
    (0..output.frames).map(|f| output.at(f)).collect()
}

#[test]
fn canvas_grid_and_placement() {
    assert_eq!(edit::canvas(Aspect::Wide, 1080), (1920, 1080));
    assert_eq!(edit::canvas(Aspect::Tall, 1080), (1080, 1920));
    assert_eq!(edit::canvas(Aspect::Square, 360), (360, 360));
    // Two 16:9 windows on a 16:9 canvas sit side by side; on 9:16, stacked.
    let wide = edit::grid(2, 1920, 1080);
    assert_eq!(
        wide[1],
        Rect {
            x: 960,
            y: 0,
            w: 960,
            h: 1080
        }
    );
    let tall = edit::grid(2, 1080, 1920);
    assert_eq!(
        tall[1],
        Rect {
            x: 0,
            y: 960,
            w: 1080,
            h: 960
        }
    );
    assert_eq!(edit::grid(4, 1920, 1080).len(), 4);
    assert_eq!(
        edit::grid(4, 1920, 1080)[3],
        Rect {
            x: 960,
            y: 540,
            w: 960,
            h: 540
        }
    );

    let cell = Rect {
        x: 960,
        y: 0,
        w: 960,
        h: 1080,
    };
    let boxed = edit::place(1920, 1080, cell, Fit::Letterbox);
    assert_eq!(
        boxed.dst,
        Rect {
            x: 960,
            y: 270,
            w: 960,
            h: 540
        }
    );
    assert_eq!(
        boxed.src,
        Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080
        }
    );
    let cropped = edit::place(1920, 1080, cell, Fit::Crop);
    assert_eq!(cropped.dst, cell);
    // 8:9 of a 1920×1080 picture stays visible, centred.
    assert_eq!(
        cropped.src,
        Rect {
            x: 480,
            y: 0,
            w: 960,
            h: 1080
        }
    );
    // A tall window letterboxed into a wide cell.
    let tall = edit::place(
        1000,
        2000,
        Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        },
        Fit::Letterbox,
    );
    assert_eq!(
        tall.dst,
        Rect {
            x: 690,
            y: 0,
            w: 540,
            h: 1080
        }
    );
}

#[test]
fn idle_waits_shorten_and_returns_are_found() {
    let footage = [span(0, 60_000)];
    let marks = [
        Mark {
            at: ms(0),
            change: 0.0,
            scene: 1,
        },
        Mark {
            at: ms(5_000),
            change: 0.4,
            scene: 2,
        },
        // 2 stays from 5 s to 40 s: 35 s, cut after its first 2 s.
        Mark {
            at: ms(40_000),
            change: 0.9,
            scene: 1,
        },
        Mark {
            at: ms(45_000),
            change: 0.3,
            scene: 3,
        },
    ];
    assert_eq!(
        edit::idle_cuts(&marks, &footage),
        // The last picture lasts 45–60 s: 15 s, also cut.
        [span(7_000, 40_000), span(47_000, 60_000)]
    );
    // A gap splits waits: neither half is long.
    let split = [span(0, 9_000), span(9_500, 15_000)];
    assert!(
        edit::idle_cuts(
            &[Mark {
                at: 0,
                change: 0.0,
                scene: 1
            }],
            &split
        )
        .is_empty()
    );
    // A→B→A marks the middle of B.
    assert_eq!(edit::returns(&marks), [ms(22_500)]);
}

#[test]
fn near_candidates_merge_and_slots_take_them() {
    let picks = vec![
        Pick {
            at: ms(1000),
            why: Why::Change,
        },
        Pick {
            at: ms(1200),
            why: Why::Save,
        },
        Pick {
            at: ms(5000),
            why: Why::Change,
        },
        Pick {
            at: ms(5300),
            why: Why::Change,
        },
        Pick {
            at: ms(9000),
            why: Why::Pin,
        },
    ];
    let merged = edit::merge_near(picks, edit::NEAR);
    assert_eq!(
        merged,
        [
            Pick {
                at: ms(1200),
                why: Why::Save
            },
            Pick {
                at: ms(5000),
                why: Why::Change
            },
            Pick {
                at: ms(9000),
                why: Why::Pin
            },
        ]
    );
    // Ten slots over 10 s sit at 0.5, 1.5, … s; candidates take the nearest.
    let times = edit::frame_times(span(0, 10_000), 10, &merged);
    assert_eq!(times.len(), 10);
    assert!(times.contains(&ms(1200)) && times.contains(&ms(5000)) && times.contains(&ms(9000)));
    assert!(times.windows(2).all(|w| w[0] < w[1]));
    // With one slot, the pin wins over the save.
    assert_eq!(edit::frame_times(span(0, 10_000), 1, &merged), [ms(9000)]);
}

#[test]
fn active_cuts_stabilise_and_blank_at_once() {
    let focus = [
        (ms(0), Some(0)),
        // A 300 ms flick to window 1 never took the focus.
        (ms(2000), Some(1)),
        (ms(2300), Some(0)),
        // 700 ms on window 1 is lengthened to a 1 s cut.
        (ms(4000), Some(1)),
        (ms(4700), Some(0)),
        (ms(8000), None),
        // A window that is not recorded blanks at once, however short.
        (ms(8100), Some(1)),
    ];
    assert_eq!(
        edit::active_cuts(&focus, ms(10_000)),
        [
            (span(0, 4000), 0),
            (span(4000, 5000), 1),
            (span(5000, 8000), 0),
            (span(8100, 10_000), 1),
        ]
    );
}

#[test]
fn per_window_plan_skips_holes_and_exclusions_and_maps_both_ways() {
    let input = Input {
        revision: 3,
        tracks: vec![
            track(1, span(0, 600_000), vec![span(100_000, 160_000)]),
            track(2, span(60_000, 600_000), vec![]),
        ],
        excluded: vec![span(300_000, 330_000)],
        pins: vec![ms(310_000), ms(400_000)],
        saves: vec![ms(200_000)],
        focus: None,
    };
    let settings = Settings::new(60_000_000, Layout::PerWindow);
    let plan = plan(&input, &settings).unwrap();
    assert_eq!(plan.outputs.len(), 2);
    for (id, output) in &plan.outputs {
        let id = id.unwrap();
        assert_eq!(output.frames, 1800, "60 s at 30 fps");
        assert_eq!(output.duration_us(), 60_000_000);
        let all = frames(output);
        for (f, shown) in all.iter().enumerate() {
            assert_eq!(shown.len(), 1);
            let (_, track, at) = shown[0];
            assert_eq!(track, id);
            assert!(!span(300_000, 330_000).contains(at), "excluded");
            assert!(id != 1 || !span(100_000, 160_000).contains(at), "gap");
            assert_eq!(output.frame_of(track, at), Some(f as u32), "round trip");
        }
        let times: Vec<Us> = all.iter().map(|s| s[0].2).collect();
        assert!(times.windows(2).all(|w| w[0] < w[1]), "source order");
        assert!(times.contains(&ms(400_000)), "pin kept");
        assert!(!times.contains(&ms(310_000)), "excluded pin dropped");
        assert!(times.contains(&ms(200_000)), "save picked");
    }
    // Same input, same plan.
    assert_eq!(super::plan(&input, &settings).unwrap(), plan);
}

#[test]
fn split_plan_shows_every_window_on_one_axis() {
    let input = Input {
        revision: 1,
        tracks: vec![
            track(1, span(0, 20_000), vec![span(5_000, 8_000)]),
            track(2, span(4_000, 20_000), vec![]),
        ],
        ..Input::default()
    };
    let mut settings = Settings::new(15_000_000, Layout::Split);
    settings.short_edge = 360;
    let plan = plan(&input, &settings).unwrap();
    let (_, output) = &plan.outputs[0];
    assert_eq!(output.frames, 450, "two windows still make 15 s");
    assert_eq!((output.width, output.height), (640, 360));
    assert_eq!(output.cells.len(), 2);
    let mut both = 0;
    for f in 0..output.frames {
        let shown = output.at(f);
        let at = shown[0].2;
        assert!(shown.iter().all(|s| s.2 == at), "one instant per frame");
        let has = |id: u64| shown.iter().any(|s| s.1 == id);
        assert_eq!(has(1), !span(5_000, 8_000).contains(at) && at < ms(20_000));
        assert_eq!(has(2), at >= ms(4_000));
        both += usize::from(has(1) && has(2));
        for (cell, track, at) in shown {
            assert_eq!(cell as u64, track - 1, "a window keeps its cell");
            assert_eq!(output.frame_of(track, at), Some(f));
        }
    }
    assert!(both > 0);
    // Footage is 20 s against a 15 s target: no suggestion.
    assert_eq!(plan.suggest_us, None);
    let long = Settings::new(60_000_000, Layout::Split);
    assert_eq!(
        super::plan(&input, &long).unwrap().suggest_us,
        Some(15_000_000)
    );
}

#[test]
fn active_plan_needs_a_trusted_signal() {
    let mut input = Input {
        revision: 1,
        tracks: vec![
            track(1, span(0, 20_000), vec![]),
            track(2, span(0, 20_000), vec![]),
        ],
        ..Input::default()
    };
    let settings = Settings::new(15_000_000, Layout::Active);
    assert_eq!(plan(&input, &settings), Err(Skip::NoActiveSignal));
    input.focus = Some(vec![
        (ms(0), Some(1)),
        (ms(8_000), None),
        (ms(10_000), Some(2)),
    ]);
    let plan = plan(&input, &settings).unwrap();
    let (_, output) = &plan.outputs[0];
    assert_eq!(output.frames, 450);
    for f in 0..output.frames {
        let shown = output.at(f);
        assert_eq!(shown.len(), 1);
        let (_, track, at) = shown[0];
        assert!(!span(8_000, 10_000).contains(at), "blank while elsewhere");
        assert_eq!(track, if at < ms(8_000) { 1 } else { 2 });
    }
}

#[test]
fn too_few_scenes_or_too_many_pins_make_no_video() {
    let mut still = track(1, span(0, 20_000), vec![]);
    still.marks = vec![Mark {
        at: 0,
        change: 0.0,
        scene: 4,
    }];
    let input = Input {
        tracks: vec![still],
        ..Input::default()
    };
    let settings = Settings::new(15_000_000, Layout::PerWindow);
    assert_eq!(
        plan(&input, &settings),
        Err(Skip::TooFewScenes {
            track: Some(1),
            found: 1
        })
    );
    // 20 pins a second apart need 20 frames; a 0.5 s result has 15.
    let input = Input {
        tracks: vec![track(1, span(0, 30_000), vec![])],
        pins: (0..20).map(|i| ms(1_000 + i * 1_000)).collect(),
        ..Input::default()
    };
    let short = Settings::new(500_000, Layout::PerWindow);
    // First and last are kept too.
    assert_eq!(
        plan(&input, &short),
        Err(Skip::TooManyPinned {
            frames: 22,
            needed_us: 733_334
        })
    );
    // Per window, a still window is skipped and the other still renders.
    let mut still = track(2, span(0, 20_000), vec![]);
    still.marks.iter_mut().for_each(|m| m.scene = 0);
    let input = Input {
        tracks: vec![track(1, span(0, 20_000), vec![]), still],
        ..Input::default()
    };
    let plan = plan(&input, &settings).unwrap();
    assert_eq!(plan.outputs.len(), 1);
    assert_eq!(
        plan.skipped,
        [Skip::TooFewScenes {
            track: Some(2),
            found: 1
        }]
    );
}

#[test]
fn jobs_are_idempotent_and_invalidated_by_new_input() {
    let settings = Settings::new(60_000_000, Layout::Split);
    let key = JobKey {
        work: 9,
        revision: 3,
        settings,
    };
    let mut jobs = Jobs::default();
    let (id, created) = jobs.request(key);
    assert!(created);
    assert_eq!(jobs.request(key), (id, false), "a retry reuses the job");
    assert_eq!(jobs.set(id, JobState::Verifying), Err(BadTransition));
    jobs.set(id, JobState::Planning).unwrap();
    jobs.set(
        id,
        JobState::Rendering {
            done: 0,
            total: 1800,
        },
    )
    .unwrap();
    jobs.set(
        id,
        JobState::Rendering {
            done: 900,
            total: 1800,
        },
    )
    .unwrap();
    jobs.set(id, JobState::Verifying).unwrap();
    // A newer revision appeared while verifying: the result is not kept.
    assert!(!jobs.accept(id, 4, false));
    assert_eq!(jobs.get(id).unwrap().state, JobState::Invalidated);
    let (again, created) = jobs.request(key);
    assert!(created && again != id);
    for state in [
        JobState::Planning,
        JobState::Rendering { done: 0, total: 1 },
        JobState::Verifying,
    ] {
        jobs.set(again, state).unwrap();
    }
    assert!(jobs.accept(again, 3, false));
    assert_eq!(jobs.request(key), (again, false), "ready is reused");
    assert_eq!(jobs.set(again, JobState::Cancelled), Err(BadTransition));
    // New input invalidates the ready result and any running job.
    let newer = JobKey { revision: 4, ..key };
    let (running, _) = jobs.request(newer);
    jobs.set(running, JobState::Planning).unwrap();
    assert_eq!(jobs.invalidate(9, 4), [again]);
    assert_eq!(jobs.invalidate(9, 5), [running]);
    // Cancel is allowed from any unfinished state and is final.
    let (c, _) = jobs.request(JobKey { revision: 5, ..key });
    jobs.set(c, JobState::Cancelled).unwrap();
    assert!(!jobs.accept(c, 5, false));
    assert_eq!(jobs.get(c).unwrap().state, JobState::Cancelled);
    // A deleted input is never accepted.
    let (d, _) = jobs.request(JobKey { revision: 6, ..key });
    for state in [
        JobState::Planning,
        JobState::Rendering { done: 0, total: 1 },
        JobState::Verifying,
    ] {
        jobs.set(d, state).unwrap();
    }
    assert!(!jobs.accept(d, 6, true));
}

#[test]
fn progress_is_coalesced_to_four_a_second() {
    let mut throttle = Throttle::default();
    let start = Instant::now();
    let passed = (0..100)
        .filter(|i| throttle.pass(start + Duration::from_millis(i * 10), false))
        .count();
    assert_eq!(passed, 4, "one second of updates every 10 ms");
    assert!(
        throttle.pass(start + Duration::from_millis(995), true),
        "state changes pass"
    );
}

/// Records what a render asks of the engine.
#[derive(Default)]
struct Fake {
    decoded: Vec<(usize, Us, bool)>,
    shown: Vec<Vec<Us>>,
    frames: Vec<Vec<(usize, Option<Us>)>>,
    last: Vec<Option<Us>>,
}

impl Engine for Fake {
    fn open_lane(&mut self, lane: usize, _avcc: &[u8]) -> Result<(), String> {
        if self.shown.len() <= lane {
            self.shown.resize(lane + 1, Vec::new());
            self.last.resize(lane + 1, None);
        }
        Ok(())
    }
    fn decode(&mut self, lane: usize, sample: &EncodedSample, show: bool) -> Result<(), String> {
        // H.264 needs every sample since the keyframe, in order.
        let ok = sample.key || self.last[lane].is_some_and(|l| l < sample.pts_us);
        assert!(
            ok,
            "lane {lane} decoded {} without its references",
            sample.pts_us
        );
        self.last[lane] = Some(sample.pts_us);
        self.decoded.push((lane, sample.pts_us, show));
        if show {
            self.shown[lane].push(sample.pts_us);
        }
        Ok(())
    }
    fn frame(
        &mut self,
        pts_us: Us,
        duration_us: Us,
        layers: &[Layer],
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<(), String> {
        let drawn = layers
            .iter()
            .map(|l| {
                // A layer names a picture its lane was asked to show.
                let kept = self.shown[l.lane].contains(&l.picture);
                (l.lane, kept.then_some(l.picture))
            })
            .collect();
        self.frames.push(drawn);
        out(EncodedSample {
            pts_us,
            duration_us,
            key: self.frames.len() % 60 == 1,
            data: vec![0],
        })
    }
    fn finish(
        &mut self,
        _out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        Ok(vec![0xAC])
    }
}

fn source_for(input: &Input) -> Memory {
    Memory {
        tracks: input
            .tracks
            .iter()
            .map(|t| {
                (info(t.id, t.span), {
                    let mut all = stream(t.id, t.span, 30, 60);
                    all.retain(|s| !t.holes.iter().any(|h| h.contains(s.pts_us)));
                    all
                })
            })
            .collect(),
        reads: RefCell::default(),
    }
}

#[test]
fn render_reads_only_what_the_plan_needs_in_source_order() {
    let input = Input {
        revision: 1,
        tracks: vec![
            track(1, span(0, 1_200_000), vec![span(30_000, 50_000)]),
            track(2, span(10_000, 1_200_000), vec![]),
        ],
        ..Input::default()
    };
    let mut settings = Settings::new(15_000_000, Layout::Split);
    settings.short_edge = 360;
    let plan = plan(&input, &settings).unwrap();
    let output = &plan.outputs[0].1;
    let source = source_for(&input);
    let mut engine = Fake::default();
    let mut sink = Collect::default();
    let mut updates = 0;
    let avcc = render(
        &source,
        output,
        &mut engine,
        &mut sink,
        &AtomicBool::new(false),
        &mut |_, _| updates += 1,
    )
    .unwrap();
    assert_eq!(avcc, [0xAC]);
    assert_eq!(sink.samples.len(), 450);
    assert_eq!(updates, 450);
    assert!(sink.done.is_some() && !sink.aborted);
    // Each lane decodes forward only. Frames 2.6 s apart with a keyframe
    // every 2 s skip whole groups: far less than the 35,000 samples.
    for lane in 0..2 {
        let times: Vec<Us> = engine
            .decoded
            .iter()
            .filter(|d| d.0 == lane)
            .map(|d| d.1)
            .collect();
        assert!(
            times.windows(2).all(|w| w[0] < w[1]),
            "lane {lane} in order"
        );
        assert!(
            times.len() < 35_000 / 2,
            "lane {lane} decoded {}",
            times.len()
        );
    }
    // Every frame shows, per lane, the latest picture at or before its
    // instant, and never one from before a gap.
    for (f, layers) in engine.frames.iter().enumerate() {
        for (cell, track, at) in output.at(f as u32) {
            let lane = (track - 1) as usize;
            let shown = layers.iter().find(|l| l.0 == lane).and_then(|l| l.1);
            let expect = at - at % 33_333;
            let gap_end = if track == 1 && at >= ms(50_000) {
                ms(50_000)
            } else {
                0
            };
            assert_eq!(cell, lane);
            if let Some(pts) = shown {
                assert!(
                    pts <= at && at - pts < 33_334 && pts >= gap_end,
                    "frame {f}: {pts} for {at}"
                );
            } else {
                assert!(
                    expect < gap_end || track == 2 && at < ms(10_000),
                    "frame {f} lost {at}"
                );
            }
        }
    }
    // Reads are bounded: a few seconds ahead, never the whole track.
    assert!(
        source
            .reads
            .borrow()
            .iter()
            .all(|(_, s)| s.len() <= 4_000_001 + 33_334)
    );
}

#[test]
fn cancel_mid_render_keeps_nothing() {
    let input = Input {
        tracks: vec![track(1, span(0, 60_000), vec![])],
        ..Input::default()
    };
    let plan = plan(&input, &Settings::new(15_000_000, Layout::PerWindow)).unwrap();
    let source = source_for(&input);
    let cancel = AtomicBool::new(false);
    let mut sink = Collect::default();
    let result = render(
        &source,
        &plan.outputs[0].1,
        &mut Fake::default(),
        &mut sink,
        &cancel,
        &mut |done, _| {
            if done == 100 {
                cancel.store(true, Ordering::Release);
            }
        },
    );
    assert_eq!(result, Err(RenderError::Cancelled));
    assert!(sink.aborted && sink.samples.is_empty() && sink.done.is_none());
}

struct Probe;

impl super::Probe for Probe {
    fn open(&mut self, avcc: &[u8]) -> Result<(), String> {
        (avcc == [0xAC]).then_some(()).ok_or("wrong avcc".into())
    }
    fn decode(&mut self, _sample: &EncodedSample, show: bool) -> Result<bool, String> {
        Ok(show)
    }
}

#[test]
fn verify_checks_count_times_and_keyframes() {
    let input = Input {
        tracks: vec![track(1, span(0, 60_000), vec![])],
        ..Input::default()
    };
    let plan = plan(&input, &Settings::new(60_000_000, Layout::PerWindow)).unwrap();
    let output = &plan.outputs[0].1;
    let mut sink = Collect::default();
    render(
        &source_for(&input),
        output,
        &mut Fake::default(),
        &mut sink,
        &AtomicBool::new(false),
        &mut |_, _| {},
    )
    .unwrap();
    let result = sink.done.clone().unwrap();
    let mut stored = Memory {
        tracks: vec![(result.clone(), sink.samples.clone())],
        reads: RefCell::default(),
    };
    let verified = verify(&stored, 1000, output, &mut Probe).unwrap();
    assert_eq!(
        verified,
        Verified {
            frames: 1800,
            duration_us: 60_000_000
        }
    );
    // One frame lost or out of time fails.
    stored.tracks[0].1.remove(900);
    assert!(verify(&stored, 1000, output, &mut Probe).is_err());
    stored.tracks[0].1 = sink.samples.clone();
    stored.tracks[0].1[0].key = false;
    assert!(verify(&stored, 1000, output, &mut Probe).is_err());
}

#[test]
fn export_names_are_clean_and_never_replace_a_file() {
    assert_eq!(export_stem("작업: 1/2.mp4"), "작업- 1-2");
    assert_eq!(export_stem("  ..hidden"), "hidden");
    assert_eq!(export_stem("/"), "-");
    assert_eq!(export_stem(" . "), "timelapse");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("clip.mp4"), b"mine").unwrap();
    let temp = export_temp(dir.path(), "clip");
    assert!(
        temp.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(".clip.")
    );
    std::fs::write(&temp, b"new").unwrap();
    let path = publish(&temp, dir.path(), "clip").unwrap();
    assert_eq!(path, dir.path().join("clip (2).mp4"));
    assert_eq!(std::fs::read(dir.path().join("clip.mp4")).unwrap(), b"mine");
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert!(!temp.exists());
}

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

#[test]
fn metadata_boxes_are_found_inside_the_movie() {
    let dir = tempfile::tempdir().unwrap();
    let clean = dir.path().join("clean.mp4");
    let trak = mp4_box(b"trak", &mp4_box(b"tkhd", &[0; 4]));
    let moov = mp4_box(b"moov", &[mp4_box(b"mvhd", &[0; 8]), trak.clone()].concat());
    let file = [mp4_box(b"ftyp", b"isom"), mp4_box(b"mdat", &[1; 32]), moov].concat();
    std::fs::write(&clean, &file).unwrap();
    let boxes = mp4_boxes(&clean).unwrap();
    assert_eq!(
        boxes,
        [
            "ftyp",
            "mdat",
            "moov/mvhd",
            "moov/trak/tkhd",
            "moov/trak",
            "moov"
        ]
    );
    assert!(private_boxes(&boxes).is_empty());
    let tagged = dir.path().join("tagged.mp4");
    let udta = mp4_box(
        b"udta",
        &mp4_box(&[0xA9, b'x', b'y', b'z'], b"+37.5+127.0/"),
    );
    let moov = mp4_box(b"moov", &[trak, udta].concat());
    std::fs::write(&tagged, [mp4_box(b"ftyp", b"isom"), moov].concat()).unwrap();
    let boxes = mp4_boxes(&tagged).unwrap();
    assert_eq!(
        private_boxes(&boxes),
        [&"moov/udta/?xyz".to_owned(), &"moov/udta".to_owned()]
    );
    // A truncated file is refused rather than passed.
    std::fs::write(&tagged, &file[..file.len() - 3]).unwrap();
    assert!(mp4_boxes(&tagged).is_err());
}
