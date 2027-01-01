//! Which captured frames a window track keeps, per input mode.
//!
//! The capture layer hands every admitted frame's masked 160×90 thumbnail
//! here and gets back what to do with that frame and with the one frame it
//! may hold. Everything is pure, so the same rules run on both OSes and in
//! the tests without a screen.

use super::clock::Us;
use super::edit::{THUMB_H, THUMB_W, changed, tile_means};

/// Bytes in one 160×90 four-byte-per-pixel thumbnail.
pub const THUMB_LEN: usize = THUMB_W * THUMB_H * 4;
/// Normal mode keeps at most this many frames per second.
pub const NORMAL_FPS: i64 = 30;
/// Smart mode checks, and so keeps, at most this many frames per second.
pub const SMART_PER_SECOND: i64 = 4;
/// Interval choices in seconds.
pub const INTERVALS: [u8; 4] = [1, 2, 5, 10];
/// Capture timing jitter tolerated before a frame counts as early. Smart
/// mode keeps the slack small so the four-per-second cap holds; the
/// capture source's own minimum frame interval does most of the limiting.
const SMART_SLACK_US: Us = 10_000;
const INTERVAL_SLACK_US: Us = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode", content = "seconds")]
pub enum Mode {
    /// Continuous video, up to 30 frames per second.
    Normal,
    /// One still every 1, 2, 5 or 10 seconds.
    Interval(u8),
    /// Stills where the masked picture changed, up to four per second.
    Smart,
    /// Independent PNG selection, alone or sharing a window with video.
    Images,
    ImagesSmart,
    ImagesInterval(u8),
    ImagesNormal,
}

impl Mode {
    pub fn images(self) -> bool {
        matches!(
            self,
            Self::Images | Self::ImagesSmart | Self::ImagesInterval(_) | Self::ImagesNormal
        )
    }

    pub fn video(self) -> Option<Self> {
        match self {
            Self::Images => None,
            Self::ImagesSmart => Some(Self::Smart),
            Self::ImagesNormal => Some(Self::Normal),
            Self::ImagesInterval(seconds) => Some(Self::Interval(seconds)),
            mode => Some(mode),
        }
    }

    /// Only the listed interval lengths are accepted.
    pub fn interval(seconds: u8) -> Option<Self> {
        INTERVALS
            .contains(&seconds)
            .then_some(Self::Interval(seconds))
    }

    pub fn is_valid(self) -> bool {
        match self {
            Self::Interval(seconds) | Self::ImagesInterval(seconds) => INTERVALS.contains(&seconds),
            _ => true,
        }
    }

    /// The shortest spacing the capture source is asked for.
    pub fn frame_interval_us(self) -> Us {
        match self {
            Self::Normal | Self::ImagesNormal => 1_000_000 / NORMAL_FPS,
            Self::Interval(seconds) => i64::from(seconds) * 1_000_000,
            _ => 1_000_000 / SMART_PER_SECOND,
        }
    }

    /// Earliest spacing the sampler admits, including capture jitter.
    pub(super) fn minimum_spacing_us(self) -> Us {
        match self {
            Self::Normal | Self::ImagesNormal => 0,
            Self::Interval(_) => self.frame_interval_us() - INTERVAL_SLACK_US,
            _ => self.frame_interval_us() - SMART_SLACK_US,
        }
    }

    /// Interval and smart samples are stored as independent compressed
    /// images: every kept frame is a keyframe of the same H.264 stream type
    /// as normal video, so playback, rendering and export share one decoder
    /// path instead of a separate still-image format.
    pub fn stills(self) -> bool {
        !matches!(self, Self::Normal | Self::ImagesNormal)
    }

    /// Normal mode measures change on at most four frames a second; the
    /// other modes measure every frame they see.
    pub fn measure_us(self) -> Us {
        match self {
            Self::Normal | Self::ImagesNormal => 1_000_000 / SMART_PER_SECOND,
            _ => 0,
        }
    }

    /// How long a held smart candidate waits for a newer frame. A capture
    /// source sends no new complete frame while the picture is unchanged, so
    /// silence this long confirms the candidate.
    pub fn confirm_us(self) -> Us {
        2 * self.frame_interval_us()
    }
}

/// What the capture layer does with the frame it was given and the frame it
/// holds. Bits combine; held-frame bits apply before current-frame bits.
pub mod flag {
    /// Encode the held frame, then release it.
    pub const EMIT_HELD: u32 = 1;
    /// Release the held frame without encoding it.
    pub const DROP_HELD: u32 = 2;
    /// Encode the current frame.
    pub const ADOPT: u32 = 4;
    /// Keep the current frame as the held candidate.
    pub const HOLD: u32 = 8;
    /// Encode as a keyframe.
    pub const KEY: u32 = 16;
}

/// One kept frame: its time and change score (0–1) against the reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kept {
    pub pts: Us,
    pub change: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Decision {
    pub flags: u32,
    /// Kept frames in encode order (the held one first).
    pub kept: [Option<Kept>; 2],
}

impl Decision {
    fn keep(&mut self, bit: u32, kept: Kept) {
        self.flags |= bit;
        let slot = usize::from(self.kept[0].is_some());
        self.kept[slot] = Some(kept);
    }

    pub fn has(&self, bit: u32) -> bool {
        self.flags & bit != 0
    }
}

struct Held {
    pts: Us,
    thumb: Vec<u8>,
    change: f32,
}

/// Per-track sampling state. It compares with the last *kept* thumbnail,
/// never the previous check, so slow changes still add up.
pub struct Sampler {
    mode: Mode,
    reference: Option<Vec<u8>>,
    last_checked: Option<Us>,
    last_kept: Option<Us>,
    held: Option<Held>,
    /// Normal mode: force the next frame to be a keyframe.
    want_key: bool,
}

/// Largest tile difference as a 0–1 score.
fn score(means: &[f32]) -> f32 {
    means.iter().copied().fold(0.0, f32::max) / 255.0
}

/// WGC averages the masked image into 160×90 cells. A small label may
/// change just a few cells, too few to move a whole 10×10 tile. Look for
/// two strokes on one row, separated by at least one column (a narrow
/// blinking caret occupies at most two adjacent columns at 1080p).
fn has_detail(before: &[u8], after: &[u8]) -> bool {
    const ROW: usize = THUMB_W * 4;
    for (old, new) in before
        .as_chunks::<ROW>()
        .0
        .iter()
        .zip(after.as_chunks::<ROW>().0)
    {
        let mut recent = 0u16;
        for (a, b) in old.as_chunks::<4>().0.iter().zip(new.as_chunks::<4>().0) {
            recent <<= 1;
            let diff = u16::from(a[0].abs_diff(b[0]))
                + u16::from(a[1].abs_diff(b[1]))
                + u16::from(a[2].abs_diff(b[2]));
            if diff >= 3 * super::edit::SOFT as u16 {
                // Another changed cell 2–9 columns back, even across tile edges.
                if recent & 0x3fc != 0 {
                    return true;
                }
                recent |= 1;
            }
        }
    }
    false
}

pub(super) fn compare(mode: Mode, before: &[u8], after: &[u8]) -> (bool, f32) {
    let Some(means) = tile_means(before, after) else {
        return (true, 1.0);
    };
    let change = score(&means);
    if changed(&means) {
        return (true, change);
    }
    if cfg!(windows) && mode == Mode::Smart && change > 0.0 && has_detail(before, after) {
        // Retain the minimum scene score for a confirmed local edit. This
        // still passes through the normal held-frame confirmation below.
        return (true, change.max(super::edit::SOFT / 255.0));
    }
    (false, change)
}

impl Sampler {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode: mode.video().unwrap_or(Mode::Images),
            reference: None,
            last_checked: None,
            last_kept: None,
            held: None,
            want_key: true,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Asks for a keyframe on the next normal-mode frame (a new segment).
    pub fn want_key(&mut self) {
        self.want_key = true;
    }

    /// Decides for one admitted frame. A thumbnail of the wrong size is
    /// treated as a change, so a broken comparison never hides footage. In
    /// normal mode an empty thumbnail means the frame was not measured (see
    /// [`Mode::measure_us`]); it is kept with no change score.
    pub fn frame(&mut self, pts: Us, thumb: &[u8]) -> Decision {
        let mut decision = Decision::default();
        if self.mode == Mode::Images {
            return decision;
        }
        let spacing = self.mode.minimum_spacing_us();
        let base = match self.mode {
            Mode::Interval(_) => self.last_kept,
            _ => self.last_checked,
        };
        if base.is_some_and(|last| pts - last < spacing) {
            return decision;
        }
        self.last_checked = Some(pts);
        if self.mode == Mode::Normal && thumb.is_empty() && self.reference.is_some() {
            return self.keep_video(pts, 0.0, decision);
        }
        let Some(reference) = &self.reference else {
            // The first frame of a segment is always kept.
            return self.adopt(pts, thumb, 0.0, decision);
        };
        let (moved, change) = compare(self.mode, reference, thumb);
        match self.mode {
            Mode::Normal => {
                // Every frame is video; the reference marks change points.
                if moved {
                    self.reference = Some(thumb.to_vec());
                }
                self.keep_video(pts, change, decision)
            }
            Mode::Interval(_) => self.adopt(pts, thumb, change, decision),
            Mode::Images | Mode::ImagesInterval(_) | Mode::ImagesSmart | Mode::ImagesNormal => {
                decision
            }
            Mode::Smart => {
                if let Some(held) = self.held.take() {
                    if !moved {
                        // The change reverted by the next check: a flash.
                        decision.flags |= flag::DROP_HELD;
                        return decision;
                    }
                    // The change held: keep its first frame and compare the
                    // current frame with it.
                    decision.keep(
                        flag::EMIT_HELD | flag::KEY,
                        Kept {
                            pts: held.pts,
                            change: held.change,
                        },
                    );
                    self.last_kept = Some(held.pts);
                    let (moved, change) = compare(self.mode, &held.thumb, thumb);
                    self.reference = Some(held.thumb);
                    if !moved {
                        return decision;
                    }
                    self.hold(pts, thumb, change, decision)
                } else if moved {
                    self.hold(pts, thumb, change, decision)
                } else {
                    decision
                }
            }
        }
    }

    /// No newer frame came for [`Mode::confirm_us`]: the picture stayed, so a
    /// held candidate is kept.
    pub fn confirm(&mut self) -> Decision {
        self.flush()
    }

    /// Ends a segment (resize, gap or stop). The held frame is the last valid
    /// picture, so it is kept; the next frame starts afresh.
    pub fn boundary(&mut self) -> Decision {
        let decision = self.flush();
        self.reference = None;
        self.last_checked = None;
        self.last_kept = None;
        self.want_key = true;
        decision
    }

    fn flush(&mut self) -> Decision {
        let mut decision = Decision::default();
        if let Some(held) = self.held.take() {
            decision.keep(
                flag::EMIT_HELD | flag::KEY,
                Kept {
                    pts: held.pts,
                    change: held.change,
                },
            );
            self.last_kept = Some(held.pts);
            self.reference = Some(held.thumb);
        }
        decision
    }

    fn keep_video(&mut self, pts: Us, change: f32, mut decision: Decision) -> Decision {
        let key = std::mem::take(&mut self.want_key);
        decision.keep(
            flag::ADOPT | if key { flag::KEY } else { 0 },
            Kept { pts, change },
        );
        self.last_kept = Some(pts);
        decision
    }

    fn adopt(&mut self, pts: Us, thumb: &[u8], change: f32, mut decision: Decision) -> Decision {
        self.reference = Some(thumb.to_vec());
        self.last_kept = Some(pts);
        let key = self.mode.stills() || std::mem::take(&mut self.want_key);
        decision.keep(
            flag::ADOPT | if key { flag::KEY } else { 0 },
            Kept { pts, change },
        );
        decision
    }

    fn hold(&mut self, pts: Us, thumb: &[u8], change: f32, mut decision: Decision) -> Decision {
        decision.flags |= flag::HOLD;
        self.held = Some(Held {
            pts,
            thumb: thumb.to_vec(),
            change,
        });
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::clock::ms;

    fn solid(value: u8) -> Vec<u8> {
        vec![value; THUMB_LEN]
    }

    /// Paints a rectangle of thumbnail pixels.
    fn paint(thumb: &mut [u8], x: usize, y: usize, w: usize, h: usize, value: u8) {
        for row in y..y + h {
            for col in x..x + w {
                let at = (row * THUMB_W + col) * 4;
                thumb[at..at + 3].fill(value);
            }
        }
    }

    /// Feeds frames every `step` ms and counts kept frames, confirming
    /// holds the way the capture layer's timer would.
    fn run(mode: Mode, step: i64, frames: impl IntoIterator<Item = Vec<u8>>) -> Vec<Kept> {
        let mut sampler = Sampler::new(mode);
        let mut kept = Vec::new();
        let mut at = 0;
        for thumb in frames {
            let decision = sampler.frame(ms(at), &thumb);
            kept.extend(decision.kept.into_iter().flatten());
            at += step;
        }
        kept.extend(sampler.boundary().kept.into_iter().flatten());
        kept
    }

    #[test]
    fn modes_space_frames_and_accept_listed_intervals() {
        assert_eq!(Mode::Normal.frame_interval_us(), 33_333);
        assert_eq!(Mode::Smart.frame_interval_us(), 250_000);
        assert_eq!(Mode::interval(5), Some(Mode::Interval(5)));
        assert_eq!(Mode::interval(3), None);
        assert!(!Mode::Interval(4).is_valid());
        assert!(Mode::Smart.stills() && !Mode::Normal.stills());
    }

    #[test]
    fn static_ten_minutes_keeps_far_fewer_than_interval() {
        // Ten minutes of one unchanging picture, checked four times a second.
        let frames = || (0..10 * 60 * 4).map(|_| solid(90));
        let smart = run(Mode::Smart, 250, frames());
        let interval = run(Mode::Interval(2), 250, frames());
        assert_eq!(interval.len(), 300);
        assert_eq!(smart.len(), 1);
        assert!(smart.len() * 10 <= interval.len());
    }

    #[test]
    fn cursor_blink_is_below_the_change_threshold() {
        // A 2×20 px text cursor in a 1920×1080 window covers well under one
        // thumbnail pixel; it blinks every half second for a minute.
        let frames = (0..240).map(|i| {
            let mut thumb = solid(240);
            if (i / 2) % 2 == 0 {
                paint(&mut thumb, 80, 40, 1, 2, 160);
            }
            thumb
        });
        assert_eq!(run(Mode::Smart, 250, frames).len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn smart_keeps_a_small_windows_label_without_counting_a_flash() {
        // Two strokes from a 1080p clock after averaging masked 12×12 cells.
        // Even across a tile boundary the 10×10 tile means are below 1.
        let before = solid(220);
        let mut label = before.clone();
        paint(&mut label, 9, 1, 1, 1, 204);
        paint(&mut label, 14, 1, 1, 1, 208);
        assert!(!changed(&tile_means(&before, &label).unwrap()));
        let kept = run(
            Mode::Smart,
            250,
            [
                before.clone(),
                label.clone(),
                before.clone(),
                label.clone(),
                label.clone(),
                before.clone(),
                before.clone(),
            ],
        );
        let times: Vec<_> = kept.iter().map(|k| k.pts).collect();
        assert_eq!(times, [0, ms(750), ms(1_250)]);
        assert!(kept[1].change >= 8.0 / 255.0, "must start a new scene");
        let mut normal = Sampler::new(Mode::Normal);
        normal.frame(0, &before);
        assert!(normal.frame(ms(250), &label).kept[0].unwrap().change < 8.0 / 255.0);
    }

    #[cfg(windows)]
    #[test]
    fn windows_detail_ignores_alpha_and_a_narrow_caret() {
        let before = solid(180);
        let mut after = before.clone();
        for alpha in after.iter_mut().skip(3).step_by(4) {
            *alpha = 0;
        }
        paint(&mut after, 9, 3, 2, 2, 100);
        let kept = run(Mode::Smart, 250, [before, after.clone(), after]);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn a_one_check_flash_is_dropped() {
        let mut flash = solid(20);
        paint(&mut flash, 0, 0, 160, 90, 200);
        let frames = [solid(20), solid(20), flash, solid(20), solid(20)];
        let kept = run(Mode::Smart, 250, frames);
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn slow_gradient_adds_up_against_the_kept_picture() {
        // One level brighter per check: never a change from one check to the
        // next, but a change against the last kept picture.
        let frames = (0..120u8).map(solid);
        let kept = run(Mode::Smart, 250, frames);
        assert!(kept.len() >= 10, "{}", kept.len());
        assert!(kept.len() <= 16, "{}", kept.len());
    }

    #[test]
    fn one_small_stroke_is_kept_once() {
        let mut stroke = solid(250);
        // About 120×24 px of a 1080p window.
        paint(&mut stroke, 30, 30, 10, 2, 0);
        let frames = (0..40).map(|i| if i < 10 { solid(250) } else { stroke.clone() });
        let kept = run(Mode::Smart, 250, frames);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[1].pts, ms(2_500), "the stroke's first frame");
    }

    #[test]
    fn full_colour_change_is_one_sample() {
        let frames = (0..40).map(|i| if i < 20 { solid(10) } else { solid(200) });
        let kept = run(Mode::Smart, 250, frames);
        assert_eq!(kept.len(), 2);
        assert!(kept[1].change > 0.7);
    }

    #[test]
    fn a_to_b_to_a_keeps_the_middle() {
        let frames = (0..60).map(|i| {
            if (20..40).contains(&i) {
                solid(200)
            } else {
                solid(10)
            }
        });
        let kept: Vec<_> = run(Mode::Smart, 250, frames)
            .into_iter()
            .map(|k| k.pts)
            .collect();
        assert_eq!(kept, vec![0, ms(5_000), ms(10_000)]);
    }

    #[test]
    fn smart_never_exceeds_four_per_second() {
        // A frame every 50 ms for ten seconds, the picture always moving.
        let frames = (0..200).map(|i| solid((i * 7 % 256) as u8));
        let kept = run(Mode::Smart, 50, frames);
        let pts: Vec<_> = kept.iter().map(|k| k.pts).collect();
        assert!(pts.windows(2).all(|w| w[1] - w[0] >= ms(240)), "{pts:?}");
        assert!(
            kept.len() >= 30 && kept.len() <= 10 * 4 + 1,
            "{}",
            kept.len()
        );
    }

    #[test]
    fn confirm_keeps_a_held_change_when_frames_stop() {
        let mut sampler = Sampler::new(Mode::Smart);
        assert!(sampler.frame(0, &solid(0)).has(flag::ADOPT | flag::KEY));
        let hold = sampler.frame(ms(250), &solid(200));
        assert_eq!(hold.flags, flag::HOLD);
        let confirm = sampler.confirm();
        assert!(confirm.has(flag::EMIT_HELD) && confirm.has(flag::KEY));
        assert_eq!(confirm.kept[0].map(|k| k.pts), Some(ms(250)));
        // The confirmed picture is now the reference.
        assert_eq!(sampler.frame(ms(500), &solid(200)).flags, 0);
    }

    #[test]
    fn normal_keeps_every_frame_and_keys_only_segment_starts() {
        let mut sampler = Sampler::new(Mode::Normal);
        let first = sampler.frame(0, &solid(0));
        assert_eq!(first.flags, flag::ADOPT | flag::KEY);
        let next = sampler.frame(ms(33), &solid(0));
        assert_eq!(next.flags, flag::ADOPT);
        sampler.want_key();
        assert_eq!(
            sampler.frame(ms(66), &solid(0)).flags,
            flag::ADOPT | flag::KEY
        );
        sampler.boundary();
        assert_eq!(
            sampler.frame(ms(99), &solid(9)).flags,
            flag::ADOPT | flag::KEY
        );
        // Unmeasured frames are video too, and never move the reference.
        let unmeasured = sampler.frame(ms(132), &[]);
        assert_eq!(unmeasured.flags, flag::ADOPT);
        assert_eq!(unmeasured.kept[0].map(|k| k.change), Some(0.0));
        let measured = sampler.frame(ms(165), &solid(200));
        assert!(measured.kept[0].unwrap().change > 0.7);
    }

    #[test]
    fn interval_keeps_one_per_period_as_keyframes() {
        let kept = run(Mode::Interval(5), 250, (0..80).map(|_| solid(1)));
        let pts: Vec<_> = kept.iter().map(|k| k.pts).collect();
        assert_eq!(pts, vec![0, ms(5_000), ms(10_000), ms(15_000)]);
        let mut sampler = Sampler::new(Mode::Interval(1));
        assert!(sampler.frame(0, &solid(1)).has(flag::KEY));
        assert!(sampler.frame(ms(1_000), &solid(1)).has(flag::KEY));
    }

    #[test]
    fn a_wrong_sized_thumbnail_counts_as_a_change() {
        let mut sampler = Sampler::new(Mode::Smart);
        sampler.frame(0, &solid(0));
        assert_eq!(sampler.frame(ms(250), &[0; 4]).flags, flag::HOLD);
    }
}
