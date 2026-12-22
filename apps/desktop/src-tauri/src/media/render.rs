//! Timelapse planning, the render job and its orchestration.
//!
//! Planning is plain arithmetic over track ranges, gaps and the small change
//! index, so the same inputs give the same frames on every OS and retry.
//! Rendering pulls only the samples the plan needs, in source order, from a
//! [`SampleSource`], hands them to an [`Engine`] (VideoToolbox on macOS) and
//! writes the encoded result to a [`SampleSink`]. Nothing here touches the
//! tracking thread or the webview.

use super::clock::{Span, Us};
use super::edit::{
    self, Allocation, Aspect, Fit, Mark, Pick, Piece, Placement, Rect, RenderCheck, Why,
};
use super::run::subtract;
use super::timeline::coverage;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The one sample type shared by capture, storage, rendering and playback.
pub use super::store::EncodedSample;

/// A stored stream: a window track or a rendered result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackInfo {
    pub id: u64,
    pub span: Span,
    /// The size and `avcC` record (SPS and PPS) of the first segment. A
    /// window track starts a segment with a new setup whenever the window
    /// is resized, so readers take each [`Run`]'s own `avcc`.
    pub width: u32,
    pub height: u32,
    pub avcc: Vec<u8>,
}

/// The samples one stored segment gives for a read. They all decode with
/// its `avcc`; the first is a keyframe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub avcc: Vec<u8>,
    pub samples: Vec<EncodedSample>,
}

/// Read access to stored streams, implemented by the media store.
///
/// A sample is on screen from its presentation time until the next sample
/// of its segment, or the segment's end for the last one; `duration_us` of
/// a read sample says exactly that. Stills and idle windows can stay on
/// screen for minutes after a sample captured as one frame.
pub trait SampleSource {
    fn tracks(&self) -> Vec<TrackInfo>;
    /// Per segment that overlaps `span`, in time order: from the keyframe
    /// at or before the sample on screen at `span.start` (or the segment's
    /// first sample) through the last sample that starts before
    /// `span.end`, in decode order.
    fn runs(&self, track: u64, span: Span) -> Result<Vec<Run>, String>;
    /// The samples of [`Self::runs`] without their setup, for streams that
    /// keep one setup throughout, such as rendered results.
    fn samples(&self, track: u64, span: Span) -> Result<Vec<EncodedSample>, String> {
        Ok(self
            .runs(track, span)?
            .into_iter()
            .flat_map(|run| run.samples)
            .collect())
    }
}

/// The picture size the first SPS of an `avcC` record gives, after its
/// cropping, or `None` if the record cannot be read.
pub fn avcc_size(avcc: &[u8]) -> Option<(u32, u32)> {
    if avcc.len() < 8 || avcc[0] != 1 || avcc[5] & 0x1f == 0 {
        return None;
    }
    let len = usize::from(u16::from_be_bytes([avcc[6], avcc[7]]));
    sps_size(avcc.get(8..8 + len)?)
}

/// Reads an RBSP bit by bit, Exp-Golomb codes included.
struct Bits {
    data: Vec<u8>,
    at: usize,
}

impl Bits {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.at / 8)?;
        let bit = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        Some(u32::from(bit))
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0u32, |v, _| Some((v << 1) | self.bit()?))
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        ((1u64 << zeros) - 1 + u64::from(self.bits(zeros)?))
            .try_into()
            .ok()
    }

    fn se(&mut self) -> Option<i64> {
        let k = i64::from(self.ue()?);
        Some(if k % 2 == 1 { (k + 1) / 2 } else { -k / 2 })
    }
}

/// The cropped picture size of an H.264 sequence parameter set NAL unit.
fn sps_size(nal: &[u8]) -> Option<(u32, u32)> {
    if nal.first()? & 0x1f != 7 {
        return None;
    }
    // Drop emulation prevention bytes (00 00 03).
    let mut data = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in &nal[1..] {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        data.push(b);
    }
    let mut r = Bits { data, at: 0 };
    let profile = r.bits(8)?;
    r.bits(16)?; // constraint flags and level
    r.ue()?; // seq_parameter_set_id
    let mut chroma = 1;
    if matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma = r.ue()?;
        if chroma == 3 && r.bit()? == 1 {
            // Separate colour planes are cropped as monochrome.
            chroma = 0;
        }
        r.ue()?; // bit_depth_luma_minus8
        r.ue()?; // bit_depth_chroma_minus8
        r.bit()?; // qpprime_y_zero_transform_bypass_flag
        if r.bit()? == 1 {
            let lists = if chroma == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.bit()? == 1 {
                    let (mut last, mut next) = (8i64, 8i64);
                    for _ in 0..if i < 6 { 16 } else { 64 } {
                        if next != 0 {
                            next = (last + r.se()? + 256).rem_euclid(256);
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    r.ue()?; // log2_max_frame_num_minus4
    match r.ue()? {
        0 => {
            r.ue()?; // log2_max_pic_order_cnt_lsb_minus4
        }
        1 => {
            r.bit()?;
            r.se()?;
            r.se()?;
            let cycle = r.ue()?;
            if cycle > 255 {
                return None;
            }
            for _ in 0..cycle {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?; // max_num_ref_frames
    r.bit()?; // gaps_in_frame_num_value_allowed_flag
    let mbs_wide = u64::from(r.ue()?) + 1;
    let units_high = u64::from(r.ue()?) + 1;
    let frames_only = u64::from(r.bit()?);
    if frames_only == 0 {
        r.bit()?; // mb_adaptive_frame_field_flag
    }
    r.bit()?; // direct_8x8_inference_flag
    let mut crop = [0u64; 4];
    if r.bit()? == 1 {
        for side in &mut crop {
            *side = u64::from(r.ue()?);
        }
    }
    let (unit_x, unit_y) = match chroma {
        0 | 3 => (1, 2 - frames_only),
        2 => (2, 2 - frames_only),
        _ => (2, 2 * (2 - frames_only)),
    };
    let width = (mbs_wide * 16).checked_sub(unit_x * (crop[0] + crop[1]))?;
    let height = ((2 - frames_only) * units_high * 16).checked_sub(unit_y * (crop[2] + crop[3]))?;
    Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?)).filter(|&(w, h)| w > 0 && h > 0)
}

/// Where a render writes its samples, implemented by the media store (which
/// seals them). Nothing written is kept unless `finish` succeeds.
pub trait SampleSink {
    fn put(&mut self, sample: EncodedSample) -> Result<(), String>;
    fn finish(&mut self, avcc: &[u8], width: u32, height: u32) -> Result<(), String>;
    fn abort(&mut self);
}

/// Timelapse lengths offered in the editor; any other length is allowed.
pub const LENGTHS: [Us; 5] = [15_000_000, 30_000_000, 60_000_000, 180_000_000, 300_000_000];
pub const FPS: u32 = 30;

/// Presentation time of output frame `frame` at `fps`, rounded to the
/// nearest microsecond.
pub fn frame_pts(frame: u32, fps: u32) -> Us {
    let fps = i64::from(fps.max(1));
    (i64::from(frame) * 1_000_000 + fps / 2) / fps
}

/// The output frame shown at `us`: the last one whose [`frame_pts`] is not
/// after it, so it is the exact inverse at every frame time.
pub fn frame_at(us: Us, fps: u32) -> u32 {
    let fps = i64::from(fps.max(1));
    let n = (us.max(0).saturating_add(1).saturating_mul(fps) - fps / 2 - 1) / 1_000_000;
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

/// Raises plan and render rules; a stored result of another version is stale.
pub const PLAN_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    /// One result per window.
    PerWindow,
    /// All windows side by side on one time axis.
    Split,
    /// The trusted front window at each moment.
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub target_us: Us,
    pub fps: u32,
    pub layout: Layout,
    pub aspect: Aspect,
    pub fit: Fit,
    /// Short edge of the canvas in pixels.
    pub short_edge: u32,
}

impl Settings {
    pub fn new(target_us: Us, layout: Layout) -> Self {
        Self {
            target_us,
            fps: FPS,
            layout,
            aspect: Aspect::Wide,
            fit: Fit::Letterbox,
            short_edge: 1080,
        }
    }
}

/// One window's stored footage as planning sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackInput {
    pub id: u64,
    pub span: Span,
    pub width: u32,
    pub height: u32,
    /// Gaps, locked, damaged and deleted ranges.
    pub holes: Vec<Span>,
    /// The change index, in time order.
    pub marks: Vec<Mark>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    /// Raised by every edit, deletion or new footage in the session.
    pub revision: u64,
    pub tracks: Vec<TrackInput>,
    /// Ranges the user left out. They win over everything.
    pub excluded: Vec<Span>,
    pub pins: Vec<Us>,
    /// First observations of confirmed file saves.
    pub saves: Vec<Us>,
    /// A separately consented, trusted front-window signal: `(instant,
    /// track)` in time order, `None` for a window that is not recorded.
    pub focus: Option<Vec<(Us, Option<u64>)>>,
}

/// Why a plan made no video.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "reason")]
pub enum Skip {
    /// Fewer than two different pictures are left.
    TooFewScenes {
        track: Option<u64>,
        found: usize,
    },
    /// Kept scenes need a longer result.
    TooManyPinned {
        frames: u32,
        needed_us: Us,
    },
    /// Active layout needs a trusted front-window signal.
    NoActiveSignal,
    NoFootage,
    BadSettings,
}

/// A run of output frames that shows one track in one cell. Frame
/// `out_start + k` shows the source picture at `source + k × step`, and
/// only a picture from `since` on (the start of that unbroken footage).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditSpan {
    pub out_start: u32,
    pub out_end: u32,
    pub cell: usize,
    pub track: u64,
    pub source: Us,
    pub step: Us,
    pub since: Us,
}

impl EditSpan {
    fn time(&self, frame: u32) -> Us {
        self.source + i64::from(frame - self.out_start) * self.step
    }
}

/// One video to render.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// Session-axis intervals with no source pixels in the composite.
    pub hidden: Vec<Span>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames: u32,
    pub cells: Vec<Rect>,
    /// How pictures meet their cells.
    pub fit: Fit,
    /// Where each track is drawn, per cell, at its planned size.
    pub places: Vec<(usize, u64, Placement)>,
    /// Sorted by `out_start`, then cell.
    pub spans: Vec<EditSpan>,
}

impl Output {
    /// What frame `frame` shows: `(cell, track, source instant)`.
    pub fn at(&self, frame: u32) -> Vec<(usize, u64, Us)> {
        self.spans
            .iter()
            .filter(|s| s.out_start <= frame && frame < s.out_end)
            .map(|s| (s.cell, s.track, s.time(frame)))
            .collect()
    }

    /// The last frame showing `track` at or before the source instant `at`.
    pub fn frame_of(&self, track: u64, at: Us) -> Option<u32> {
        self.spans
            .iter()
            .filter(|s| s.track == track && s.source <= at)
            .map(|s| {
                let k = if s.step > 0 {
                    ((at - s.source) / s.step).min(i64::from(s.out_end - s.out_start - 1))
                } else {
                    0
                };
                (s.time(s.out_start + k as u32), s.out_start + k as u32)
            })
            .max()
            .map(|(_, frame)| frame)
    }

    /// Presentation time of an output frame, exact at whole seconds.
    pub fn pts(&self, frame: u32) -> Us {
        frame_pts(frame, self.fps)
    }

    pub fn duration_us(&self) -> Us {
        self.pts(self.frames)
    }

    fn place(&self, cell: usize, track: u64) -> Option<Placement> {
        self.places
            .iter()
            .find(|(c, t, _)| *c == cell && *t == track)
            .map(|(_, _, p)| *p)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub version: u32,
    pub revision: u64,
    pub settings: Settings,
    /// One per window for [`Layout::PerWindow`], otherwise one.
    pub outputs: Vec<(Option<u64>, Output)>,
    /// Windows left out of a per-window plan, with the reason.
    pub skipped: Vec<Skip>,
    /// Footage time left after exclusions and shortened waits.
    pub usable_us: Us,
    /// Set when the footage is shorter than the target: the shorter length
    /// the outputs were planned at instead, so no still picture is
    /// stretched to fill time. Asking for that length plans the same.
    pub suggest_us: Option<Us>,
}

/// The longest offered length within `footage`, or the footage itself.
fn shorter(footage: Us) -> Us {
    LENGTHS
        .iter()
        .rev()
        .copied()
        .find(|&len| len <= footage)
        .unwrap_or(footage)
}

/// One piece of footage time and the tracks shown in it.
struct Part {
    span: Span,
    /// `(cell, track index, start of its unbroken footage)`.
    lanes: Vec<(usize, usize, Us)>,
}

/// Builds the plan. Deterministic: the same input and settings give the
/// same frames.
pub fn plan(input: &Input, settings: &Settings) -> Result<Plan, Skip> {
    if settings.fps == 0 || settings.target_us <= 0 || settings.short_edge < 16 {
        return Err(Skip::BadSettings);
    }
    let usable: Vec<Vec<Span>> = input
        .tracks
        .iter()
        .map(|t| subtract(t.span, t.holes.iter().chain(&input.excluded).copied()))
        .collect();
    let idle: Vec<Vec<Span>> = input
        .tracks
        .iter()
        .zip(&usable)
        .map(|(t, footage)| edit::idle_cuts(&t.marks, footage))
        .collect();
    let (width, height) = edit::canvas(settings.aspect, settings.short_edge);
    let full = Rect {
        x: 0,
        y: 0,
        w: width,
        h: height,
    };
    let mut groups: Vec<(Option<u64>, Vec<Rect>, Vec<Part>)> = Vec::new();
    match settings.layout {
        Layout::PerWindow => {
            for (i, t) in input.tracks.iter().enumerate() {
                let parts = usable[i]
                    .iter()
                    .flat_map(|span| {
                        subtract(*span, idle[i].iter().copied())
                            .into_iter()
                            .map(move |piece| Part {
                                span: piece,
                                lanes: vec![(0, i, span.start)],
                            })
                    })
                    .collect();
                groups.push((Some(t.id), vec![full], parts));
            }
        }
        Layout::Split => {
            let cells = edit::grid(input.tracks.len(), width, height);
            let mut parts = Vec::new();
            for cover in coverage(&usable) {
                // Shorten a wait only where every shown window waits.
                let mut still = vec![cover.span];
                for &lane in &cover.lanes {
                    still = still
                        .iter()
                        .flat_map(|s| idle[lane].iter().filter_map(|c| c.intersect(s)))
                        .collect();
                }
                for piece in subtract(cover.span, still) {
                    let lanes = cover
                        .lanes
                        .iter()
                        .map(|&lane| (lane, lane, since(&usable[lane], piece.start)))
                        .collect();
                    parts.push(Part { span: piece, lanes });
                }
            }
            groups.push((None, cells, parts));
        }
        Layout::Active => {
            let Some(focus) = &input.focus else {
                return Err(Skip::NoActiveSignal);
            };
            let lane_of = |id: u64| input.tracks.iter().position(|t| t.id == id);
            let focus: Vec<(Us, Option<usize>)> = focus
                .iter()
                .map(|&(at, id)| (at, id.and_then(lane_of)))
                .collect();
            let end = input.tracks.iter().map(|t| t.span.end).max().unwrap_or(0);
            let mut parts = Vec::new();
            for (cut, lane) in edit::active_cuts(&focus, end) {
                for span in &usable[lane] {
                    let Some(shown) = span.intersect(&cut) else {
                        continue;
                    };
                    for piece in subtract(shown, idle[lane].iter().copied()) {
                        parts.push(Part {
                            span: piece,
                            lanes: vec![(0, lane, span.start)],
                        });
                    }
                }
            }
            groups.push((None, vec![full], parts));
        }
    }

    let mut outputs = Vec::new();
    let mut skipped = Vec::new();
    let mut usable_us = 0;
    for (id, cells, parts) in groups {
        // Footage shorter than the target makes a shorter result, never a
        // slowed-down one that holds each picture longer than it was shown.
        let footage: Us = parts.iter().map(|p| p.span.len()).sum();
        let target = if footage < settings.target_us {
            shorter(footage)
        } else {
            settings.target_us
        };
        let built = match build(
            input,
            settings,
            target,
            (width, height),
            cells.clone(),
            &parts,
        ) {
            // Kept scenes may need more frames than the shorter length has.
            Err(Skip::TooManyPinned { needed_us, .. })
                if target < settings.target_us && needed_us <= settings.target_us =>
            {
                build(input, settings, needed_us, (width, height), cells, &parts)
            }
            other => other,
        };
        match built {
            Ok(output) => {
                usable_us = usable_us.max(parts.iter().map(|p| p.span.len()).sum());
                outputs.push((id, output));
            }
            Err(Skip::TooFewScenes { found, .. }) => {
                skipped.push(Skip::TooFewScenes { track: id, found });
            }
            Err(other) => skipped.push(other),
        }
    }
    if outputs.is_empty() {
        return Err(skipped.into_iter().next().unwrap_or(Skip::NoFootage));
    }
    let suggest_us = (usable_us < settings.target_us).then(|| shorter(usable_us));
    Ok(Plan {
        version: PLAN_VERSION,
        revision: input.revision,
        settings: *settings,
        outputs,
        skipped,
        usable_us,
        suggest_us,
    })
}

/// The start of the footage piece of `lane` that holds `at`.
fn since(footage: &[Span], at: Us) -> Us {
    footage
        .iter()
        .find(|s| s.contains(at))
        .map_or(at, |s| s.start)
}

fn build(
    input: &Input,
    settings: &Settings,
    target_us: Us,
    (width, height): (u32, u32),
    cells: Vec<Rect>,
    parts: &[Part],
) -> Result<Output, Skip> {
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return Err(Skip::NoFootage);
    };
    let inside = |at: Us| parts.iter().any(|p| p.span.contains(at));
    let shown: Vec<usize> = {
        let mut lanes: Vec<usize> = parts
            .iter()
            .flat_map(|p| p.lanes.iter().map(|l| l.1))
            .collect();
        lanes.sort_unstable();
        lanes.dedup();
        lanes
    };
    // Different pictures still left.
    let mut scenes: Vec<u64> = shown
        .iter()
        .flat_map(|&lane| {
            input.tracks[lane]
                .marks
                .iter()
                .filter(|m| parts.iter().any(|p| p.span.contains(m.at)))
                .map(|m| m.scene)
        })
        .collect();
    scenes.sort_unstable();
    scenes.dedup();
    if scenes.len() < 2 {
        return Err(Skip::TooFewScenes {
            track: None,
            found: scenes.len(),
        });
    }

    let range = Span {
        start: first.span.start,
        end: last.span.end,
    };
    let mut picks = vec![
        Pick {
            at: first.span.start,
            why: Why::First,
        },
        Pick {
            at: last.span.end - 1,
            why: Why::Last,
        },
    ];
    let pins = edit::usable_pins(range, &input.excluded, &input.pins);
    picks.extend(
        pins.into_iter()
            .filter(|&at| inside(at))
            .map(|at| Pick { at, why: Why::Pin }),
    );
    picks.extend(
        input
            .saves
            .iter()
            .copied()
            .filter(|&at| inside(at))
            .map(|at| Pick { at, why: Why::Save }),
    );
    for &lane in &shown {
        let marks = &input.tracks[lane].marks;
        picks.extend(
            edit::returns(marks)
                .into_iter()
                .filter(|&at| inside(at))
                .map(|at| Pick {
                    at,
                    why: Why::Return,
                }),
        );
        picks.extend(
            marks
                .iter()
                .filter(|m| m.change >= edit::CHANGE_PICK && inside(m.at))
                .map(|m| Pick {
                    at: m.at,
                    why: Why::Change,
                }),
        );
    }
    let picks = edit::merge_near(picks, edit::NEAR);

    let pieces: Vec<Piece> = parts
        .iter()
        .map(|part| {
            let within = |at: Us| part.span.contains(at);
            // Side by side, a piece counts its busiest window only.
            let change = part
                .lanes
                .iter()
                .flat_map(|l| input.tracks[l.1].marks.iter())
                .filter(|m| within(m.at))
                .map(|m| m.change)
                .fold(0.0, f64::max);
            let saves = input.saves.iter().filter(|&&at| within(at)).count();
            Piece {
                duration_us: part.span.len(),
                pinned: picks
                    .iter()
                    .filter(|p| p.why.kept() && within(p.at))
                    .count() as u32,
                change,
                marker: (saves as f64 / 2.0).min(1.0),
            }
        })
        .collect();
    let counts = edit::allocate(target_us, settings.fps, &pieces).map_err(
        |Allocation::TooManyPinned { needed, .. }| Skip::TooManyPinned {
            frames: needed,
            needed_us: (u64::from(needed) * 1_000_000).div_ceil(u64::from(settings.fps)) as Us,
        },
    )?;

    let mut places = Vec::new();
    for part in parts {
        for &(cell, lane, _) in &part.lanes {
            let track = &input.tracks[lane];
            if !places.iter().any(|&(c, t, _)| c == cell && t == track.id) {
                let place = edit::place(track.width, track.height, cells[cell], settings.fit);
                places.push((cell, track.id, place));
            }
        }
    }

    let mut spans: Vec<EditSpan> = Vec::new();
    let mut frame = 0u32;
    for (part, &count) in parts.iter().zip(&counts) {
        if count == 0 {
            continue;
        }
        let times = edit::frame_times(part.span, count, &picks);
        for at in times {
            for &(cell, lane, since) in &part.lanes {
                let track = input.tracks[lane].id;
                push(&mut spans, frame, cell, track, at, since);
            }
            frame += 1;
        }
    }
    spans.sort_by_key(|s| (s.out_start, s.cell));
    Ok(Output {
        hidden: Vec::new(),
        width,
        height,
        fps: settings.fps,
        frames: frame,
        cells,
        fit: settings.fit,
        places,
        spans,
    })
}

/// Adds one frame, extending the cell's last span when the step stays even.
fn push(spans: &mut Vec<EditSpan>, frame: u32, cell: usize, track: u64, at: Us, since: Us) {
    if let Some(last) = spans.iter_mut().rev().find(|s| s.cell == cell)
        && last.out_end == frame
        && last.track == track
        && last.since == since
    {
        let frames = last.out_end - last.out_start;
        let step = at - last.time(last.out_end - 1);
        if step > 0 && (frames == 1 || step == last.step) {
            last.step = step;
            last.out_end += 1;
            return;
        }
    }
    spans.push(EditSpan {
        out_start: frame,
        out_end: frame + 1,
        cell,
        track,
        source: at,
        step: 0,
        since,
    });
}

/// Job states. `Cancelled`, `Failed` and `Invalidated` can follow any
/// state before `Ready`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum JobState {
    Queued,
    Planning,
    Rendering { done: u32, total: u32 },
    Verifying,
    Ready,
    Cancelled,
    Failed { reason: String },
    Invalidated,
    Skipped { skip: Skip },
}

impl JobState {
    pub fn finished(&self) -> bool {
        matches!(
            self,
            JobState::Ready
                | JobState::Cancelled
                | JobState::Failed { .. }
                | JobState::Invalidated
                | JobState::Skipped { .. }
        )
    }

    fn rank(&self) -> u8 {
        match self {
            JobState::Queued => 0,
            JobState::Planning => 1,
            JobState::Rendering { .. } => 2,
            JobState::Verifying => 3,
            _ => 4,
        }
    }

    /// Whether `next` may follow: forward through the main path (rendering
    /// may report progress repeatedly), or to any end before ready.
    pub fn allows(&self, next: &JobState) -> bool {
        if self.finished() {
            return false;
        }
        match next {
            JobState::Queued => false,
            JobState::Planning | JobState::Verifying => next.rank() == self.rank() + 1,
            JobState::Rendering { .. } => {
                matches!(self, JobState::Planning | JobState::Rendering { .. })
            }
            JobState::Ready => matches!(self, JobState::Verifying),
            JobState::Skipped { .. } => matches!(self, JobState::Planning),
            JobState::Cancelled | JobState::Failed { .. } | JobState::Invalidated => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobKey {
    pub work: u64,
    pub revision: u64,
    pub settings: Settings,
}

#[derive(Debug)]
pub struct Job {
    pub id: u64,
    pub key: JobKey,
    pub state: JobState,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BadTransition;

/// The render jobs of the process. A request for the same work, revision
/// and settings returns the job already queued, running or ready, so a
/// retried session end or a restart never builds the same result twice.
#[derive(Debug, Default)]
pub struct Jobs {
    jobs: Vec<Job>,
    next: u64,
}

impl Jobs {
    /// Returns the job for `key` and whether it was created now.
    pub fn request(&mut self, key: JobKey) -> (u64, bool) {
        if let Some(job) = self.jobs.iter().find(|j| {
            j.key == key
                && matches!(
                    j.state,
                    JobState::Queued
                        | JobState::Planning
                        | JobState::Rendering { .. }
                        | JobState::Verifying
                        | JobState::Ready
                )
        }) {
            return (job.id, false);
        }
        self.next += 1;
        self.jobs.push(Job {
            id: self.next,
            key,
            state: JobState::Queued,
        });
        (self.next, true)
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn set(&mut self, id: u64, next: JobState) -> Result<(), BadTransition> {
        let job = self
            .jobs
            .iter_mut()
            .find(|j| j.id == id)
            .ok_or(BadTransition)?;
        if !job.state.allows(&next) {
            return Err(BadTransition);
        }
        job.state = next;
        Ok(())
    }

    /// A work's input changed: every unfinished job of an older revision
    /// stops, and ready results of an older revision are no longer current.
    /// Returns the jobs whose state changed.
    pub fn invalidate(&mut self, work: u64, revision: u64) -> Vec<u64> {
        let mut changed = Vec::new();
        for job in &mut self.jobs {
            let old = job.key.work == work && job.key.revision < revision;
            if old && (!job.state.finished() || job.state == JobState::Ready) {
                job.state = JobState::Invalidated;
                changed.push(job.id);
            }
        }
        changed
    }

    /// Moves a verified job to ready only if [`edit::accept_render`] agrees.
    pub fn accept(&mut self, id: u64, current_revision: u64, deleted: bool) -> bool {
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
            return false;
        };
        let check = RenderCheck {
            job_revision: job.key.revision,
            current_revision,
            deleted,
            cancelled: job.state == JobState::Cancelled,
            verified: job.state == JobState::Verifying,
        };
        if edit::accept_render(check) {
            job.state = JobState::Ready;
            true
        } else {
            if !job.state.finished() {
                job.state = JobState::Invalidated;
            }
            false
        }
    }
}

/// Lets numeric progress through at most four times a second; state
/// changes always pass.
#[derive(Debug, Default)]
pub struct Throttle {
    last: Option<Instant>,
}

pub const PROGRESS_EVERY: Duration = Duration::from_millis(250);

impl Throttle {
    pub fn pass(&mut self, now: Instant, state_change: bool) -> bool {
        let due = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= PROGRESS_EVERY);
        if state_change || due {
            self.last = Some(now);
            true
        } else {
            false
        }
    }
}

/// Decodes, composites and encodes. Each lane is one decoder; a track uses
/// up to two (see `Feed`). Decoding may run ahead: the render queues the
/// next frame's samples before it asks for the current frame, so a lane
/// keeps the pictures it was asked to show until a frame names a later one.
pub trait Engine {
    /// Opens a decoder for `avcc` as `lane`, replacing the one there.
    fn open_lane(&mut self, lane: usize, avcc: &[u8]) -> Result<(), String>;
    /// Queues one sample; `show` keeps its picture for a coming frame.
    fn decode(&mut self, lane: usize, sample: &EncodedSample, show: bool) -> Result<(), String>;
    /// Draws, over a neutral background, each layer's picture (the lane's
    /// shown picture at the given instant) and encodes the frame. A layer
    /// whose picture failed to decode fails the frame.
    fn frame(
        &mut self,
        pts_us: Us,
        duration_us: Us,
        layers: &[Layer],
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<(), String>;
    /// Flushes the encoder and returns the result's `avcC`; fails if any
    /// open lane failed to decode.
    fn finish(
        &mut self,
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<Vec<u8>, String>;
}

/// One picture of a frame: lane, where it goes, and which shown picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layer {
    pub lane: usize,
    pub place: Placement,
    pub picture: Us,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    Cancelled,
    Failed(String),
}

/// How far ahead a lane reads in one call.
const AHEAD: Us = 4_000_000;

/// A decoder setup and the picture size it gives.
type Setup = (Rc<Vec<u8>>, (u32, u32));

/// A shown picture: its time, the engine lane decoding it and its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shown {
    pts: Us,
    lane: usize,
    size: (u32, u32),
}

/// Samples of one track already read but not decoded. A track has two
/// engine lanes, `index` and `index + count`: a new decoder setup (a
/// resized window) opens the other one, so a frame queued but not yet drawn
/// keeps the picture it names.
#[derive(Default)]
struct Feed {
    /// Each sample with the `avcC` of its segment.
    buffer: VecDeque<(Rc<Vec<u8>>, EncodedSample)>,
    /// Everything before this instant has been read.
    until: Us,
    /// Presentation time of the last sample read.
    last: Option<Us>,
    /// The setup and picture size of the open lane.
    open: Option<Setup>,
    /// Which of the two lanes is open.
    second: bool,
    /// The last shown picture.
    shown: Option<Shown>,
}

impl Feed {
    /// Decodes up to the picture at `at` and shows it if it belongs to the
    /// footage that started at `since`.
    fn advance(
        &mut self,
        source: &dyn SampleSource,
        engine: &mut dyn Engine,
        (index, count): (usize, usize),
        track: &TrackInfo,
        at: Us,
        since: Us,
    ) -> Result<(), String> {
        if self.last.is_none() || at >= self.until {
            let jump = self.last.is_none() || at - self.until > AHEAD;
            let from = if jump { at } else { self.until };
            let span = Span {
                start: from,
                end: (at + 1).max(from + AHEAD),
            };
            let got = source.runs(track.id, span)?.into_iter().flat_map(|run| {
                let avcc = Rc::new(run.avcc);
                run.samples.into_iter().map(move |s| (avcc.clone(), s))
            });
            if jump {
                self.buffer = got.collect();
                // A fresh read starts at a keyframe; anything before one
                // cannot be decoded on its own.
                while self.buffer.front().is_some_and(|(_, s)| !s.key) {
                    self.buffer.pop_front();
                }
            } else {
                let last = self.last.unwrap_or(Us::MIN);
                self.buffer.extend(got.filter(|(_, s)| s.pts_us > last));
            }
            self.last = self.buffer.back().map(|(_, s)| s.pts_us).or(self.last);
            self.until = span.end;
        }
        // Decode what is due; skip whole groups before the last keyframe.
        // Each segment starts with a keyframe, so a new setup can only
        // begin at `restart`.
        let due = self
            .buffer
            .iter()
            .take_while(|(_, s)| s.pts_us <= at)
            .count();
        let restart = self
            .buffer
            .iter()
            .take(due)
            .rposition(|(_, s)| s.key)
            .unwrap_or(0);
        self.buffer.drain(..restart);
        for k in restart..due {
            let (avcc, sample) = self.buffer.pop_front().ok_or("feed")?;
            if self.open.as_ref().is_none_or(|(open, _)| **open != *avcc) {
                if self.open.is_some() {
                    self.second = !self.second;
                }
                let lane = index + usize::from(self.second) * count;
                engine.open_lane(lane, &avcc)?;
                let size = avcc_size(&avcc).unwrap_or((track.width, track.height));
                self.open = Some((avcc, size));
            }
            let lane = index + usize::from(self.second) * count;
            let show = k + 1 == due;
            engine.decode(lane, &sample, show)?;
            if show {
                let size = self.open.as_ref().map_or((0, 0), |(_, size)| *size);
                self.shown = Some(Shown {
                    pts: sample.pts_us,
                    lane,
                    size,
                });
            }
        }
        // A picture from before a gap never stands in for later footage.
        if self.shown.is_some_and(|shown| shown.pts < since) {
            self.shown = None;
        }
        Ok(())
    }
}

/// Renders one output: reads only the samples the plan needs, in source
/// order, and checks for cancellation before every frame. On cancel or
/// failure the sink is aborted, so nothing partial is kept.
pub fn render(
    source: &dyn SampleSource,
    output: &Output,
    engine: &mut dyn Engine,
    sink: &mut dyn SampleSink,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u32, u32),
) -> Result<Vec<u8>, RenderError> {
    let result = render_inner(source, output, engine, sink, cancel, progress);
    if result.is_err() {
        sink.abort();
    }
    result
}

fn render_inner(
    source: &dyn SampleSource,
    output: &Output,
    engine: &mut dyn Engine,
    sink: &mut dyn SampleSink,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u32, u32),
) -> Result<Vec<u8>, RenderError> {
    let fail = RenderError::Failed;
    let infos: HashMap<u64, TrackInfo> = source.tracks().into_iter().map(|t| (t.id, t)).collect();
    let mut lanes: Vec<u64> = output.spans.iter().map(|s| s.track).collect();
    lanes.sort_unstable();
    lanes.dedup();
    let tracks: Vec<&TrackInfo> = lanes
        .iter()
        .map(|track| {
            infos
                .get(track)
                .ok_or_else(|| fail(format!("track {track} is missing")))
        })
        .collect::<Result<_, _>>()?;
    let lane_of = |track: u64| lanes.iter().position(|&t| t == track).unwrap_or(0);
    let mut feeds: Vec<Feed> = lanes.iter().map(|_| Feed::default()).collect();
    let mut write = |sample: EncodedSample| sink.put(sample);
    let mut first = 0;
    // The frame whose samples are queued and that is drawn once the next
    // frame's samples are queued too, so decoding overlaps drawing.
    let mut ready: Option<(u32, Vec<Layer>)> = None;
    for frame in 0..=output.frames {
        if cancel.load(Ordering::Acquire) {
            return Err(RenderError::Cancelled);
        }
        let mut layers = Vec::new();
        if frame < output.frames {
            while output.spans.get(first).is_some_and(|s| s.out_end <= frame) {
                first += 1;
            }
            for span in output.spans[first..]
                .iter()
                .take_while(|s| s.out_start <= frame)
                .filter(|s| frame < s.out_end)
            {
                let index = lane_of(span.track);
                let track = tracks[index];
                let feed = &mut feeds[index];
                feed.advance(
                    source,
                    engine,
                    (index, lanes.len()),
                    track,
                    span.time(frame),
                    span.since,
                )
                .map_err(fail)?;
                let Some(shown) = feed.shown else {
                    continue;
                };
                // Apply after decoding, before compositing. A smart still can
                // outlive the interval in which its pixels were recorded.
                if output
                    .hidden
                    .iter()
                    .any(|r| r.contains(span.time(frame)) || r.contains(shown.pts))
                {
                    continue;
                }
                // A segment of another size is placed for its own size.
                let place = output.place(span.cell, span.track).map(|planned| {
                    if shown.size == (track.width, track.height) {
                        planned
                    } else {
                        edit::place(
                            shown.size.0,
                            shown.size.1,
                            output.cells[span.cell],
                            output.fit,
                        )
                    }
                });
                if let Some(place) = place {
                    layers.push(Layer {
                        lane: shown.lane,
                        place,
                        picture: shown.pts,
                    });
                }
            }
        }
        if let Some((done, layers)) = ready.take() {
            let pts = output.pts(done);
            engine
                .frame(pts, output.pts(done + 1) - pts, &layers, &mut write)
                .map_err(fail)?;
            progress(done + 1, output.frames);
        }
        ready = Some((frame, layers));
    }
    let avcc = engine.finish(&mut write).map_err(fail)?;
    sink.finish(&avcc, output.width, output.height)
        .map_err(fail)?;
    Ok(avcc)
}

/// What [`verify`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    pub frames: u32,
    pub duration_us: Us,
}

/// Decodes one sample at a time; used to check results.
pub trait Probe {
    fn open(&mut self, avcc: &[u8]) -> Result<(), String>;
    /// Decodes a sample and says whether a picture came out when `show`.
    fn decode(&mut self, sample: &EncodedSample, show: bool) -> Result<bool, String>;
}

/// Checks a stored result: exact frame count and times, a keyframe first,
/// and that the first, middle and last frames decode. Reads in chunks so a
/// long result is never held in memory at once.
pub fn verify(
    source: &dyn SampleSource,
    track: u64,
    output: &Output,
    probe: &mut dyn Probe,
) -> Result<Verified, String> {
    const CHUNK: Us = 10_000_000;
    let info = source
        .tracks()
        .into_iter()
        .find(|t| t.id == track)
        .ok_or("result is missing")?;
    let end = output.duration_us();
    let mut frames = 0u32;
    let mut duration_us = 0;
    let mut from = 0;
    while from < end {
        let span = Span {
            start: from,
            end: (from + CHUNK).min(end),
        };
        for sample in source.samples(track, span)? {
            if sample.pts_us < span.start {
                continue;
            }
            let i = frames;
            if i == 0 && !sample.key {
                return Err("result does not start with a keyframe".into());
            }
            if sample.pts_us != output.pts(i)
                || sample.duration_us != output.pts(i + 1) - output.pts(i)
            {
                return Err(format!("frame {i} has the wrong time"));
            }
            frames += 1;
            duration_us = sample.pts_us + sample.duration_us;
        }
        from = span.end;
    }
    if frames != output.frames {
        return Err(format!("{frames} frames, expected {}", output.frames));
    }
    for target in [0, frames / 2, frames.saturating_sub(1)] {
        let at = output.pts(target);
        let samples = source.samples(
            track,
            Span {
                start: at,
                end: at + 1,
            },
        )?;
        if !samples.first().is_some_and(|s| s.key) || samples.last().map(|s| s.pts_us) != Some(at) {
            return Err(format!("frame {target} cannot be reached"));
        }
        probe.open(&info.avcc)?;
        let mut shown = false;
        let last = samples.len() - 1;
        for (k, sample) in samples.iter().enumerate() {
            shown = probe.decode(sample, k == last)?;
        }
        if !shown {
            return Err(format!("frame {target} does not decode"));
        }
    }
    Ok(Verified {
        frames,
        duration_us,
    })
}

/// A file name for an export: the user's name without separators or
/// control characters, never empty or hidden.
pub fn export_stem(name: &str) -> String {
    let name = name.strip_suffix(".mp4").unwrap_or(name);
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    if clean.is_empty() {
        "timelapse".to_owned()
    } else {
        clean.chars().take(120).collect()
    }
}

/// The hidden temporary name a new export is written to, next to where it
/// will end up, so no plaintext copy is ever made elsewhere.
pub fn export_temp(dir: &std::path::Path, stem: &str) -> std::path::PathBuf {
    dir.join(format!(
        ".{stem}.{}.partial.mp4",
        uuid::Uuid::new_v4().simple()
    ))
}

/// Gives a finished temporary file its final name without replacing any
/// existing file: `name.mp4`, then `name (2).mp4` and so on. A hard link
/// claims the name atomically; volumes without links fall back to a rename
/// after checking the name is free.
pub fn publish(
    temp: &std::path::Path,
    dir: &std::path::Path,
    stem: &str,
) -> std::io::Result<std::path::PathBuf> {
    use std::io::ErrorKind;
    for n in 1..1000 {
        let name = if n == 1 {
            format!("{stem}.mp4")
        } else {
            format!("{stem} ({n}).mp4")
        };
        let path = dir.join(name);
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::MoveFileW;
            let wide =
                |p: &std::path::Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
            let from = wide(temp);
            let to = wide(&path);
            // Same directory, no replacement, even on volumes without hard links.
            // SAFETY: both paths are terminated and live throughout the call.
            if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } != 0 {
                return Ok(path);
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
        #[cfg(not(windows))]
        match std::fs::hard_link(temp, &path) {
            Ok(()) => {
                std::fs::remove_file(temp)?;
                return Ok(path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) if !path.exists() => {
                std::fs::rename(temp, &path)?;
                return Ok(path);
            }
            Err(_) => continue,
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// Every box of an MP4 as a path such as `moov/trak/mdia`, reading only box
/// headers outside `moov`.
pub fn mp4_boxes(path: &std::path::Path) -> std::io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut out = Vec::new();
    let mut at = 0u64;
    while at + 8 <= len {
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0u8; 16];
        file.read_exact(&mut head[..8])?;
        let mut size = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let mut header = 8;
        if size == 1 {
            file.read_exact(&mut head[8..])?;
            size = u64::from_be_bytes(head[8..16].try_into().unwrap_or_default());
            header = 16;
        } else if size == 0 {
            size = len - at;
        }
        if size < header || at + size > len {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let name = box_name(&head[4..8]);
        if name == "moov" {
            let mut body = vec![0; usize::try_from(size - header).unwrap_or(0)];
            file.read_exact(&mut body)?;
            children(&body, &name, &mut out);
        }
        out.push(name);
        at += size;
    }
    Ok(out)
}

fn box_name(kind: &[u8]) -> String {
    kind.iter()
        .map(|&b| if b.is_ascii_graphic() { b as char } else { '?' })
        .collect()
}

/// Boxes that hold only other boxes.
const CONTAINERS: [&str; 8] = [
    "moov", "trak", "mdia", "minf", "stbl", "edts", "dinf", "udta",
];

fn children(body: &[u8], parent: &str, out: &mut Vec<String>) {
    let mut at = 0;
    while at + 8 <= body.len() {
        let size =
            u32::from_be_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]) as usize;
        if size < 8 || at + size > body.len() {
            out.push(format!("{parent}/?"));
            return;
        }
        let name = format!("{parent}/{}", box_name(&body[at + 4..at + 8]));
        let kind = &name[name.len() - 4..];
        if CONTAINERS.contains(&kind) {
            children(&body[at + 8..at + size], &name, out);
        }
        out.push(name);
        at += size;
    }
}

/// Boxes that would carry location, device, user or tool metadata.
pub fn private_boxes(boxes: &[String]) -> Vec<&String> {
    boxes
        .iter()
        .filter(|path| {
            let kind = &path[path.len().saturating_sub(4)..];
            matches!(kind, "udta" | "meta" | "loci" | "ilst" | "uuid" | "xml ")
                || kind.starts_with('?')
        })
        .collect()
}

#[cfg(test)]
#[path = "render_tests.rs"]
pub(crate) mod tests;
