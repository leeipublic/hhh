//! Selection is independent of the video sampler. All times are run-axis
//! microseconds. An idle tick must come from a still-active native stream.
use super::{Mode, Us};
use crate::media::edit::{SOFT, THUMB_H, THUMB_W};
use crate::media::sampler::{THUMB_LEN, compare};

const CHECK: Us = 250_000;
const QUIET: Us = 3_000_000;
const OVERLAY: Us = 15_000_000;
const SPACING: Us = 30_000_000;
const CONTINUOUS: Us = 60_000_000;
const EDGE: usize = 768;

pub(super) struct Picture {
    pub pts: Us,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Picture {
    /// The caller has already masked these BGRA pixels. Never copy row
    /// padding or the fourth channel from a mapped native buffer.
    pub fn copy(pts: Us, bgra: &[u8], width: usize, height: usize, pitch: usize) -> Option<Self> {
        if width == 0
            || height == 0
            || width.max(height) > super::MAX_LONG as usize
            || pitch < width * 4
            || pitch.checked_mul(height)? > bgra.len()
        {
            return None;
        }
        let divisor = width.max(height).max(EDGE);
        let w = (width * EDGE / divisor).max(1);
        let h = (height * EDGE / divisor).max(1);
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            let row = (2 * y + 1) * height / (2 * h) * pitch;
            for x in 0..w {
                let i = row + (2 * x + 1) * width / (2 * w) * 4;
                rgba.extend_from_slice(&[bgra[i + 2], bgra[i + 1], bgra[i], 255]);
            }
        }
        Some(Self {
            pts,
            width: w as u32,
            height: h as u32,
            rgba,
        })
    }

    pub fn encode(self) -> Result<Vec<u8>, png::EncodingError> {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.rgba)?;
        writer.finish()?;
        Ok(png)
    }
}

/// A large, densely changed rectangle may be a transient dialog. Ignore
/// alpha, as in the tile comparison.
fn rectangle(before: &[u8], after: &[u8]) -> bool {
    let (mut left, mut right, mut top, mut bottom) = (THUMB_W, 0, THUMB_H, 0);
    let mut count = 0;
    for (i, (a, b)) in before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .enumerate()
    {
        let delta = u16::from(a[0].abs_diff(b[0]))
            + u16::from(a[1].abs_diff(b[1]))
            + u16::from(a[2].abs_diff(b[2]));
        if delta < 3 * SOFT as u16 {
            continue;
        }
        count += 1;
        let (x, y) = (i % THUMB_W, i / THUMB_W);
        left = left.min(x);
        right = right.max(x + 1);
        top = top.min(y);
        bottom = bottom.max(y + 1);
    }
    count * 20 >= THUMB_W * THUMB_H && count * 10 >= 9 * (right - left) * (bottom - top)
}

struct Candidate {
    opened: Us,
    pts: Us,
    overlay_until: Us,
    thumb: Vec<u8>,
    picture: Option<Picture>,
}

struct Submission {
    pts: Us,
    confirmed: Us,
    thumb: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Selector {
    checked: Option<Us>,
    unverified: bool,
    reference: Option<Vec<u8>>,
    candidate: Option<Candidate>,
    /// Handed to the PNG worker or awaiting the storage transaction.
    pending: Option<Submission>,
    last: Option<Us>,
}

impl Selector {
    pub fn reset(&mut self) {
        *self = Self {
            last: self.last,
            ..Self::default()
        };
    }

    /// Keep the edit clock intact across high-rate input, but never
    /// confirm an older picture unless a later measurement verifies it.
    pub fn unmeasured(&mut self) {
        self.unverified = true;
    }

    // WGC can deliver the last change inside the sampling interval and
    // never send another frame. After a full interval of silence, measure
    // that newer masked frame using its original observation time.
    #[cfg(windows)]
    pub fn allow_idle_sample(&mut self, pts: Us, now: Us) {
        if self.unverified
            && self.checked.is_some_and(|previous| pts > previous)
            && now.saturating_sub(pts) >= CHECK
        {
            self.checked = None;
        }
    }

    /// True requests a masked copy of precisely this frame. Unchanged
    /// frames never replace a candidate or move its observation time.
    pub fn observe(&mut self, pts: Us, thumb: &[u8]) -> bool {
        if thumb.len() != THUMB_LEN {
            self.reset();
            return false;
        }
        if let Some(last) = self.checked
            && pts.saturating_sub(last) < CHECK
        {
            if pts > last {
                self.unmeasured();
            }
            return false;
        }
        self.unverified = false;
        self.checked = Some(pts);
        let Some(reference) = &self.reference else {
            self.reference = Some(thumb.to_vec());
            return false;
        };
        // While compression or storage is busy, keep a single replacement
        // relative to the submitted picture. Even a return to the original
        // baseline can be the next scene. Commit alone advances the baseline.
        let reference = self.pending.as_ref().map_or(reference, |p| &p.thumb);
        if !compare(Mode::Smart, reference, thumb).0 {
            self.candidate = None;
            return false;
        }
        let (opened, mut overlay_until, previous) = match &self.candidate {
            Some(c) if !compare(Mode::Smart, &c.thumb, thumb).0 => return false,
            Some(c) => (c.opened, c.overlay_until, &c.thumb),
            None => (pts, 0, reference),
        };
        if rectangle(previous, thumb) {
            overlay_until = pts.saturating_add(OVERLAY);
        }
        self.candidate = Some(Candidate {
            opened,
            pts,
            overlay_until,
            thumb: thumb.to_vec(),
            picture: None,
        });
        true
    }

    pub fn attach(&mut self, picture: Picture) {
        if let Some(c) = &mut self.candidate
            && c.pts == picture.pts
        {
            c.picture = Some(picture);
        }
    }

    pub fn ready(&mut self, now: Us) -> Option<Picture> {
        if self.unverified {
            if self
                .checked
                .is_some_and(|last| now.saturating_sub(last) >= QUIET)
            {
                self.candidate = None;
            }
            return None;
        }
        let c = self.candidate.as_ref()?;
        if self.pending.is_some()
            || now < c.overlay_until
            || self
                .last
                .is_some_and(|last| now.saturating_sub(last) < SPACING)
            || (now.saturating_sub(c.pts) < QUIET && now.saturating_sub(c.opened) < CONTINUOUS)
        {
            return None;
        }
        let c = self.candidate.take()?;
        let picture = c.picture?;
        self.pending = Some(Submission {
            pts: c.pts,
            confirmed: now,
            thumb: c.thumb,
        });
        Some(picture)
    }

    pub fn in_flight(&self) -> bool {
        self.pending.is_some()
    }

    #[cfg(windows)]
    pub fn has_reference(&self) -> bool {
        self.reference.is_some()
    }

    pub fn waiting(&self) -> bool {
        self.candidate.is_some()
    }

    pub fn backlogged(&self) -> bool {
        self.pending.is_some() && self.candidate.is_some()
    }

    pub fn failed(&mut self) {
        self.pending = None;
        self.candidate = None;
    }

    pub fn pending(&self, pts: Us) -> bool {
        self.pending.as_ref().is_some_and(|p| p.pts == pts)
    }

    pub fn committed(&mut self, pts: Us) {
        if self.pending(pts)
            && let Some(submission) = self.pending.take()
        {
            self.last = Some(submission.confirmed);
            self.reference = Some(submission.thumb);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(frame: &mut [u8], x: usize, y: usize, w: usize, h: usize) {
        for row in y..y + h {
            let start = (row * THUMB_W + x) * 4;
            frame[start..start + w * 4].fill(0);
        }
    }

    fn observe(s: &mut Selector, pts: Us, frame: &[u8]) {
        if s.observe(pts, frame) {
            s.attach(Picture::copy(pts, frame, THUMB_W, THUMB_H, THUMB_W * 4).unwrap());
        }
    }

    #[cfg(windows)]
    #[test]
    fn idle_recheck_requires_a_newer_frame_and_a_quiet_interval() {
        let (mut s, frame) = baseline();
        let mut stroke = frame.clone();
        paint(&mut stroke, 0, 0, 10, 2);
        observe(&mut s, CHECK, &stroke);
        let pts = CHECK + 85_000;
        s.unmeasured();
        s.allow_idle_sample(CHECK, 3 * CHECK);
        s.allow_idle_sample(pts, pts + CHECK - 1);
        assert_eq!(s.checked, Some(CHECK));
        s.allow_idle_sample(pts, pts + CHECK);
        observe(&mut s, pts, &frame);
        assert!(s.ready(pts + QUIET).is_none());

        let (mut s, _) = baseline();
        s.unmeasured();
        s.allow_idle_sample(85_000, 85_000 + CHECK);
        observe(&mut s, 85_000, &stroke);
        assert_eq!(s.ready(85_000 + QUIET).unwrap().pts, 85_000);
    }

    fn baseline() -> (Selector, Vec<u8>) {
        let frame = vec![250; THUMB_LEN];
        let mut s = Selector::default();
        observe(&mut s, 0, &frame);
        (s, frame)
    }

    #[test]
    fn first_frame_static_flash_undo_and_invalid_input_leave_no_image() {
        for duration in [CHECK, 2_000_000] {
            let (mut s, frame) = baseline();
            assert!(s.ready(60_000_000).is_none());
            let mut stroke = frame.clone();
            paint(&mut stroke, 0, 0, 10, 2);
            observe(&mut s, CHECK, &stroke);
            observe(&mut s, CHECK + duration, &frame);
            assert!(s.ready(90_000_000).is_none());
            observe(&mut s, 3_000_000, &stroke);
            observe(&mut s, 3_000_000 + CHECK, &[0; 3]);
            observe(&mut s, 4_000_000, &stroke);
            assert!(s.ready(90_000_000).is_none());
        }
    }

    #[test]
    fn an_unmeasured_final_undo_cannot_be_confirmed_by_silence() {
        for native_skip in [false, true] {
            let (mut s, base) = baseline();
            let mut stroke = base.clone();
            paint(&mut stroke, 0, 0, 10, 2);
            observe(&mut s, CHECK, &stroke);
            if native_skip {
                s.unmeasured();
            } else {
                observe(&mut s, CHECK + 125_000, &base);
            }
            assert!(s.ready(CHECK + QUIET).is_none());
            assert!(!s.waiting());
            observe(&mut s, 4_000_000, &stroke);
            s.unmeasured();
            observe(&mut s, 4_000_000 + CHECK, &stroke);
            assert_eq!(s.ready(4_000_000 + QUIET).unwrap().pts, 4_000_000);
        }
    }

    #[test]
    fn confirm_after_quiet_keeps_observation_time_only_on_commit() {
        let (mut s, mut frame) = baseline();
        paint(&mut frame, 0, 0, 10, 2);
        observe(&mut s, CHECK - 1, &frame);
        assert!(s.candidate.is_none());
        observe(&mut s, CHECK, &frame);
        assert!(s.ready(CHECK + QUIET - 1).is_none());
        let picture = s.ready(CHECK + QUIET).unwrap();
        assert_eq!(picture.pts, CHECK);
        assert!(s.last.is_none());
        s.committed(CHECK + 1);
        assert!(s.pending(CHECK));
        s.committed(CHECK);
        assert_eq!(s.last, Some(CHECK + QUIET));
        observe(&mut s, CHECK + QUIET, &frame);
        assert!(s.ready(CHECK + SPACING).is_none());
    }

    #[test]
    fn short_dialog_is_discarded_long_dialog_and_dismissal_are_spaced() {
        let (mut s, frame) = baseline();
        let mut dialog = frame.clone();
        paint(&mut dialog, 30, 20, 50, 20);
        observe(&mut s, CHECK, &dialog);
        observe(&mut s, CHECK + 10_000_000, &frame);
        assert!(s.ready(CHECK + OVERLAY).is_none());
        let start = 20_000_000;
        observe(&mut s, start, &dialog);
        assert!(s.ready(start + OVERLAY - 1).is_none());
        assert_eq!(s.ready(start + OVERLAY).unwrap().pts, start);
        s.committed(start);
        let end = start + 24_000_000;
        observe(&mut s, end, &frame);
        assert!(s.ready(end + OVERLAY - 1).is_none());
        assert!(s.ready(end + OVERLAY).is_none());
        assert_eq!(s.ready(start + OVERLAY + SPACING).unwrap().pts, end);
    }

    #[test]
    fn waiting_replaces_candidate_and_a_gap_invalidates_both_windows_independently() {
        let (mut a, mut frame) = baseline();
        let (mut b, _) = baseline();
        paint(&mut frame, 0, 0, 10, 2);
        observe(&mut a, CHECK, &frame);
        observe(&mut b, CHECK, &frame);
        a.reset();
        assert!(a.ready(CHECK + QUIET).is_none());
        let first = b.ready(CHECK + QUIET).unwrap().pts;
        b.committed(first);
        paint(&mut frame, 10, 0, 10, 2);
        observe(&mut b, 4_000_000, &frame);
        paint(&mut frame, 20, 0, 10, 2);
        observe(&mut b, 5_000_000, &frame);
        assert!(b.ready(first + QUIET + SPACING - 1).is_none());
        assert_eq!(b.ready(first + QUIET + SPACING).unwrap().pts, 5_000_000);
    }

    #[test]
    fn delayed_commit_retains_only_latest_edit_and_failed_write_keeps_baseline() {
        let (mut s, base) = baseline();
        let mut frame = base.clone();
        paint(&mut frame, 0, 0, 10, 2);
        observe(&mut s, CHECK, &frame);
        let first = s.ready(CHECK + QUIET).unwrap();
        s.failed();
        assert!(!s.pending(first.pts));
        observe(&mut s, 4_000_000, &frame);
        let submitted = s.ready(7_000_000).unwrap();
        paint(&mut frame, 10, 0, 10, 2);
        observe(&mut s, 8_000_000, &frame);
        assert!(s.backlogged());
        observe(&mut s, 9_000_000, &base);
        assert!(s.ready(37_000_000).is_none());
        s.committed(submitted.pts);
        assert_eq!(s.ready(37_000_000).unwrap().pts, 9_000_000);
    }

    #[test]
    fn continuous_work_for_three_minutes_then_quiet_keeps_three_latest_candidates() {
        let (mut s, mut frame) = baseline();
        let mut selected = Vec::new();
        for tick in 1..=205 * 4 {
            if tick % 4 == 0 && tick <= 180 * 4 {
                let n = tick / 4 - 1;
                paint(&mut frame, (n % 16) * 10, (n / 16) * 2, 10, 2);
            }
            let now = tick as Us * CHECK;
            observe(&mut s, now, &frame);
            if let Some(picture) = s.ready(now) {
                s.committed(picture.pts);
                selected.push(picture.pts);
            }
        }
        assert_eq!(selected, [61_000_000, 122_000_000, 180_000_000]);
    }

    #[test]
    fn thin_line_below_tile_threshold_remains_a_known_limit_except_for_windows_detail() {
        let (mut s, mut frame) = baseline();
        paint(&mut frame, 0, 0, 10, 1);
        observe(&mut s, CHECK, &frame);
        assert_eq!(s.ready(CHECK + QUIET).is_some(), cfg!(windows));
    }

    #[test]
    fn picture_bounds_colour_order_and_padding() {
        let p = Picture::copy(0, &[1, 2, 3, 0, 91, 92, 93, 94], 1, 1, 8).unwrap();
        assert_eq!(p.rgba, [3, 2, 1, 255]);
        let p = Picture::copy(0, &vec![0; 1024 * 768 * 4], 768, 1024, 768 * 4).unwrap();
        assert_eq!((p.width, p.height), (576, 768));
        assert!(Picture::copy(0, &[0; 15], 2, 2, 8).is_none());
    }
}
