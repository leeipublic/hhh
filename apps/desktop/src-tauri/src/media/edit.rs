//! Deterministic choices for smart sampling and timelapse planning.
//!
//! Everything here is integer or IEEE arithmetic over plain inputs, so the
//! same inputs give the same plan on both OSes and on every retry.

use super::clock::{Span, Us};

/// Smart mode compares a masked 160×90 thumbnail split into 16×9 tiles.
pub const THUMB_W: usize = 160;
pub const THUMB_H: usize = 90;
pub const TILES_X: usize = 16;
pub const TILES_Y: usize = 9;
const TILE_W: usize = THUMB_W / TILES_X;
const TILE_H: usize = THUMB_H / TILES_Y;
/// Two tiles at this mean difference, or one at [`STRONG`], is a change.
pub const SOFT: f32 = 8.0;
pub const STRONG: f32 = 32.0;
pub const SOFT_TILES: usize = 2;

/// Mean absolute difference per tile over the R, G and B channels (0–255)
/// of two 160×90 four-byte-per-pixel thumbnails; the fourth byte is ignored.
/// Returns `None` when either buffer has the wrong size.
pub fn tile_means(previous: &[u8], next: &[u8]) -> Option<Vec<f32>> {
    let len = THUMB_W * THUMB_H * 4;
    if previous.len() != len || next.len() != len {
        return None;
    }
    let mut sums = vec![0u32; TILES_X * TILES_Y];
    for y in 0..THUMB_H {
        let row = y * THUMB_W * 4;
        let tile_row = (y / TILE_H) * TILES_X;
        for x in 0..THUMB_W {
            let at = row + x * 4;
            let diff: u32 = (0..3)
                .map(|c| u32::from(previous[at + c].abs_diff(next[at + c])))
                .sum();
            sums[tile_row + x / TILE_W] += diff;
        }
    }
    let per_tile = (TILE_W * TILE_H * 3) as f32;
    Some(sums.into_iter().map(|sum| sum as f32 / per_tile).collect())
}

/// Whether a sample differs enough from the last *adopted* sample. The
/// caller keeps comparing against the adopted one, not the previous check,
/// so a slow change still adds up to a change.
pub fn changed(tile_means: &[f32]) -> bool {
    tile_means.iter().any(|&mean| mean >= STRONG)
        || tile_means.iter().filter(|&&mean| mean >= SOFT).count() >= SOFT_TILES
}

/// One stretch of usable footage that the timelapse plan gives frames to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub duration_us: Us,
    /// Frames this piece must keep (first, last, starred and pinned scenes).
    pub pinned: u32,
    /// Change score, clamped to 0–1.
    pub change: f64,
    /// Weight from confirmed file saves in the piece, clamped to 0–1.
    pub marker: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allocation {
    /// Pinned scenes alone need more frames than the target length has.
    TooManyPinned { needed: u32, available: u32 },
}

/// Output frames for a target length: `round(target_seconds × fps)`.
pub fn frame_count(target_us: Us, fps: u32) -> u32 {
    let frames = (i128::from(target_us) * i128::from(fps) + 500_000) / 1_000_000;
    u32::try_from(frames.max(0)).unwrap_or(u32::MAX)
}

/// Gives each piece its pinned frames first, then shares the rest in
/// proportion to `√(usable seconds) × (1 + change + marker)`. Whole shares
/// go first; leftover frames go one by one to the largest remainders, and
/// equal remainders favour the earlier piece.
pub fn allocate(target_us: Us, fps: u32, pieces: &[Piece]) -> Result<Vec<u32>, Allocation> {
    let total = frame_count(target_us, fps);
    let pinned: u32 = pieces.iter().map(|piece| piece.pinned).sum();
    if pinned > total {
        return Err(Allocation::TooManyPinned {
            needed: pinned,
            available: total,
        });
    }
    let rest = total - pinned;
    let weights: Vec<f64> = pieces
        .iter()
        .map(|piece| {
            let seconds = piece.duration_us.max(0) as f64 / 1_000_000.0;
            seconds.sqrt() * (1.0 + piece.change.clamp(0.0, 1.0) + piece.marker.clamp(0.0, 1.0))
        })
        .collect();
    let sum: f64 = weights.iter().sum();
    let exact: Vec<f64> = if sum > 0.0 {
        weights.iter().map(|w| f64::from(rest) * w / sum).collect()
    } else if pieces.is_empty() {
        Vec::new()
    } else {
        vec![f64::from(rest) / pieces.len() as f64; pieces.len()]
    };
    let mut frames: Vec<u32> = exact.iter().map(|share| share.floor() as u32).collect();
    let mut left = rest - frames.iter().sum::<u32>();
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by(|&a, &b| {
        let ra = exact[a] - exact[a].floor();
        let rb = exact[b] - exact[b].floor();
        rb.total_cmp(&ra).then(a.cmp(&b))
    });
    for index in order {
        if left == 0 {
            break;
        }
        frames[index] += 1;
        left -= 1;
    }
    Ok(frames
        .iter()
        .zip(pieces)
        .map(|(share, piece)| share + piece.pinned)
        .collect())
}

/// Pinned instants that survive exclusion. Exclusions always win, so a pin
/// inside an excluded range or outside the range is dropped.
pub fn usable_pins(range: Span, excluded: &[Span], pins: &[Us]) -> Vec<Us> {
    pins.iter()
        .copied()
        .filter(|&at| range.contains(at) && !excluded.iter().any(|span| span.contains(at)))
        .collect()
}

/// The stored state a finished render is checked against before its result
/// replaces anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderCheck {
    pub job_revision: u64,
    pub current_revision: u64,
    pub deleted: bool,
    pub cancelled: bool,
    pub verified: bool,
}

/// A render result is kept only if its inputs are still current, nothing
/// was deleted or cancelled meanwhile, and the output passed verification.
pub fn accept_render(check: RenderCheck) -> bool {
    check.job_revision == check.current_revision
        && !check.deleted
        && !check.cancelled
        && check.verified
}

/// A rectangle in pixels, origin at the top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Output shape of a timelapse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    Wide,
    Tall,
    Square,
}

/// How a picture meets its cell: whole with neutral margins (the default),
/// or filling the cell with the overflow cut off.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    #[default]
    Letterbox,
    Crop,
}

fn even(value: u32) -> u32 {
    value & !1
}

/// The canvas for an aspect whose short edge is `short` pixels (even sizes).
pub fn canvas(aspect: Aspect, short: u32) -> (u32, u32) {
    let short = even(short.max(2));
    let long = even(short * 16 / 9);
    match aspect {
        Aspect::Wide => (long, short),
        Aspect::Tall => (short, long),
        Aspect::Square => (short, short),
    }
}

/// Row-major cells for `count` windows on a `width × height` canvas. The
/// column count gives a 16:9 window the largest letterboxed picture; ties
/// put windows side by side.
pub fn grid(count: usize, width: u32, height: u32) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let n = u32::try_from(count).unwrap_or(u32::MAX);
    let picture = |cols: u32| {
        let rows = n.div_ceil(cols);
        let (w, h) = (u64::from(width / cols), u64::from(height / rows));
        // Area of a 16:9 picture letterboxed into a w×h cell.
        (w * 9).min(h * 16)
    };
    let cols = (1..=n)
        .max_by_key(|&cols| (picture(cols), cols))
        .unwrap_or(1);
    let rows = n.div_ceil(cols);
    let (w, h) = (even(width / cols), even(height / rows));
    (0..n)
        .map(|i| Rect {
            x: (i % cols) * w,
            y: (i / cols) * h,
            w,
            h,
        })
        .collect()
}

/// Where a source picture lands: `dst` on the canvas, showing `src` of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Placement {
    pub dst: Rect,
    pub src: Rect,
}

/// Places a `width × height` picture in `cell`. Letterbox keeps the whole
/// picture centred; crop fills the cell and `src` says what stays visible,
/// so the editor can show exactly what is cut. Sizes stay even and nothing
/// is scaled up beyond the cell.
pub fn place(width: u32, height: u32, cell: Rect, fit: Fit) -> Placement {
    let whole = Rect {
        x: 0,
        y: 0,
        w: width,
        h: height,
    };
    if width == 0 || height == 0 || cell.w == 0 || cell.h == 0 {
        return Placement {
            dst: Rect { w: 0, h: 0, ..cell },
            src: whole,
        };
    }
    let (sw, sh, cw, ch) = (
        u64::from(width),
        u64::from(height),
        u64::from(cell.w),
        u64::from(cell.h),
    );
    // Compare sw/sh with cw/ch without rounding.
    let wider = sw * ch >= cw * sh;
    match fit {
        Fit::Letterbox => {
            let (w, h) = if wider {
                (cw, (sh * cw / sw).max(2))
            } else {
                ((sw * ch / sh).max(2), ch)
            };
            let (w, h) = (even(w as u32), even(h as u32));
            Placement {
                dst: Rect {
                    x: cell.x + even((cell.w - w) / 2),
                    y: cell.y + even((cell.h - h) / 2),
                    w,
                    h,
                },
                src: whole,
            }
        }
        Fit::Crop => {
            let src = if wider {
                let w = (cw * sh / ch).max(1) as u32;
                Rect {
                    x: (width - w) / 2,
                    y: 0,
                    w,
                    h: height,
                }
            } else {
                let h = (ch * sw / cw).max(1) as u32;
                Rect {
                    x: 0,
                    y: (height - h) / 2,
                    w: width,
                    h,
                }
            };
            Placement { dst: cell, src }
        }
    }
}

/// One entry of the small change index kept while recording: the instant
/// a sample was adopted, its change score against the previously adopted
/// one (0–1), and a signature of its masked thumbnail. Equal signatures
/// mean the same picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub at: Us,
    pub change: f64,
    pub scene: u64,
}

/// A wait on one unchanged picture longer than this is shortened...
pub const IDLE_LONG: Us = 10_000_000;
/// ...to its first this many microseconds.
pub const IDLE_KEEP: Us = 2_000_000;
/// Candidates closer than this are one scene.
pub const NEAR: Us = 500_000;
/// Change scores from here up make a candidate on their own.
pub const CHANGE_PICK: f64 = 0.5;

/// Stretches of `footage` where the picture stayed the same for longer than
/// [`IDLE_LONG`], minus their first [`IDLE_KEEP`]: the time to leave out.
/// A stretch never crosses a gap, since `footage` is already split there.
pub fn idle_cuts(marks: &[Mark], footage: &[Span]) -> Vec<Span> {
    let mut cuts = Vec::new();
    for span in footage {
        let inside: Vec<&Mark> = marks.iter().filter(|m| span.contains(m.at)).collect();
        let mut i = 0;
        while i < inside.len() {
            let scene = inside[i].scene;
            let mut j = i + 1;
            while j < inside.len() && inside[j].scene == scene {
                j += 1;
            }
            let end = inside.get(j).map_or(span.end, |next| next.at);
            let start = inside[i].at;
            if end - start > IDLE_LONG
                && let Some(cut) = Span::new(start + IDLE_KEEP, end)
            {
                cuts.push(cut);
            }
            i = j;
        }
    }
    cuts
}

/// Middles of A→B→A: a picture that came back after a different one marks
/// the different one as worth a frame.
pub fn returns(marks: &[Mark]) -> Vec<Us> {
    // Runs of one picture: (scene, first instant).
    let mut runs: Vec<(u64, Us)> = Vec::new();
    for mark in marks {
        if runs.last().is_none_or(|&(scene, _)| scene != mark.scene) {
            runs.push((mark.scene, mark.at));
        }
    }
    runs.windows(3)
        .filter(|w| w[0].0 == w[2].0)
        .map(|w| w[1].1 + (w[2].1 - w[1].1) / 2)
        .collect()
}

/// Why an instant is a candidate, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Why {
    First,
    Last,
    Pin,
    Save,
    Return,
    Change,
}

impl Why {
    /// First, last and user pins must keep a frame.
    pub fn kept(self) -> bool {
        matches!(self, Why::First | Why::Last | Why::Pin)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pick {
    pub at: Us,
    pub why: Why,
}

/// Merges candidates closer than `near`: the stronger reason wins, then the
/// earlier instant. Returns them in time order.
pub fn merge_near(mut picks: Vec<Pick>, near: Us) -> Vec<Pick> {
    picks.sort_by_key(|pick| (pick.why, pick.at));
    let mut kept: Vec<Pick> = Vec::new();
    for pick in picks {
        if kept.iter().all(|k| (k.at - pick.at).abs() >= near) {
            kept.push(pick);
        }
    }
    kept.sort_by_key(|pick| pick.at);
    kept
}

/// The instants for `count` frames of `piece`: evenly spaced slots, with
/// each candidate (strongest first) moved into the nearest free slot.
/// Candidates without a free slot are dropped; kept ones always fit when
/// `count` is at least their number.
pub fn frame_times(piece: Span, count: u32, picks: &[Pick]) -> Vec<Us> {
    let n = i128::from(count);
    let len = i128::from(piece.len());
    let mut times: Vec<Us> = (0..n)
        .map(|j| piece.start + ((2 * j + 1) * len / (2 * n)) as Us)
        .collect();
    let mut taken = vec![false; times.len()];
    let mut order: Vec<&Pick> = picks.iter().filter(|p| piece.contains(p.at)).collect();
    order.sort_by_key(|pick| (pick.why, pick.at));
    for pick in order {
        let free = (0..times.len())
            .filter(|&j| !taken[j])
            .min_by_key(|&j| ((times[j] - pick.at).abs(), j));
        if let Some(j) = free {
            times[j] = pick.at;
            taken[j] = true;
        }
    }
    times.sort_unstable();
    times
}

/// A focus change must hold this long to count...
pub const STABLE_US: Us = 500_000;
/// ...and a shown window stays at least this long, unless the focus moves
/// to a window that is not recorded, which blanks at once.
pub const MIN_CUT_US: Us = 1_000_000;

/// Turns trusted front-window changes into cuts. `focus` lists
/// `(instant, lane)` in time order, `None` for a window that is not
/// recorded; the last state lasts until `end`. Returns the shown pieces.
pub fn active_cuts(focus: &[(Us, Option<usize>)], end: Us) -> Vec<(Span, usize)> {
    // Raw segments, merged when the lane repeats.
    let mut segs: Vec<(Us, Us, Option<usize>)> = Vec::new();
    for (i, &(at, lane)) in focus.iter().enumerate() {
        let until = focus.get(i + 1).map_or(end, |next| next.0).min(end);
        if until <= at {
            continue;
        }
        match segs.last_mut() {
            Some(last) if last.2 == lane => last.1 = until,
            _ => segs.push((at, until, lane)),
        }
    }
    // A shown window held for less than STABLE_US never took the focus:
    // the previous state continues (or the next one, at the start).
    let mut stable: Vec<(Us, Us, Option<usize>)> = Vec::new();
    for (i, seg) in segs.iter().enumerate() {
        let flicker = seg.2.is_some() && seg.1 - seg.0 < STABLE_US;
        match stable.last_mut() {
            Some(last) if flicker || last.2 == seg.2 => last.1 = seg.1,
            None if flicker => {
                if let Some(next) = segs.get(i + 1) {
                    stable.push((seg.0, seg.1, next.2));
                }
            }
            _ => stable.push(*seg),
        }
    }
    // Lengthen short cuts to MIN_CUT_US by taking time from the next shown
    // window; a hidden window still blanks at once.
    let mut out: Vec<(Span, usize)> = Vec::new();
    let mut i = 0;
    while i < stable.len() {
        let (start, mut stop, lane) = stable[i];
        if let Some(lane) = lane {
            while stop - start < MIN_CUT_US {
                let Some(next) = stable.get_mut(i + 1) else {
                    break;
                };
                if next.2.is_none() {
                    break;
                }
                let want = start + MIN_CUT_US;
                if next.1 - want < STABLE_US || next.2 == Some(lane) {
                    // The next cut would be too short: absorb it.
                    stop = next.1;
                    i += 1;
                } else {
                    next.0 = want;
                    stop = want;
                }
            }
            match out.last_mut() {
                Some((span, last)) if *last == lane && span.end == start => span.end = stop,
                _ => {
                    if let Some(span) = Span::new(start, stop) {
                        out.push((span, lane));
                    }
                }
            }
        }
        i += 1;
    }
    out
}
