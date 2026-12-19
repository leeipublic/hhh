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
