//! Work the media thread hands off: timelapse renders on one worker
//! thread, playback on another, and the store-backed sample sources both
//! read through. Each worker has its own read connection to the store, so
//! the writer never waits for them.

use super::clock::{Span, Us};
use super::commands::Layout;
use super::edit::{Aspect, Fit};
use super::render::{
    self, EncodedSample, Engine, Input, Output, Probe, Run, SampleSink, SampleSource, Settings,
    Throttle, TrackInfo, TrackInput,
};
use super::service::Msg;
use super::store::{self, JobState, Store};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::time::Instant;

type Result<T> = std::result::Result<T, &'static str>;

/// The render and check engines of this build.
#[derive(Clone, Copy)]
pub struct Renderer {
    pub engine: fn(&Output) -> std::result::Result<Box<dyn Engine>, String>,
    pub probe: fn() -> Box<dyn Probe>,
}

/// What a timelapse job was asked for. Sealed with the job, so a retry with
/// the same input and settings finds the same job.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BuildSettings {
    pub seconds: u32,
    pub layout: Layout,
    pub aspect: Aspect,
    /// Store track IDs to include; all of the session's when `None`.
    pub tracks: Option<Vec<i64>>,
    /// UTC ms ranges left out.
    pub excluded: Vec<(i64, i64)>,
    /// Ranges hidden in the rendered copy, without shortening it. Empty
    /// settings keep the exact identity of earlier jobs and team clips.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<(i64, i64)>,
    /// UTC ms instants kept.
    pub pins: Vec<i64>,
    /// The session axis origin: UTC ms of its earliest run.
    pub base_ms: i64,
    /// Short edge of the result in pixels; 1080 when `None`. A smaller
    /// result is a smaller file. Left out of the sealed settings when
    /// `None`, so earlier jobs keep their identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_edge: Option<u32>,
}

impl BuildSettings {
    pub fn plan_settings(&self) -> Settings {
        let layout = match self.layout {
            Layout::Single => render::Layout::PerWindow,
            Layout::Split => render::Layout::Split,
            Layout::Active => render::Layout::Active,
        };
        let mut settings = Settings::new(i64::from(self.seconds) * 1_000_000, layout);
        settings.aspect = self.aspect;
        settings.fit = Fit::Letterbox;
        if let Some(edge) = self.short_edge {
            settings.short_edge = edge.clamp(SHORT_EDGES.0, SHORT_EDGES.1);
        }
        settings
    }
}

/// The smallest and largest short edge a result may ask for.
pub const SHORT_EDGES: (u32, u32) = (144, 2160);

/// Planning input on the session axis, with each track's offset from its
/// own run's axis.
pub struct Planned {
    pub input: Input,
    pub offsets: Vec<(u64, Us)>,
}

/// Change scores from here up start a new scene (8 of 255 in one tile).
const SCENE: f32 = 8.0 / 255.0;

/// Builds the plan input from the store: footage, gaps, the change index
/// and confirmed saves, all moved onto the session axis.
pub fn input(
    store: &Store,
    session: &str,
    settings: &BuildSettings,
    revision: u64,
) -> Result<Planned> {
    let origins: std::collections::HashMap<i64, i64> = store
        .runs_for(session)?
        .into_iter()
        .map(|r| (r.id, r.detail.origin_utc_ms))
        .collect();
    let offset_of = |run: i64| {
        (origins.get(&run).copied().unwrap_or(settings.base_ms) - settings.base_ms) * 1_000
    };
    let mut tracks = Vec::new();
    let mut offsets = Vec::new();
    for info in store.tracks_for_work(session)? {
        if settings
            .tracks
            .as_ref()
            .is_some_and(|t| !t.contains(&info.id))
        {
            continue;
        }
        let offset = offset_of(info.run);
        let whole = Span {
            start: info.start_us,
            end: Us::MAX,
        };
        let segments = store.segments_in(info.id, whole)?;
        let Some(end) = info.end_us.or_else(|| segments.last().map(|s| s.span.end)) else {
            continue;
        };
        let Some(span) = Span::new(info.start_us, end) else {
            continue;
        };
        let index = store.index_for(info.id)?;
        let (width, height) = index
            .iter()
            .rev()
            .find(|i| i.width > 0)
            .map_or((1920, 1080), |i| (i.width, i.height));
        let mut marks = Vec::new();
        let mut scene = 0u64;
        for segment in &index {
            for (n, &(at, change)) in segment.changes.iter().enumerate() {
                if n == 0 || change >= SCENE {
                    scene += 1;
                }
                marks.push(super::edit::Mark {
                    at: at + offset,
                    change: f64::from(change),
                    scene,
                });
            }
        }
        let shift = |s: Span| Span {
            start: s.start + offset,
            end: s.end + offset,
        };
        // Footage the index does not cover (a segment lost on recovery)
        // is a hole like any gap.
        let mut holes: Vec<Span> = store
            .gaps_for_track(info.id)?
            .iter()
            .map(|g| shift(g.span))
            .collect();
        let mut cursor = span.start;
        for segment in &segments {
            if let Some(hole) = Span::new(cursor, segment.span.start) {
                holes.push(shift(hole));
            }
            cursor = cursor.max(segment.span.end);
        }
        if let Some(hole) = Span::new(cursor, span.end) {
            holes.push(shift(hole));
        }
        offsets.push((info.id as u64, offset));
        tracks.push(TrackInput {
            id: info.id as u64,
            span: shift(span),
            width,
            height,
            holes,
            marks,
        });
    }
    let axis = |ms: i64| (ms - settings.base_ms) * 1_000;
    let saves = store
        .markers_for(session)?
        .into_iter()
        .filter_map(|m| Some(m.observed_us? + offset_of(m.run?)))
        .collect();
    Ok(Planned {
        input: Input {
            revision,
            tracks,
            excluded: settings
                .excluded
                .iter()
                .filter_map(|&(a, b)| Span::new(axis(a), axis(b)))
                .collect(),
            pins: settings.pins.iter().map(|&p| axis(p)).collect(),
            saves,
            focus: None,
        },
        offsets,
    })
}

// ---- sample sources over the store ----

/// Window footage on the session axis.
pub struct TrackSource {
    store: Store,
    offsets: Vec<(u64, Us)>,
    infos: Vec<TrackInfo>,
}

impl TrackSource {
    pub fn new(store: Store, offsets: Vec<(u64, Us)>) -> std::result::Result<Self, String> {
        let mut infos = Vec::new();
        for &(id, offset) in &offsets {
            let track = id as i64;
            let whole = Span {
                start: Us::MIN / 2,
                end: Us::MAX,
            };
            let segments = store.segments_in(track, whole).map_err(String::from)?;
            let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
                continue;
            };
            let head = Span {
                start: first.span.start,
                end: first.span.start + 1,
            };
            let format = store
                .read_samples(first.id, head)
                .map_err(String::from)?
                .format;
            let (width, height) = store
                .index_for(track)
                .map_err(String::from)?
                .iter()
                .rev()
                .find(|i| i.width > 0)
                .map_or((0, 0), |i| (i.width, i.height));
            infos.push(TrackInfo {
                id,
                span: Span {
                    start: first.span.start + offset,
                    end: last.span.end + offset,
                },
                width,
                height,
                avcc: format,
            });
        }
        Ok(Self {
            store,
            offsets,
            infos,
        })
    }
}

impl SampleSource for TrackSource {
    fn tracks(&self) -> Vec<TrackInfo> {
        self.infos.clone()
    }

    /// One run per stored segment, so a window resized mid-recording keeps
    /// each segment's own decoder setup.
    fn runs(&self, track: u64, span: Span) -> std::result::Result<Vec<Run>, String> {
        let offset = self
            .offsets
            .iter()
            .find(|(id, _)| *id == track)
            .map(|(_, o)| *o)
            .ok_or("unknown track")?;
        let local = Span {
            start: span.start - offset,
            end: span.end - offset,
        };
        let mut out = Vec::new();
        for segment in self
            .store
            .segments_in(track as i64, local)
            .map_err(String::from)?
        {
            let Some(range) = segment.span.intersect(&local) else {
                continue;
            };
            let read = self
                .store
                .read_samples(segment.id, range)
                .map_err(String::from)?;
            let samples = read
                .samples
                .into_iter()
                .map(|mut sample| {
                    sample.pts_us += offset;
                    sample
                })
                .collect();
            out.push(Run {
                avcc: read.format,
                samples,
            });
        }
        Ok(out)
    }
}

/// The ID a stored result goes by as a [`SampleSource`] track.
pub const RESULT: u64 = 0;
const MAGIC: &[u8; 8] = b"hhhrslt1";
const FOOTER: usize = 32;
const ENTRY: usize = 29;

/// Where a result's bytes go as they are laid out.
pub trait ResultWrite {
    fn write(&mut self, bytes: &[u8]) -> Result<()>;
}

impl ResultWrite for Vec<u8> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}

impl ResultWrite for store::OutputWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        store::OutputWriter::write(self, bytes)
    }
}

/// A rendered result's encoded samples, laid out as data, then a sample
/// index, the decoder setup and a fixed footer, so a reader finds any
/// sample with two small reads. Samples go out as they come; only the
/// index is held. Nothing more is written once `cancel` is set.
pub struct ResultSink<W> {
    out: W,
    index: Vec<u8>,
    len: u64,
    count: u32,
    done: bool,
    cancel: Arc<AtomicBool>,
    /// The writer's own error, such as `limit` while reserving a chunk.
    failed: Option<&'static str>,
}

impl<W: ResultWrite> ResultSink<W> {
    pub fn new(out: W, cancel: Arc<AtomicBool>) -> Self {
        Self {
            out,
            index: Vec::new(),
            len: 0,
            count: 0,
            done: false,
            cancel,
            failed: None,
        }
    }

    /// Why the render stopped, as the editor names it: a store failure
    /// while writing, else the encoder.
    pub fn reason(&self) -> &'static str {
        self.failed.map(storage).unwrap_or("encoder")
    }

    /// The writer, once the result is complete.
    pub fn into_inner(self) -> Option<W> {
        self.done.then_some(self.out)
    }

    fn write(&mut self, bytes: &[u8]) -> std::result::Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
        if let Err(err) = self.out.write(bytes) {
            self.failed = Some(err);
            return Err(err.into());
        }
        self.len += bytes.len() as u64;
        Ok(())
    }
}

impl<W: ResultWrite> SampleSink for ResultSink<W> {
    fn put(&mut self, sample: EncodedSample) -> std::result::Result<(), String> {
        let len = u32::try_from(sample.data.len()).map_err(|_| "sample too large")?;
        self.index.extend_from_slice(&sample.pts_us.to_le_bytes());
        self.index
            .extend_from_slice(&sample.duration_us.to_le_bytes());
        self.index.push(u8::from(sample.key));
        self.index.extend_from_slice(&self.len.to_le_bytes());
        self.index.extend_from_slice(&len.to_le_bytes());
        self.write(&sample.data)?;
        self.count += 1;
        Ok(())
    }

    fn finish(&mut self, avcc: &[u8], width: u32, height: u32) -> std::result::Result<(), String> {
        let index_at = self.len;
        let index = std::mem::take(&mut self.index);
        self.write(&index)?;
        self.write(avcc)?;
        let mut footer = Vec::with_capacity(FOOTER);
        footer.extend_from_slice(&index_at.to_le_bytes());
        footer.extend_from_slice(&self.count.to_le_bytes());
        footer.extend_from_slice(&(avcc.len() as u32).to_le_bytes());
        footer.extend_from_slice(&width.to_le_bytes());
        footer.extend_from_slice(&height.to_le_bytes());
        footer.extend_from_slice(MAGIC);
        self.write(&footer)?;
        self.done = true;
        Ok(())
    }

    fn abort(&mut self) {
        self.index = Vec::new();
        self.done = false;
    }
}

struct Entry {
    pts: Us,
    duration: Us,
    key: bool,
    offset: u64,
    len: u32,
}

enum Backing {
    /// Written and durable, not committed yet: read back to verify it.
    /// Reads fail once the job is cancelled, so a deletion or exit stops
    /// the check and the dropped result removes its file.
    Pending(Box<Store>, store::FinishedOutput, Arc<AtomicBool>),
    Stored(Box<Store>, i64),
}

/// A rendered result read back from the store, before or after it is
/// committed.
pub struct ResultSource {
    backing: Backing,
    entries: Vec<Entry>,
    info: TrackInfo,
}

fn le<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    bytes[at..at + N].try_into().unwrap_or([0; N])
}

impl ResultSource {
    pub fn pending(
        store: Store,
        finished: store::FinishedOutput,
        cancel: Arc<AtomicBool>,
    ) -> std::result::Result<Self, String> {
        Self::parse(Backing::Pending(Box::new(store), finished, cancel))
    }

    pub fn stored(store: Store, output: i64) -> std::result::Result<Self, String> {
        Self::parse(Backing::Stored(Box::new(store), output))
    }

    /// The checked result, for the media thread to commit.
    pub fn into_finished(self) -> Option<store::FinishedOutput> {
        match self.backing {
            Backing::Pending(_, finished, _) => Some(finished),
            Backing::Stored(..) => None,
        }
    }

    fn read(backing: &Backing, offset: u64, len: u64) -> std::result::Result<Vec<u8>, String> {
        match backing {
            Backing::Pending(_, _, cancel) if cancel.load(Ordering::Acquire) => {
                Err("cancelled".into())
            }
            Backing::Pending(store, finished, _) => store
                .read_finished(finished, offset, len)
                .map_err(String::from),
            Backing::Stored(store, output) => store
                .read_output(*output, offset, len)
                .map_err(String::from),
        }
    }

    fn parse(backing: Backing) -> std::result::Result<Self, String> {
        let total = match &backing {
            Backing::Pending(_, finished, _) => finished.data_len(),
            Backing::Stored(store, output) => store.output_len(*output).map_err(String::from)?,
        };
        if total < FOOTER as u64 {
            return Err("damaged".into());
        }
        let footer = Self::read(&backing, total - FOOTER as u64, FOOTER as u64)?;
        if &footer[24..32] != MAGIC {
            return Err("damaged".into());
        }
        let index_at = u64::from_le_bytes(le(&footer, 0));
        let count = u32::from_le_bytes(le(&footer, 8)) as u64;
        let avcc_len = u32::from_le_bytes(le(&footer, 12)) as u64;
        let width = u32::from_le_bytes(le(&footer, 16));
        let height = u32::from_le_bytes(le(&footer, 20));
        let index_len = count * ENTRY as u64;
        if index_at + index_len + avcc_len + FOOTER as u64 != total {
            return Err("damaged".into());
        }
        let raw = Self::read(&backing, index_at, index_len + avcc_len)?;
        let mut entries = Vec::with_capacity(count as usize);
        for n in 0..count as usize {
            let at = n * ENTRY;
            let entry = Entry {
                pts: i64::from_le_bytes(le(&raw, at)),
                duration: i64::from_le_bytes(le(&raw, at + 8)),
                key: raw[at + 16] != 0,
                offset: u64::from_le_bytes(le(&raw, at + 17)),
                len: u32::from_le_bytes(le(&raw, at + 25)),
            };
            if entry.offset + u64::from(entry.len) > index_at {
                return Err("damaged".into());
            }
            entries.push(entry);
        }
        let avcc = raw[index_len as usize..].to_vec();
        let end = entries.last().map_or(1, |e| e.pts + e.duration.max(1));
        Ok(Self {
            backing,
            entries,
            info: TrackInfo {
                id: RESULT,
                span: Span {
                    start: 0,
                    end: end.max(1),
                },
                width,
                height,
                avcc,
            },
        })
    }
}

impl SampleSource for ResultSource {
    fn tracks(&self) -> Vec<TrackInfo> {
        vec![self.info.clone()]
    }

    fn runs(&self, track: u64, span: Span) -> std::result::Result<Vec<Run>, String> {
        if track != RESULT {
            return Err("unknown track".into());
        }
        let upto = self.entries.partition_point(|e| e.pts <= span.start);
        let start = self.entries[..upto]
            .iter()
            .rposition(|e| e.key)
            .unwrap_or(0);
        let end = self.entries.partition_point(|e| e.pts < span.end);
        let picked = &self.entries[start.min(end)..end];
        let (Some(a), Some(b)) = (picked.first(), picked.last()) else {
            return Ok(Vec::new());
        };
        let bytes = Self::read(
            &self.backing,
            a.offset,
            b.offset + u64::from(b.len) - a.offset,
        )?;
        let samples = picked
            .iter()
            .map(|e| {
                let at = (e.offset - a.offset) as usize;
                EncodedSample {
                    pts_us: e.pts,
                    duration_us: e.duration,
                    key: e.key,
                    data: bytes[at..at + e.len as usize].to_vec(),
                }
            })
            .collect();
        // A rendered result never changes its decoder setup.
        Ok(vec![Run {
            avcc: self.info.avcc.clone(),
            samples,
        }])
    }
}

// ---- the render worker ----

pub struct Task {
    pub project: String,
    pub job: i64,
    pub settings: BuildSettings,
    pub input: Planned,
    pub reader: Store,
    pub cancel: Arc<AtomicBool>,
    /// Which queueing of the job this is; its notes carry it back.
    pub task: u64,
}

pub enum NoteKind {
    State(JobState, u16),
    Planned {
        spans: Vec<store::EditSpan>,
    },
    /// The checked result, written by the worker; the media thread only
    /// commits it, and dropping it removes it.
    Done {
        output: store::FinishedOutput,
        spans: Vec<store::EditSpan>,
        revision: u64,
    },
    Failed(&'static str),
}

pub struct Note {
    pub project: String,
    pub job: i64,
    pub job_work: String,
    /// The [`Task::task`] that sent it.
    pub task: u64,
    pub kind: NoteKind,
}

/// One render at a time, off the tracking and media threads.
pub struct Worker(SyncSender<Task>);

impl Worker {
    pub fn launch(tx: SyncSender<Msg>, renderer: Option<Renderer>) -> Result<Self> {
        let (send, receive) = mpsc::sync_channel::<Task>(16);
        std::thread::Builder::new()
            .name("hhh-media-render".into())
            .spawn(move || {
                for task in receive {
                    run(task, &tx, renderer);
                }
            })
            .map_err(|_| "worker")?;
        Ok(Self(send))
    }

    pub fn send(&self, task: Task) -> Result<()> {
        self.0.try_send(task).map_err(|_| "busy")
    }
}

/// The edit spans of a planned output, as the store keeps them.
pub fn stored_spans(output: &Output) -> Vec<store::EditSpan> {
    output
        .spans
        .iter()
        .map(|s| {
            let frames = i64::from(s.out_end - s.out_start);
            store::EditSpan {
                output_start: s.out_start,
                output_end: s.out_end,
                lane: s.cell as u32,
                track: s.track as i64,
                segment: None,
                source: Span {
                    start: s.source,
                    end: s.source + (s.step * frames).max(1),
                },
            }
        })
        .collect()
}

fn run(task: Task, tx: &SyncSender<Msg>, renderer: Option<Renderer>) {
    let work = task.input.input.revision;
    let session = task
        .reader
        .job(task.job)
        .ok()
        .flatten()
        .map(|j| j.work)
        .unwrap_or_default();
    let note = |kind: NoteKind| {
        Msg::Render(Note {
            project: task.project.clone(),
            job: task.job,
            job_work: session.clone(),
            task: task.task,
            kind,
        })
    };
    let _ = tx.try_send(note(NoteKind::State(JobState::Planning, 0)));
    let settings = task.settings.plan_settings();
    let plan = match render::plan(&task.input.input, &settings) {
        Ok(plan) => plan,
        Err(_) => {
            let _ = tx.send(note(NoteKind::Failed("no_scenes")));
            return;
        }
    };
    let Some((_, mut output)) = plan.outputs.into_iter().next() else {
        let _ = tx.send(note(NoteKind::Failed("no_scenes")));
        return;
    };
    let axis = |ms: i64| {
        ms.saturating_sub(task.settings.base_ms)
            .saturating_mul(1000)
    };
    for &(a, b) in &task.settings.hidden {
        let Some(range) = Span::new(axis(a), axis(b)) else {
            let _ = tx.send(note(NoteKind::Failed("invalid")));
            return;
        };
        output.hidden.push(range);
    }
    let spans = stored_spans(&output);
    let _ = tx.send(note(NoteKind::Planned {
        spans: spans.clone(),
    }));
    let Some(renderer) = renderer else {
        // Planned only: this build has no render engine.
        let _ = tx.send(note(NoteKind::Failed("unsupported")));
        return;
    };
    let result = (|| {
        // The result is sealed into the store as it is encoded, on a
        // connection of its own.
        let out = task.reader.reader().map_err(|_| "storage")?;
        let source = TrackSource::new(task.reader, task.input.offsets).map_err(|_| "damaged")?;
        let mut engine = (renderer.engine)(&output).map_err(|_| "encoder")?;
        let finished = {
            let writer = out.output_writer(task.job).map_err(storage)?;
            let mut sink = ResultSink::new(writer, task.cancel.clone());
            let mut throttle = Throttle::default();
            let mut progress = |done: u32, total: u32| {
                if throttle.pass(Instant::now(), false) {
                    let permille = (u64::from(done) * 1000 / u64::from(total.max(1))) as u16;
                    let _ = tx.try_send(note(NoteKind::State(JobState::Rendering, permille)));
                }
            };
            render::render(
                &source,
                &output,
                engine.as_mut(),
                &mut sink,
                &task.cancel,
                &mut progress,
            )
            .map_err(|e| match e {
                render::RenderError::Cancelled => "cancelled",
                render::RenderError::Failed(_) => sink.reason(),
            })?;
            let writer = sink.into_inner().ok_or("encoder")?;
            // A deletion or exit during the render leaves nothing sealed.
            if task.cancel.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            writer.finish().map_err(storage)?
        };
        let _ = tx.try_send(note(NoteKind::State(JobState::Verifying, 1000)));
        let result =
            ResultSource::pending(out, finished, task.cancel.clone()).map_err(|_| "encoder")?;
        let mut probe = (renderer.probe)();
        let verified = render::verify(&result, RESULT, &output, probe.as_mut());
        // Checked again here: the dropped result removes its file now, not
        // when the media thread gets to the note.
        if task.cancel.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        verified.map_err(|_| "encoder")?;
        result.into_finished().ok_or("encoder")
    })();
    let _ = tx.send(note(match result {
        Ok(output) => NoteKind::Done {
            output,
            spans,
            revision: work,
        },
        Err(reason) => NoteKind::Failed(reason),
    }));
}

/// A store failure while writing a result, as the editor names it.
fn storage(err: &'static str) -> &'static str {
    match err {
        "limit" | "disk" => "space",
        "job" | "stale" => "stale",
        _ => "storage",
    }
}

// ---- playback ----

/// What the player shows.
pub enum Shown {
    Track(i64),
    Result(i64),
}

/// A player target with what is needed to convert times.
pub enum Resolved {
    Track {
        id: i64,
        origin_ms: i64,
    },
    Result {
        output: i64,
        spans: Vec<store::EditSpan>,
        base_ms: i64,
    },
}

pub fn resolve(store: &Store, shown: &Shown) -> Result<Resolved> {
    match *shown {
        Shown::Track(id) => {
            let run = store.track_run(id)?.ok_or("unknown")?;
            Ok(Resolved::Track {
                id,
                origin_ms: run.detail.origin_utc_ms,
            })
        }
        Shown::Result(job) => {
            let info = store.job(job)?.ok_or("unknown")?;
            if info.state != JobState::Ready {
                return Err("unknown");
            }
            let settings: BuildSettings =
                serde_json::from_slice(&info.settings).map_err(|_| "damaged")?;
            Ok(Resolved::Result {
                output: info.output.ok_or("unknown")?,
                spans: store.spans(job)?,
                base_ms: settings.base_ms,
            })
        }
    }
}

pub struct PlayerRequest {
    pub track: Option<String>,
    pub render: Option<String>,
    pub at: i64,
    pub seq: u64,
    pub parent: usize,
}

pub struct Played {
    pub at: i64,
    pub playing: bool,
    pub seq: u64,
}

pub struct Control {
    pub owner: u64,
    pub seq: u64,
    pub playing: Option<bool>,
    pub bounds: Option<[f64; 8]>,
    pub close: bool,
}

enum PlayerMsg {
    Seek(Box<(Store, Resolved, PlayerRequest)>),
    Control(Control),
}

type Reply = mpsc::Sender<Result<Played>>;

/// Only a seek opens a reader. Layout and clock updates reuse it.
pub struct PlayerLink(SyncSender<(PlayerMsg, Reply)>);

impl PlayerLink {
    #[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
    pub fn launch() -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::Builder::new()
            .name("hhh-media-player".into())
            .spawn(move || native_player(rx))
            .map_err(|_| "worker")?;
        Ok(Self(tx))
    }

    #[cfg(not(all(any(windows, target_os = "macos"), feature = "screen-recording")))]
    pub fn launch() -> Result<Self> {
        Err("unsupported")
    }

    fn send(&self, message: PlayerMsg) -> Result<mpsc::Receiver<Result<Played>>> {
        let (tx, rx) = mpsc::channel();
        self.0.try_send((message, tx)).map_err(|_| "busy")?;
        Ok(rx)
    }
    pub fn seek(
        &self,
        store: Store,
        resolved: Resolved,
        request: PlayerRequest,
    ) -> Result<mpsc::Receiver<Result<Played>>> {
        self.send(PlayerMsg::Seek(Box::new((store, resolved, request))))
    }
    pub fn control(&self, control: Control) -> Result<mpsc::Receiver<Result<Played>>> {
        self.send(PlayerMsg::Control(control))
    }
}

/// Converts between UTC ms and a target's own axis.
fn to_axis(resolved: &Resolved, at_ms: i64) -> Us {
    match resolved {
        Resolved::Track { origin_ms, .. } => (at_ms - origin_ms) * 1_000,
        Resolved::Result { spans, base_ms, .. } => {
            let source = (at_ms - base_ms) * 1_000;
            let frame = spans
                .iter()
                .filter(|s| s.source.start <= source)
                .map(|s| {
                    let n = i64::from(s.output_end - s.output_start).max(1);
                    let k = ((source - s.source.start) * n / s.source.len().max(1)).min(n - 1);
                    s.output_start + k as u32
                })
                .max()
                .unwrap_or(0);
            render::frame_pts(frame, render::FPS)
        }
    }
}

fn from_axis(resolved: &Resolved, us: Us) -> i64 {
    match resolved {
        Resolved::Track { origin_ms, .. } => origin_ms + us.div_euclid(1_000),
        Resolved::Result { spans, base_ms, .. } => {
            let frame = render::frame_at(us, render::FPS);
            spans
                .iter()
                .find(|s| s.output_start <= frame && frame < s.output_end)
                .map_or(*base_ms, |s| {
                    let n = i64::from(s.output_end - s.output_start).max(1);
                    let at =
                        s.source.start + s.source.len() * i64::from(frame - s.output_start) / n;
                    base_ms + at.div_euclid(1_000)
                })
        }
    }
}

#[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
fn native_player(rx: mpsc::Receiver<(PlayerMsg, Reply)>) {
    use super::native_render::NativeSurface;
    use super::player::Player;
    let mut player: Option<Player<NativeSurface>> = None;
    let mut current: Option<(Box<dyn SampleSource>, Resolved)> = None;
    // Only the seek which owns this surface can move or close it. Late
    // cleanup of an old session must never hide a newer selection.
    let mut owner = 0;
    let mut last_control = 0;
    loop {
        // A closed or paused viewer has no work until the next command.
        let message = if player
            .as_ref()
            .and_then(Player::status)
            .is_some_and(|s| s.playing)
        {
            rx.recv_timeout(std::time::Duration::from_millis(80))
        } else {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        match message {
            Ok((PlayerMsg::Seek(data), reply)) => {
                let (store, resolved, request) = *data;
                if request.seq <= owner {
                    let _ = reply.send(Err("stale"));
                    continue;
                }
                owner = request.seq;
                last_control = owner;
                current = None;
                player = None;
                let answer = (|| {
                    let (source, track): (Box<dyn SampleSource>, u64) = match &resolved {
                        Resolved::Track { id, .. } => (
                            Box::new(
                                TrackSource::new(store, vec![(*id as u64, 0)])
                                    .map_err(|_| "damaged")?,
                            ),
                            *id as u64,
                        ),
                        Resolved::Result { output, .. } => (
                            Box::new(ResultSource::stored(store, *output).map_err(|_| "damaged")?),
                            RESULT,
                        ),
                    };
                    // Created hidden until the requesting view accepts the answer.
                    let mut p =
                        Player::new(NativeSurface::open(request.parent).map_err(|_| "player")?);
                    let status = p
                        .seek(
                            source.as_ref(),
                            track,
                            to_axis(&resolved, request.at),
                            owner,
                        )
                        .map_err(|_| "player")?
                        .ok_or("stale")?;
                    let at = from_axis(&resolved, status.at_us);
                    current = Some((source, resolved));
                    player = Some(p);
                    Ok(Played {
                        at,
                        playing: false,
                        seq: owner,
                    })
                })();
                if reply.send(answer).is_err() {
                    player = None;
                    current = None;
                }
            }
            Ok((PlayerMsg::Control(c), reply)) => {
                let answer = (|| {
                    if c.owner != owner || c.seq <= last_control {
                        return Err("stale");
                    }
                    last_control = c.seq;
                    if c.close {
                        player = None;
                        current = None;
                        return Ok(Played {
                            at: 0,
                            playing: false,
                            seq: c.seq,
                        });
                    }
                    let p = player.as_mut().ok_or("player")?;
                    let (_, resolved) = current.as_ref().ok_or("player")?;
                    if let Some(bounds) = c.bounds {
                        p.surface().place(&bounds);
                    }
                    let status = match c.playing {
                        Some(play) => p.play(play, c.seq),
                        None => p.status(),
                    }
                    .ok_or("player")?;
                    Ok(Played {
                        at: from_axis(resolved, status.at_us),
                        playing: status.playing,
                        seq: c.seq,
                    })
                })();
                let _ = reply.send(answer);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if let (Some(p), Some((source, _))) = (player.as_mut(), current.as_ref())
            && (p.surface().failed() || !matches!(p.pump(source.as_ref()), Ok(Some(_))))
        {
            player = None;
            current = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A job asked for without a short edge keeps the sealed settings it
    /// had before the field existed; one with it gets that canvas, within
    /// the limits.
    #[test]
    fn a_short_edge_sizes_the_result_and_leaves_older_settings_unchanged() {
        let mut settings = BuildSettings {
            seconds: 30,
            layout: Layout::Single,
            aspect: Aspect::Wide,
            tracks: Some(vec![1]),
            excluded: vec![(0, 10)],
            pins: vec![],
            base_ms: 5,
            hidden: Vec::new(),
            short_edge: None,
        };
        let sealed = serde_json::to_value(&settings).unwrap();
        assert!(sealed.get("short_edge").is_none());
        assert!(sealed.get("hidden").is_none());
        let older: BuildSettings = serde_json::from_value(sealed).unwrap();
        assert_eq!(older, settings);
        assert_eq!(settings.plan_settings().short_edge, 1080);
        settings.short_edge = Some(480);
        assert_eq!(settings.plan_settings().short_edge, 480);
        settings.short_edge = Some(8);
        assert_eq!(settings.plan_settings().short_edge, SHORT_EDGES.0);
        settings.short_edge = Some(9_000);
        assert_eq!(settings.plan_settings().short_edge, SHORT_EDGES.1);
    }

    /// A seek to an output frame's source time reads back as that same
    /// time, for every frame, so the timeline shows the frame on screen.
    #[test]
    fn a_result_position_reads_back_as_the_frame_shown() {
        // Ten output frames, each three seconds of source.
        let resolved = Resolved::Result {
            output: 1,
            spans: vec![store::EditSpan {
                output_start: 0,
                output_end: 10,
                lane: 0,
                track: 1,
                segment: None,
                source: Span {
                    start: 0,
                    end: 30_000_000,
                },
            }],
            base_ms: 1_000,
        };
        for frame in 0..10u32 {
            let at = 1_000 + i64::from(frame) * 3_000;
            let us = to_axis(&resolved, at);
            assert_eq!(us, render::frame_pts(frame, render::FPS));
            assert_eq!(from_axis(&resolved, us), at, "frame {frame}");
            if frame > 0 {
                assert_eq!(from_axis(&resolved, us - 1), at - 3_000, "frame {frame}");
            }
        }
    }
}
