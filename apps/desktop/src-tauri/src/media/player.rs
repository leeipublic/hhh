//! The Rust side of the native player.
//!
//! Video never reaches the webview: a native surface (a panel opened only by
//! an explicit user command) shows the samples this side feeds it. A seek
//! flushes the surface and enqueues from the keyframe before the target,
//! with the earlier pictures decoded but not shown. Requests carry a rising
//! sequence number, so an answer to an older seek never moves the player.
//!
//! A player lives as long as its panel, longer than any one timeline in the
//! webview, so the numbers must rise for its whole life: the webview takes
//! them from one page-wide counter that starts at the clock in microseconds
//! (`sequence` in timeline.ts), which keeps rising when a timeline is opened
//! again or the page reloads.

use super::clock::{Span, Us};
use super::render::{EncodedSample, Run, SampleSource, TrackInfo, avcc_size};

/// A native video surface with its own clock.
pub trait Surface {
    /// The decoder setup of the samples enqueued from now on: the track's,
    /// with the `avcc`, width and height of the segment they come from.
    fn format(&mut self, track: &TrackInfo) -> Result<(), String>;
    fn flush(&mut self);
    fn enqueue(&mut self, sample: &EncodedSample, show: bool) -> Result<(), String>;
    /// Moves the clock to `at` and runs it at `rate` (0 paused, 1 playing).
    fn set_clock(&mut self, at: Us, rate: f32);
    /// The clock and its rate, which the panel's own keys may change, or
    /// `None` once the user closed the panel.
    fn clock(&self) -> Option<(Us, f32)>;
    fn ready(&self) -> bool;
}

/// What the player shows after a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Status {
    pub seq: u64,
    pub track: u64,
    pub at_us: Us,
    pub playing: bool,
}

/// Read on a seek, so the first second plays without waiting.
const PRELOAD: Us = 1_000_000;
/// Kept queued ahead of the clock while playing.
const AHEAD: Us = 2_000_000;

pub struct Player<S> {
    surface: S,
    seq: u64,
    track: Option<TrackInfo>,
    /// The `avcC` the surface decodes with now.
    format: Option<Vec<u8>>,
    /// Every sample before this instant is queued.
    fed: Us,
}

impl<S: Surface> Player<S> {
    pub fn new(surface: S) -> Self {
        Self {
            surface,
            seq: 0,
            track: None,
            format: None,
            fed: 0,
        }
    }

    pub fn surface(&self) -> &S {
        &self.surface
    }

    /// Whether `seq` is newer than every request answered so far.
    fn fresh(&mut self, seq: u64) -> bool {
        if seq <= self.seq {
            return false;
        }
        self.seq = seq;
        true
    }

    /// Enqueues the samples of `runs` that `show` keeps (`Some(shown)`),
    /// giving the surface each segment's setup before its first sample.
    fn enqueue(
        &mut self,
        info: &TrackInfo,
        runs: &[Run],
        show: impl Fn(&EncodedSample) -> Option<bool>,
    ) -> Result<(), String> {
        for run in runs {
            for sample in &run.samples {
                let Some(shown) = show(sample) else {
                    continue;
                };
                if self.format.as_deref() != Some(run.avcc.as_slice()) {
                    let (width, height) = avcc_size(&run.avcc).unwrap_or((info.width, info.height));
                    self.surface.format(&TrackInfo {
                        width,
                        height,
                        avcc: run.avcc.clone(),
                        ..info.clone()
                    })?;
                    self.format = Some(run.avcc.clone());
                }
                self.surface.enqueue(sample, shown)?;
            }
        }
        Ok(())
    }

    fn status(&self) -> Option<Status> {
        let track = self.track.as_ref()?;
        let (at_us, rate) = self.surface.clock()?;
        Some(Status {
            seq: self.seq,
            track: track.id,
            at_us,
            playing: rate > 0.0,
        })
    }

    /// Shows `track` at `at`. Returns `None` for a request older than one
    /// already answered.
    pub fn seek(
        &mut self,
        source: &dyn SampleSource,
        track: u64,
        at: Us,
        seq: u64,
    ) -> Result<Option<Status>, String> {
        if !self.fresh(seq) {
            return Ok(None);
        }
        let info = source
            .tracks()
            .into_iter()
            .find(|t| t.id == track)
            .ok_or("unknown track")?;
        let at = at.clamp(info.span.start, info.span.end - 1);
        let rate = self.surface.clock().map_or(0.0, |(_, rate)| rate);
        self.surface.flush();
        let span = Span {
            start: at,
            end: (at + PRELOAD).min(info.span.end),
        };
        let runs = source.runs(track, span)?;
        // The picture on screen at `at` is the last one that starts by then.
        let anchor = runs
            .iter()
            .flat_map(|run| &run.samples)
            .map(|s| s.pts_us)
            .take_while(|&pts| pts <= at)
            .last()
            .unwrap_or(at);
        self.enqueue(&info, &runs, |s| Some(s.pts_us >= anchor))?;
        self.fed = span.end;
        self.track = Some(info);
        self.surface.set_clock(at, rate);
        Ok(self.status())
    }

    /// Starts or pauses where the clock is.
    pub fn play(&mut self, playing: bool, seq: u64) -> Option<Status> {
        if !self.fresh(seq) || self.track.is_none() {
            return None;
        }
        let (at, _) = self.surface.clock()?;
        self.surface.set_clock(at, if playing { 1.0 } else { 0.0 });
        self.status()
    }

    /// Keeps samples queued ahead of a running clock and pauses at the end
    /// of the track. Called periodically while the panel is open.
    pub fn pump(&mut self, source: &dyn SampleSource) -> Result<Option<Status>, String> {
        let Some(info) = self.track.clone() else {
            return Ok(None);
        };
        let Some((at, rate)) = self.surface.clock() else {
            return Ok(None);
        };
        if rate > 0.0 && at >= info.span.end {
            self.surface.set_clock(info.span.end - 1, 0.0);
            return Ok(self.status());
        }
        while rate > 0.0
            && self.fed < info.span.end
            && self.fed - at < AHEAD
            && self.surface.ready()
        {
            let span = Span {
                start: self.fed,
                end: (self.fed + PRELOAD).min(info.span.end),
            };
            let runs = source.runs(info.id, span)?;
            self.enqueue(&info, &runs, |s| (s.pts_us >= span.start).then_some(true))?;
            self.fed = span.end;
        }
        Ok(self.status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        format: Vec<u64>,
        /// Formats and samples in the order the surface got them.
        log: Vec<String>,
        queue: Vec<(Us, bool)>,
        clock: (Us, f32),
        closed: bool,
    }

    impl Surface for Fake {
        fn format(&mut self, track: &TrackInfo) -> Result<(), String> {
            self.format.push(track.id);
            self.log.push(format!("format {:?}", track.avcc));
            Ok(())
        }
        fn flush(&mut self) {
            self.queue.clear();
            self.log.clear();
        }
        fn enqueue(&mut self, sample: &EncodedSample, show: bool) -> Result<(), String> {
            self.queue.push((sample.pts_us, show));
            self.log.push(format!("{}", sample.pts_us));
            Ok(())
        }
        fn set_clock(&mut self, at: Us, rate: f32) {
            self.clock = (at, rate);
        }
        fn clock(&self) -> Option<(Us, f32)> {
            (!self.closed).then_some(self.clock)
        }
        fn ready(&self) -> bool {
            true
        }
    }

    /// 10 s at 10 fps, a keyframe every second. With `resized`, the
    /// window was resized at 5 s: a new segment with another setup.
    #[derive(Default)]
    struct Source {
        reads: RefCell<Vec<Span>>,
        resized: bool,
    }

    impl SampleSource for Source {
        fn tracks(&self) -> Vec<TrackInfo> {
            vec![TrackInfo {
                id: 7,
                span: Span::new(0, 10_000_000).unwrap(),
                width: 64,
                height: 36,
                avcc: vec![1],
            }]
        }
        fn runs(&self, _track: u64, span: Span) -> Result<Vec<Run>, String> {
            self.reads.borrow_mut().push(span);
            let cut = if self.resized { 5_000_000 } else { 10_000_000 };
            let segments = [(0, cut, vec![1]), (cut, 10_000_000, vec![2])];
            Ok(segments
                .into_iter()
                .filter(|&(start, end, _)| start < span.end && span.start < end)
                .map(|(start, end, avcc)| {
                    let key = (span.start.max(start) / 1_000_000 * 1_000_000).max(start);
                    Run {
                        avcc,
                        samples: (key..span.end.min(end))
                            .step_by(100_000)
                            .map(|pts| EncodedSample {
                                pts_us: pts,
                                duration_us: 100_000,
                                key: pts % 1_000_000 == 0,
                                data: Vec::new(),
                            })
                            .collect(),
                    }
                })
                .collect())
        }
    }

    #[test]
    fn seek_enqueues_from_the_keyframe_and_hides_earlier_pictures() {
        let source = Source::default();
        let mut player = Player::new(Fake::default());
        let status = player.seek(&source, 7, 2_350_000, 1).unwrap().unwrap();
        assert_eq!(status.at_us, 2_350_000);
        assert!(!status.playing);
        let queue = &player.surface().queue;
        assert_eq!(queue.first(), Some(&(2_000_000, false)));
        // 2.3 s is on screen at 2.35 s; 2.0–2.2 s decode only.
        let shown: Vec<Us> = queue.iter().filter(|q| q.1).map(|q| q.0).collect();
        assert_eq!(shown.first(), Some(&2_300_000));
        assert_eq!(queue.iter().filter(|q| !q.1).count(), 3);
        assert_eq!(player.surface().format, [7]);
        // The same track is not set up twice.
        player.seek(&source, 7, 5_000_000, 2).unwrap();
        assert_eq!(player.surface().format, [7]);
    }

    #[test]
    fn each_segment_plays_with_its_own_setup() {
        let source = Source {
            resized: true,
            ..Source::default()
        };
        let mut player = Player::new(Fake::default());
        // The preload crosses the resize at 5 s.
        player.seek(&source, 7, 4_500_000, 1).unwrap();
        let log = &player.surface().log;
        let at = |entry: &str| log.iter().position(|l| l == entry).unwrap();
        assert_eq!(log[0], "format [1]");
        assert!(at("format [2]") == at("5000000") - 1, "{log:?}");
        assert_eq!(log.iter().filter(|l| l.starts_with("format")).count(), 2);
        // Seeking back reads only the first segment and sets it up again.
        player.seek(&source, 7, 1_000_000, 2).unwrap();
        assert_eq!(player.surface().log[0], "format [1]");
        // Playing on through the resize switches as the samples arrive.
        player.seek(&source, 7, 4_000_000, 3).unwrap();
        player.play(true, 4);
        player.pump(&source).unwrap();
        let log = &player.surface().log;
        assert!(
            log.iter().position(|l| l == "format [2]").unwrap()
                == log.iter().position(|l| l == "5000000").unwrap() - 1,
            "{log:?}"
        );
    }

    #[test]
    fn stale_requests_are_ignored() {
        let source = Source::default();
        let mut player = Player::new(Fake::default());
        player.seek(&source, 7, 4_000_000, 5).unwrap();
        assert_eq!(player.seek(&source, 7, 1_000_000, 4).unwrap(), None);
        assert_eq!(player.play(true, 5), None);
        assert_eq!(player.surface().clock, (4_000_000, 0.0));
        let status = player.play(true, 6).unwrap();
        assert!(status.playing);
        assert_eq!(status.seq, 6);
        // Out of range clamps into the track.
        let status = player.seek(&source, 7, 99_000_000, 7).unwrap().unwrap();
        assert_eq!(status.at_us, 9_999_999);
        assert!(status.playing, "a seek keeps playing");
        assert!(player.seek(&source, 8, 0, 8).is_err());
    }

    #[test]
    fn pump_tops_up_ahead_and_stops_at_the_end() {
        let source = Source::default();
        let mut player = Player::new(Fake::default());
        player.seek(&source, 7, 0, 1).unwrap();
        // Paused: nothing more is read.
        let reads = source.reads.borrow().len();
        player.pump(&source).unwrap();
        assert_eq!(source.reads.borrow().len(), reads);
        player.play(true, 2);
        player.pump(&source).unwrap();
        let queued: Vec<Us> = player.surface().queue.iter().map(|q| q.0).collect();
        assert!(queued.windows(2).all(|w| w[0] < w[1]), "no repeats");
        assert_eq!(queued.last(), Some(&1_900_000));
        player.surface.clock = (10_000_000, 1.0);
        let status = player.pump(&source).unwrap().unwrap();
        assert!(!status.playing);
        assert_eq!(status.at_us, 9_999_999);
        player.surface.closed = true;
        assert_eq!(player.pump(&source).unwrap(), None);
    }
}
