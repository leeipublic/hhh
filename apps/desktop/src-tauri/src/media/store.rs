//! Encrypted media segments and their index, one store per project.
//!
//! Footage never enters the file-record database or a watched folder. Each
//! project has its own directory beside the records folder, holding an
//! SQLite index (WAL, full sync) and blob files with opaque names. A blob is
//! a sealed header followed by sealed chunks of about 1 MiB. Every chunk is
//! AES-256-GCM bound to the edition, project, owner (track, generation and
//! sequence, or edit job), chunk index and whether it is the last one, so a
//! sample is read without decrypting the whole file, and a moved, swapped or
//! truncated blob is refused.
//!
//! A write goes reservation → temporary file → sync → rename → directory
//! sync → index commit. The index commit is the only point at which a blob
//! exists; [`super::recovery`] removes anything left before it.

use super::clock::{Span, Us};
use super::recovery::{self, Recovery};
use super::run::GapReason;
use super::timeline::MarkerSource;
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::Sha256;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub type Result<T> = std::result::Result<T, &'static str>;

/// Plaintext bytes per sealed chunk.
pub const CHUNK: usize = 1 << 20;
/// Default footage limit per project.
pub const PROJECT_LIMIT: u64 = 10_000_000_000;
/// Default free space always left on the device.
pub const DEVICE_RESERVE: u64 = 5_000_000_000;
/// Share of the project limit, in percent, from which the UI warns.
pub const WARN_PERCENT: u64 = 80;
/// Sample times are whole microseconds.
pub const TIMEBASE: i64 = 1_000_000;
/// Segments hold H.264 samples in AVCC form with their avcC record.
pub const CODEC: &str = "avc1";

const MAGIC: &[u8; 8] = b"hhhmedia";
const VERSION: u8 = 1;
const NONCE: usize = 12;
const TAG: usize = 16;
const HEADER_MAX: usize = 64 << 20;
const BLOB: &str = "blob";
const PART: &str = "part";
const INDEX: &str = "index.sqlite";
const SCHEMA: i64 = 1;

/// One encoded video sample in decode order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedSample {
    pub pts_us: Us,
    pub duration_us: Us,
    pub key: bool,
    /// H.264 NAL units, each prefixed with its 4-byte big-endian length.
    pub data: Vec<u8>,
}

/// One track's run of samples, closed by the encoder at a key-frame boundary.
#[derive(Clone, Debug)]
pub struct SegmentWrite {
    pub run: i64,
    pub track: i64,
    pub generation: u64,
    pub seq: u64,
    pub span: Span,
    /// The stream's avcC record.
    pub format: Vec<u8>,
    /// Strictly increasing presentation times, the first one a key frame.
    pub samples: Vec<EncodedSample>,
}

/// Samples from the key frame before the asked range through its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentRead {
    pub format: Vec<u8>,
    pub samples: Vec<EncodedSample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Recording,
    Stopped,
    /// The app ended while recording; it never resumes.
    Interrupted,
    Deleting,
}

/// Sealed: none of it is needed to find rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunDetail {
    pub scope_revision: u64,
    pub origin_utc_ms: i64,
    pub consent_revision: u64,
    pub mode: String,
}

/// Sealed: none of it is needed to find rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackDetail {
    pub profile: String,
    pub mask_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunInfo {
    pub id: i64,
    pub work: String,
    pub order: i64,
    pub state: RunState,
    pub detail: RunDetail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackInfo {
    pub id: i64,
    pub run: i64,
    pub run_order: i64,
    pub generation: u64,
    pub ordinal: i64,
    pub start_us: Us,
    pub end_us: Option<Us>,
    pub detail: TrackDetail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentInfo {
    pub id: i64,
    pub track: i64,
    pub generation: u64,
    pub seq: u64,
    pub span: Span,
    pub byte_len: u64,
    pub samples: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GapInfo {
    pub id: i64,
    pub run: i64,
    /// `None` covers every track of the run.
    pub track: Option<i64>,
    pub span: Span,
    pub reason: GapReason,
}

/// A save confirmed in the file record, kept only for sessions with media.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerWrite<'a> {
    pub work: &'a str,
    pub row: i64,
    pub run: Option<i64>,
    pub observed_us: Option<Us>,
    pub committed_at_ms: i64,
    pub source: MarkerSource,
    pub basis: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerInfo {
    pub id: i64,
    pub row: i64,
    pub run: Option<i64>,
    pub observed_us: Option<Us>,
    pub committed_at_ms: i64,
    pub source: MarkerSource,
    pub basis: String,
}

/// A user's decision about a marker and a track. Candidates are computed,
/// never stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkBasis {
    Confirmed,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkInfo {
    pub marker: i64,
    pub track: i64,
    pub basis: LinkBasis,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Planning,
    Rendering,
    Verifying,
    Ready,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobInfo {
    pub id: i64,
    pub work: String,
    pub input_revision: u64,
    pub plan_version: u32,
    pub settings: Vec<u8>,
    pub state: JobState,
    /// Per mille.
    pub progress: u16,
    pub output: Option<i64>,
}

/// Output frames `[output_start, output_end)` of one lane taken from
/// `source` on a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditSpan {
    pub output_start: u32,
    pub output_end: u32,
    pub lane: u32,
    pub track: i64,
    pub segment: Option<i64>,
    pub source: Span,
}

/// One stored segment's picture size and the change score of each sample
/// the sampler measured, as `(pts, change 0–1)`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SegmentIndex {
    pub width: u32,
    pub height: u32,
    pub changes: Vec<(Us, f32)>,
}

/// What a deletion removes, shown before the user confirms it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Work(String),
    Track(i64),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Impact {
    pub images: u64,
    pub tracks: Vec<i64>,
    pub segments: u64,
    pub bytes: u64,
    /// Edit jobs whose results go too.
    pub jobs: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub project: u64,
    pub device_reserve: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            project: PROJECT_LIMIT,
            device_reserve: DEVICE_RESERVE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub used: u64,
    pub reserved: u64,
    pub limit: u64,
    /// `None` when the device could not say.
    pub free: Option<u64>,
    pub warn: bool,
    pub full: bool,
}

/// Free bytes on the volume holding a directory.
pub type Probe = Box<dyn Fn(&Path) -> Option<u64> + Send>;

/// Bytes counted against the limits until dropped.
#[derive(Debug)]
pub struct Reservation {
    bytes: u64,
    held: Arc<AtomicU64>,
}

impl Reservation {
    /// Takes over another reservation of the same store.
    fn absorb(&mut self, mut other: Reservation) {
        self.bytes += std::mem::take(&mut other.bytes);
    }

    fn take(&mut self) -> Reservation {
        Reservation {
            bytes: std::mem::take(&mut self.bytes),
            held: self.held.clone(),
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.held.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

/// Points in a write or deletion where tests stop as if the app died.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Reserved,
    Written,
    Synced,
    Renamed,
    DirSynced,
    Committed,
    Marked,
    Removed,
}

/// Who a blob belongs to; part of every chunk's associated data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    Segment {
        track: i64,
        generation: u64,
        seq: u64,
    },
    Output {
        job: i64,
    },
}

impl Owner {
    fn kind(self) -> u8 {
        match self {
            Owner::Segment { .. } => 1,
            Owner::Output { .. } => 2,
        }
    }
}

/// `<records parent>/media/<project>`: a sibling of the records folder, so
/// never inside a watched project folder.
pub fn media_dir(records_dir: &Path, project_id: &str) -> Result<PathBuf> {
    if !is_project_id(project_id) {
        return Err("project");
    }
    let parent = records_dir.parent().ok_or("path")?;
    Ok(parent.join("media").join(project_id))
}

fn is_blob_name(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_project_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The capture epoch invalidates pending window picks even on an idle
/// service tick. Only commits to this project's index change its version.
/// Keep the same observer connection until the final publication lock.
pub(crate) struct ReportGuard {
    observer: Connection,
    version: i64,
}

impl ReportGuard {
    pub(crate) fn lock(&mut self) -> Result<rusqlite::Transaction<'_>> {
        let tx = self
            .observer
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db)?;
        let current: i64 = tx
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(db)?;
        if current != self.version {
            return Err("report_stale");
        }
        Ok(tx)
    }
}

#[path = "window_images.rs"]
mod window_images;
pub use window_images::{ImageStamp, WindowImage};

pub struct Store {
    image_cipher: Aes256Gcm,
    pub(super) db: Connection,
    cipher: Aes256Gcm,
    mac_key: [u8; 32],
    pub(super) dir: PathBuf,
    project: String,
    service: String,
    limits: Limits,
    probe: Probe,
    reserved: Arc<AtomicU64>,
    recovered: Recovery,
    #[cfg(test)]
    pub(super) crash: Option<Step>,
}

impl Store {
    pub(super) fn report_guard(&self) -> Result<ReportGuard> {
        let observer = Connection::open_with_flags(
            self.dir.join(INDEX),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db)?;
        observer
            .execute_batch("PRAGMA trusted_schema=OFF")
            .map_err(db)?;
        let version = observer
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(db)?;
        Ok(ReportGuard { observer, version })
    }

    /// Opens or creates a project's media store and reconciles it with the
    /// files on disk. Open one store per project per process, before any
    /// capture for that project starts; recording never resumes on open.
    pub fn open(dir: &Path, key: [u8; 32], project: &str) -> Result<Self> {
        let service = hhh_core::edition::current()?.keychain_service;
        Self::open_as(dir, key, project, service)
    }

    pub(super) fn open_as(dir: &Path, key: [u8; 32], project: &str, service: &str) -> Result<Self> {
        if !is_project_id(project) {
            return Err("project");
        }
        fs::create_dir_all(dir).map_err(io)?;
        if fs::symlink_metadata(dir)
            .map_err(io)?
            .file_type()
            .is_symlink()
        {
            return Err("path");
        }
        let dir = dir.canonicalize().map_err(io)?;
        let conn = Connection::open_with_flags(
            dir.join(INDEX),
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db)?;
        conn.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;
             PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )
        .map_err(db)?;
        let subkey = mac(&key, b"hhh:local:media:1");
        let mut store = Self {
            db: conn,
            image_cipher: Aes256Gcm::new(&mac(&subkey, b"hhh:window-images:1").into()),
            cipher: Aes256Gcm::new(&subkey.into()),
            mac_key: mac(&subkey, b"hhh:local:media:settings"),
            dir,
            project: project.to_owned(),
            service: service.to_owned(),
            limits: Limits::default(),
            probe: Box::new(free_space),
            reserved: Arc::new(AtomicU64::new(0)),
            recovered: Recovery::default(),
            #[cfg(test)]
            crash: None,
        };
        store.migrate()?;
        // A wrong key or another project's index stops here, before
        // recovery could take every blob for damaged.
        store.check_key()?;
        store.init_images()?;
        store.recovered = recovery::recover(&mut store)?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<()> {
        let version: i64 = self
            .db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(db)?;
        match version {
            0 => {
                let tx = self.db.transaction().map_err(db)?;
                tx.execute_batch(TABLES).map_err(db)?;
                tx.pragma_update(None, "user_version", SCHEMA).map_err(db)?;
                tx.commit().map_err(db)
            }
            SCHEMA => Ok(()),
            _ => Err("schema"),
        }?;
        // Added within schema 1 before any release; stores made earlier
        // gain it here.
        self.db.execute_batch(INDEXES).map_err(db)
    }

    /// A second connection to the same store for reading while the owner
    /// keeps writing: no migration and no recovery, so nothing on disk
    /// changes when it opens. Used by the render and playback workers.
    pub fn reader(&self) -> Result<Store> {
        let conn = Connection::open_with_flags(
            self.dir.join(INDEX),
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db)?;
        conn.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=2000;",
        )
        .map_err(db)?;
        Ok(Store {
            db: conn,
            image_cipher: self.image_cipher.clone(),
            cipher: self.cipher.clone(),
            mac_key: self.mac_key,
            dir: self.dir.clone(),
            project: self.project.clone(),
            service: self.service.clone(),
            limits: self.limits,
            probe: Box::new(free_space),
            reserved: self.reserved.clone(),
            recovered: Recovery::default(),
            #[cfg(test)]
            crash: None,
        })
    }

    fn check_key(&mut self) -> Result<()> {
        let aad = self.row_aad("check", b"");
        let stored: Option<Vec<u8>> = self
            .db
            .query_row("SELECT value FROM media_meta WHERE key='check'", [], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db)?;
        match stored {
            Some(sealed) => match unseal(&self.cipher, &aad, &sealed) {
                Ok(plain) if plain == b"hhh media index" => Ok(()),
                _ => Err("key"),
            },
            None => {
                let sealed = seal(&self.cipher, &aad, b"hhh media index")?;
                self.db
                    .execute(
                        "INSERT INTO media_meta(key,value) VALUES('check',?1)",
                        [sealed],
                    )
                    .map_err(db)?;
                Ok(())
            }
        }
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    /// What the last open found and repaired.
    pub fn recovered(&self) -> Recovery {
        self.recovered
    }

    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    pub fn set_probe(&mut self, probe: Probe) {
        self.probe = probe;
    }

    #[cfg(test)]
    pub(super) fn crash_at(&mut self, step: Option<Step>) {
        self.crash = step;
    }

    pub(super) fn step(&self, _at: Step) -> Result<()> {
        #[cfg(test)]
        if self.crash == Some(_at) {
            return Err("crash");
        }
        Ok(())
    }

    // ---- space ----

    /// Bytes of committed segments and outputs.
    pub fn used_bytes(&self) -> Result<u64> {
        let used: i64 = self
            .db
            .query_row(
                "SELECT (SELECT COALESCE(SUM(byte_len),0) FROM media_segment)
                      + (SELECT COALESCE(SUM(byte_len),0) FROM media_output)
                      + (SELECT COALESCE(SUM(length(png)+length(stamp)),0) FROM window_image)",
                [],
                |r| r.get(0),
            )
            .map_err(db)?;
        Ok(u64::try_from(used).unwrap_or(0))
    }

    pub fn space(&self) -> Result<Space> {
        let used = self.used_bytes()?;
        let reserved = self.reserved.load(Ordering::Acquire);
        let free = (self.probe)(&self.dir);
        let taken = used.saturating_add(reserved);
        let limit = self.limits.project;
        Ok(Space {
            used,
            reserved,
            limit,
            free,
            warn: taken.saturating_mul(100) >= limit.saturating_mul(WARN_PERCENT),
            full: taken >= limit || free.is_some_and(|free| free <= self.limits.device_reserve),
        })
    }

    /// Holds `bytes` against the project limit and the device reserve, so
    /// two windows and an automatic output can claim their writes together.
    /// Fails with `limit` or `disk`; the caller then closes video only.
    pub fn reserve(&self, bytes: u64) -> Result<Reservation> {
        let used = self.used_bytes()?;
        let held = self.reserved.fetch_add(bytes, Ordering::AcqRel);
        let reservation = Reservation {
            bytes,
            held: self.reserved.clone(),
        };
        if used.saturating_add(held).saturating_add(bytes) > self.limits.project {
            return Err("limit");
        }
        if let Some(free) = (self.probe)(&self.dir)
            && free
                < held
                    .saturating_add(bytes)
                    .saturating_add(self.limits.device_reserve)
        {
            return Err("disk");
        }
        Ok(reservation)
    }

    // ---- runs, tracks, gaps ----

    /// A session deletion that did not finish is finished first, and the
    /// run is refused while it cannot be, so new footage never shares a
    /// session with footage the user chose to delete.
    pub fn start_run(&mut self, work: &str, detail: &RunDetail) -> Result<i64> {
        let pending: Vec<i64> = self.all(
            "SELECT id FROM media_deletion WHERE work=?1 AND track IS NULL ORDER BY id",
            [work],
            |r| r.get(0),
        )?;
        for id in pending {
            self.finish_deletion(id, work, None)?;
        }
        let tx = self.db.unchecked_transaction().map_err(db)?;
        let order: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(run_order),0)+1 FROM media_run WHERE work=?1",
                [work],
                |r| r.get(0),
            )
            .map_err(db)?;
        let sealed = self.seal_row("run", &[work.as_bytes(), &order.to_le_bytes()], detail)?;
        tx.execute(
            "INSERT INTO media_run(work,run_order,state,detail) VALUES(?1,?2,?3,?4)",
            params![work, order, text(&RunState::Recording), sealed],
        )
        .map_err(db)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(db)?;
        Ok(id)
    }

    /// A deleting run keeps its state; nothing else moves a run back to
    /// recording.
    pub fn set_run_state(&mut self, run: i64, state: RunState) -> Result<()> {
        if matches!(state, RunState::Recording | RunState::Deleting) {
            return Err("state");
        }
        let changed = self
            .db
            .execute(
                "UPDATE media_run SET state=?2 WHERE id=?1 AND state IN ('recording','stopped')",
                params![run, text(&state)],
            )
            .map_err(db)?;
        if changed == 0 { Err("run") } else { Ok(()) }
    }

    pub fn runs_for(&self, work: &str) -> Result<Vec<RunInfo>> {
        let mut out = Vec::new();
        for (id, order, state, sealed) in self.all(
            "SELECT id,run_order,state,detail FROM media_run
                 WHERE work=?1 AND state<>'deleting' ORDER BY run_order,id",
            [work],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                ))
            },
        )? {
            out.push(RunInfo {
                id,
                work: work.to_owned(),
                order,
                state: parse(&state)?,
                detail: self.unseal_row(
                    "run",
                    &[work.as_bytes(), &order.to_le_bytes()],
                    &sealed,
                )?,
            });
        }
        Ok(out)
    }

    /// Adds a window's track with the generation its gate was opened with.
    pub fn add_track(
        &mut self,
        run: i64,
        generation: u64,
        start_us: Us,
        detail: &TrackDetail,
    ) -> Result<i64> {
        let tx = self.db.unchecked_transaction().map_err(db)?;
        let state: Option<String> = tx
            .query_row("SELECT state FROM media_run WHERE id=?1", [run], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db)?;
        if state.as_deref() != Some("recording") {
            return Err("stopped");
        }
        let ordinal: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(ordinal),0)+1 FROM media_track WHERE run=?1",
                [run],
                |r| r.get(0),
            )
            .map_err(db)?;
        let sealed = self.seal_row(
            "track",
            &[&run.to_le_bytes(), &ordinal.to_le_bytes()],
            detail,
        )?;
        tx.execute(
            "INSERT INTO media_track(run,generation,ordinal,start_us,state,detail)
             VALUES(?1,?2,?3,?4,'live',?5)",
            params![run, int(generation)?, ordinal, start_us, sealed],
        )
        .map_err(db)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(db)?;
        Ok(id)
    }

    /// Ends a track. An earlier end wins, like the gate's stop.
    pub fn end_track(&mut self, track: i64, end_us: Us) -> Result<()> {
        let changed = self
            .db
            .execute(
                "UPDATE media_track SET end_us=MIN(COALESCE(end_us,?2),?2)
                 WHERE id=?1 AND ?2>=start_us",
                params![track, end_us],
            )
            .map_err(db)?;
        if changed == 0 { Err("track") } else { Ok(()) }
    }

    /// Every live track of a work session, ordered by run, start and ID.
    pub fn tracks_for_work(&self, work: &str) -> Result<Vec<TrackInfo>> {
        let mut out = Vec::new();
        for (id, run, run_order, generation, ordinal, start_us, end_us, sealed) in self.all(
            "SELECT t.id,t.run,r.run_order,t.generation,t.ordinal,t.start_us,t.end_us,t.detail
             FROM media_run r JOIN media_track t ON t.run=r.id
             WHERE r.work=?1 AND r.state<>'deleting' AND t.state='live'
             ORDER BY r.run_order,t.start_us,t.id",
            [work],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Vec<u8>>(7)?,
                ))
            },
        )? {
            out.push(TrackInfo {
                id,
                run,
                run_order,
                generation: uint(generation)?,
                ordinal,
                start_us,
                end_us,
                detail: self.unseal_row(
                    "track",
                    &[&run.to_le_bytes(), &ordinal.to_le_bytes()],
                    &sealed,
                )?,
            });
        }
        Ok(out)
    }

    /// Records a gap on one track, or on every track of the run.
    pub fn add_gap(
        &mut self,
        run: i64,
        track: Option<i64>,
        span: Span,
        reason: GapReason,
    ) -> Result<i64> {
        let tx = self.db.transaction().map_err(db)?;
        let id = insert_gap(&tx, run, track, span, reason)?;
        tx.commit().map_err(db)?;
        Ok(id)
    }

    pub fn gaps_for_run(&self, run: i64) -> Result<Vec<GapInfo>> {
        self.gaps(
            "SELECT id,run,track,start_us,end_us,reason FROM media_gap
             WHERE run=?1 ORDER BY start_us,id",
            run,
        )
    }

    /// The track's own gaps and the run's gaps that cover every track.
    pub fn gaps_for_track(&self, track: i64) -> Result<Vec<GapInfo>> {
        self.gaps(
            "SELECT g.id,g.run,g.track,g.start_us,g.end_us,g.reason
             FROM media_track t JOIN media_gap g ON g.run=t.run
             WHERE t.id=?1 AND (g.track IS NULL OR g.track=t.id)
             ORDER BY g.start_us,g.id",
            track,
        )
    }

    fn gaps(&self, sql: &str, key: i64) -> Result<Vec<GapInfo>> {
        let mut out = Vec::new();
        for (id, run, track, start, end, reason) in self.all(sql, [key], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
            ))
        })? {
            out.push(GapInfo {
                id,
                run,
                track,
                span: Span::new(start, end).ok_or("damaged")?,
                reason: parse(&reason)?,
            });
        }
        Ok(out)
    }

    // ---- segments ----

    /// Stores one segment. Refused unless the run is recording, the track
    /// is live with the same generation, the span lies in the track, it
    /// overlaps no other segment of that generation, and the first sample
    /// is a key frame.
    pub fn write_segment(&mut self, write: SegmentWrite) -> Result<i64> {
        let work = self.check_segment(&write)?;
        let owner = Owner::Segment {
            track: write.track,
            generation: write.generation,
            seq: write.seq,
        };
        let mut body = Vec::with_capacity(24 + write.format.len() + write.samples.len() * 21);
        body.extend_from_slice(&write.span.start.to_le_bytes());
        body.extend_from_slice(&write.span.end.to_le_bytes());
        put_bytes(&mut body, &write.format)?;
        body.extend_from_slice(
            &u32::try_from(write.samples.len())
                .map_err(|_| "samples")?
                .to_le_bytes(),
        );
        for sample in &write.samples {
            body.extend_from_slice(&sample.pts_us.to_le_bytes());
            body.extend_from_slice(&sample.duration_us.to_le_bytes());
            body.extend_from_slice(
                &u32::try_from(sample.data.len())
                    .map_err(|_| "samples")?
                    .to_le_bytes(),
            );
            body.push(u8::from(sample.key));
        }
        let pieces: Vec<&[u8]> = write.samples.iter().map(|s| s.data.as_slice()).collect();
        let (name, len, _reservation) = self.store_blob(owner, &body, &pieces)?;
        let committed = (|| {
            let tx = self.db.transaction().map_err(db)?;
            tx.execute(
                "INSERT INTO media_segment(track,generation,seq,start_us,end_us,blob,byte_len,codec,timebase,samples)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    write.track,
                    int(write.generation)?,
                    int(write.seq)?,
                    write.span.start,
                    write.span.end,
                    name,
                    int(len)?,
                    CODEC,
                    TIMEBASE,
                    write.samples.len() as i64,
                ],
            )
            .map_err(db)?;
            bump(&tx, &work)?;
            let id = tx.last_insert_rowid();
            tx.commit().map_err(db)?;
            Ok(id)
        })();
        match committed {
            Ok(id) => {
                self.step(Step::Committed)?;
                Ok(id)
            }
            Err(err) => {
                let _ = self.remove_blob(&name);
                Err(err)
            }
        }
    }

    /// Returns the session the segment belongs to.
    fn check_segment(&self, write: &SegmentWrite) -> Result<String> {
        let row: Option<TrackRow> = self
            .db
            .query_row(
                "SELECT t.run,t.generation,t.start_us,t.end_us,t.state,r.state,r.work
                 FROM media_track t JOIN media_run r ON r.id=t.run WHERE t.id=?1",
                [write.track],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()
            .map_err(db)?;
        let (run, generation, start, end, track_state, run_state, work) = row.ok_or("track")?;
        if run != write.run {
            return Err("run");
        }
        if track_state != "live" || run_state != "recording" {
            return Err("stopped");
        }
        if uint(generation)? != write.generation || write.generation == super::gate::REVOKED {
            return Err("generation");
        }
        if write.span.start < start || end.is_some_and(|end| write.span.end > end) {
            return Err("range");
        }
        let first = write.samples.first().ok_or("samples")?;
        if !first.key {
            return Err("key_frame");
        }
        let mut previous = None;
        for sample in &write.samples {
            if !write.span.contains(sample.pts_us)
                || sample.duration_us < 0
                || sample.data.is_empty()
                || previous.is_some_and(|p| p >= sample.pts_us)
            {
                return Err("samples");
            }
            previous = Some(sample.pts_us);
        }
        let generation = int(write.generation)?;
        let clash: Option<(i64, i64)> = self
            .db
            .query_row(
                "SELECT seq, start_us<?4 AND end_us>?3 FROM media_segment
                 WHERE track=?1 AND generation=?2 AND (seq=?5 OR (start_us<?4 AND end_us>?3)) LIMIT 1",
                params![
                    write.track,
                    generation,
                    write.span.start,
                    write.span.end,
                    int(write.seq)?
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db)?;
        match clash {
            Some((_, 1)) => Err("overlap"),
            Some(_) => Err("duplicate"),
            None => Ok(work),
        }
    }

    /// Live segments of a track that intersect `span`, in time order.
    pub fn segments_in(&self, track: i64, span: Span) -> Result<Vec<SegmentInfo>> {
        let mut out = Vec::new();
        for (id, generation, seq, start, end, len, samples) in self.all(
            "SELECT s.id,s.generation,s.seq,s.start_us,s.end_us,s.byte_len,s.samples
                 FROM media_track t JOIN media_segment s
                   ON s.track=t.id AND s.generation=t.generation
                 WHERE t.id=?1 AND t.state='live' AND s.start_us<?3 AND s.end_us>?2
                 ORDER BY s.start_us",
            params![track, span.start, span.end],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            },
        )? {
            out.push(SegmentInfo {
                id,
                track,
                generation: uint(generation)?,
                seq: uint(seq)?,
                span: Span::new(start, end).ok_or("damaged")?,
                byte_len: uint(len)?,
                samples: u32::try_from(samples).map_err(|_| "damaged")?,
            });
        }
        Ok(out)
    }

    /// The samples a player needs for `range`: from the key frame at or
    /// before the sample showing at its start through the last one starting
    /// before its end. A sample shows until the next one or the segment's
    /// end, however long it was captured for, and is returned with that as
    /// its duration. Only the chunks holding them are decrypted.
    pub fn read_samples(&self, segment: i64, range: Span) -> Result<SegmentRead> {
        let (owner, span, name, len) = self.segment_row(segment)?;
        let mut blob = self.open_blob(&name, owner, len)?;
        let header = parse_segment(&blob.body)?;
        if header.span != span {
            return Err("damaged");
        }
        let metas = &header.samples;
        let last = metas.iter().rposition(|m| m.pts < range.end);
        let (Some(last), true) = (last, range.start < span.end) else {
            return Ok(SegmentRead {
                format: header.format,
                samples: Vec::new(),
            });
        };
        let first = metas
            .iter()
            .rposition(|m| m.pts <= range.start)
            .unwrap_or(0);
        let from = metas[..=first]
            .iter()
            .rposition(|m| m.key)
            .ok_or("damaged")?;
        let offset = metas[from].offset;
        let end = metas[last].offset + u64::from(metas[last].len);
        let data = self.read_data(&mut blob, owner, offset, end - offset)?;
        let samples = metas[from..=last]
            .iter()
            .zip(metas[from + 1..].iter().map(|m| m.pts).chain([span.end]))
            .map(|(m, until)| {
                let at = usize::try_from(m.offset - offset).map_err(|_| "damaged")?;
                Ok(EncodedSample {
                    pts_us: m.pts,
                    duration_us: until - m.pts,
                    key: m.key,
                    data: data.get(at..at + m.len as usize).ok_or("damaged")?.to_vec(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(SegmentRead {
            format: header.format,
            samples,
        })
    }

    /// Authenticates every chunk of a segment.
    pub fn verify_segment(&self, segment: i64) -> Result<()> {
        let (owner, span, name, len) = self.segment_row(segment)?;
        let mut blob = self.open_blob(&name, owner, len)?;
        if parse_segment(&blob.body)?.span != span {
            return Err("damaged");
        }
        let data_len = blob.data_len;
        self.read_data(&mut blob, owner, 0, data_len).map(|_| ())
    }

    fn segment_row(&self, segment: i64) -> Result<(Owner, Span, String, u64)> {
        let row: Option<(i64, i64, i64, i64, i64, String, i64)> = self
            .db
            .query_row(
                "SELECT s.track,s.generation,s.seq,s.start_us,s.end_us,s.blob,s.byte_len
                 FROM media_segment s JOIN media_track t ON t.id=s.track
                 WHERE s.id=?1 AND t.state='live'",
                [segment],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()
            .map_err(db)?;
        let (track, generation, seq, start, end, name, len) = row.ok_or("segment")?;
        Ok((
            Owner::Segment {
                track,
                generation: uint(generation)?,
                seq: uint(seq)?,
            },
            Span::new(start, end).ok_or("damaged")?,
            name,
            uint(len)?,
        ))
    }

    // ---- markers and links ----

    /// Same `(work, row)` again returns the first marker unchanged.
    pub fn upsert_marker(&mut self, marker: MarkerWrite<'_>) -> Result<i64> {
        self.db
            .execute(
                "INSERT INTO work_marker(work,row,run,observed_us,committed_at,source,basis)
                 VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(work,row) DO NOTHING",
                params![
                    marker.work,
                    marker.row,
                    marker.run,
                    marker.observed_us,
                    marker.committed_at_ms,
                    text(&marker.source),
                    marker.basis
                ],
            )
            .map_err(db)?;
        self.db
            .query_row(
                "SELECT id FROM work_marker WHERE work=?1 AND row=?2",
                params![marker.work, marker.row],
                |r| r.get(0),
            )
            .map_err(db)
    }

    pub fn markers_for(&self, work: &str) -> Result<Vec<MarkerInfo>> {
        let mut out = Vec::new();
        for (id, row, run, observed_us, committed_at_ms, source, basis) in self.all(
            "SELECT id,row,run,observed_us,committed_at,source,basis FROM work_marker
                 WHERE work=?1 ORDER BY committed_at,row",
            [work],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            },
        )? {
            out.push(MarkerInfo {
                id,
                row,
                run,
                observed_us,
                committed_at_ms,
                source: parse(&source)?,
                basis,
            });
        }
        Ok(out)
    }

    /// The file history lost a row: its marker and links go.
    pub fn forget_marker(&mut self, work: &str, row: i64) -> Result<bool> {
        let changed = self
            .db
            .execute(
                "DELETE FROM work_marker WHERE work=?1 AND row=?2",
                params![work, row],
            )
            .map_err(db)?;
        Ok(changed > 0)
    }

    /// Sets (`Some`) or clears (`None`) the user's decision on a marker and
    /// a track of the same session. `expected` is the revision the caller
    /// saw, `0` when there was none; returns the new revision.
    pub fn set_link(
        &mut self,
        marker: i64,
        track: i64,
        basis: Option<LinkBasis>,
        expected: u64,
    ) -> Result<u64> {
        let tx = self.db.transaction().map_err(db)?;
        let same: Option<i64> = tx
            .query_row(
                "SELECT m.work=r.work FROM work_marker m, media_track t JOIN media_run r ON r.id=t.run
                 WHERE m.id=?1 AND t.id=?2 AND t.state='live'",
                params![marker, track],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        match same {
            None => return Err("link"),
            Some(0) => return Err("work"),
            Some(_) => {}
        }
        let current: i64 = tx
            .query_row(
                "SELECT revision FROM media_link WHERE marker=?1 AND track=?2",
                params![marker, track],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?
            .unwrap_or(0);
        if uint(current)? != expected {
            return Err("revision");
        }
        let next = current + 1;
        tx.execute(
            "INSERT INTO media_link(marker,track,basis,revision) VALUES(?1,?2,?3,?4)
             ON CONFLICT(marker,track) DO UPDATE SET basis=excluded.basis,revision=excluded.revision",
            params![marker, track, basis.map(|b| text(&b)), next],
        )
        .map_err(db)?;
        tx.commit().map_err(db)?;
        uint(next)
    }

    pub fn links_for(&self, work: &str) -> Result<Vec<LinkInfo>> {
        let mut out = Vec::new();
        for (marker, track, basis, revision) in self.all(
            "SELECT l.marker,l.track,l.basis,l.revision
                 FROM work_marker m JOIN media_link l ON l.marker=m.id
                 WHERE m.work=?1 AND l.basis IS NOT NULL ORDER BY l.marker,l.track",
            [work],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )? {
            out.push(LinkInfo {
                marker,
                track,
                basis: parse(&basis)?,
                revision: uint(revision)?,
            });
        }
        Ok(out)
    }

    // ---- edit jobs ----

    /// Bumped whenever a session's footage, gaps or deletions change, so a
    /// render planned from older inputs is refused.
    pub fn input_revision(&self, work: &str) -> Result<u64> {
        let revision: Option<i64> = self
            .db
            .query_row(
                "SELECT revision FROM work_revision WHERE work=?1",
                [work],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        uint(revision.unwrap_or(0))
    }

    /// For other input changes: exclusions, masks, selections.
    pub fn bump_revision(&mut self, work: &str) -> Result<u64> {
        bump(&self.db, work)?;
        self.input_revision(work)
    }

    /// A job for the current inputs. The same inputs, settings and plan
    /// version return the existing job, so retries reuse its result.
    pub fn create_job(&mut self, work: &str, settings: &[u8], plan_version: u32) -> Result<i64> {
        let revision = int(self.input_revision(work)?)?;
        let tag = mac(&self.mac_key, settings);
        let keys: [&[u8]; 4] = [
            work.as_bytes(),
            &revision.to_le_bytes(),
            &plan_version.to_le_bytes(),
            &tag,
        ];
        let sealed = seal(&self.cipher, &self.row_aad("job", &keys.concat()), settings)?;
        self.db
            .execute(
                "INSERT INTO edit_job(work,input_revision,plan_version,settings_mac,settings,state,progress)
                 VALUES(?1,?2,?3,?4,?5,'queued',0)
                 ON CONFLICT(work,input_revision,plan_version,settings_mac) DO NOTHING",
                params![work, revision, plan_version, tag.as_slice(), sealed],
            )
            .map_err(db)?;
        self.db
            .query_row(
                "SELECT id FROM edit_job WHERE work=?1 AND input_revision=?2 AND plan_version=?3 AND settings_mac=?4",
                params![work, revision, plan_version, tag.as_slice()],
                |r| r.get(0),
            )
            .map_err(db)
    }

    pub fn job(&self, id: i64) -> Result<Option<JobInfo>> {
        let row: Option<JobRow> = self
            .db
            .query_row(
                "SELECT work,input_revision,plan_version,settings_mac,settings,state,progress,output
                 FROM edit_job WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .optional()
            .map_err(db)?;
        let Some((work, revision, plan_version, tag, sealed, state, progress, output)) = row else {
            return Ok(None);
        };
        let keys: [&[u8]; 4] = [
            work.as_bytes(),
            &revision.to_le_bytes(),
            &plan_version.to_le_bytes(),
            &tag,
        ];
        let settings = unseal(&self.cipher, &self.row_aad("job", &keys.concat()), &sealed)?;
        Ok(Some(JobInfo {
            id,
            work,
            input_revision: uint(revision)?,
            plan_version,
            settings,
            state: parse(&state)?,
            progress: u16::try_from(progress.clamp(0, 1000)).unwrap_or(0),
            output,
        }))
    }

    pub fn set_job(&mut self, id: i64, state: JobState, progress: u16) -> Result<()> {
        let changed = self
            .db
            .execute(
                "UPDATE edit_job SET state=?2,progress=?3 WHERE id=?1",
                params![id, text(&state), progress.min(1000)],
            )
            .map_err(db)?;
        if changed == 0 { Err("job") } else { Ok(()) }
    }

    /// The run a track belongs to.
    pub fn track_run(&self, track: i64) -> Result<Option<RunInfo>> {
        let run: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT r.id,r.work FROM media_track t JOIN media_run r ON r.id=t.run WHERE t.id=?1",
                [track],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db)?;
        let Some((run, work)) = run else {
            return Ok(None);
        };
        Ok(self.runs_for(&work)?.into_iter().find(|r| r.id == run))
    }

    /// The tracks of one run.
    pub fn run_tracks(&self, run: i64) -> Result<Vec<i64>> {
        self.all(
            "SELECT id FROM media_track WHERE run=?1 ORDER BY ordinal",
            [run],
            |r| r.get(0),
        )
    }

    /// Every edit job of a work session, oldest first.
    pub fn jobs_for(&self, work: &str) -> Result<Vec<JobInfo>> {
        let ids: Vec<i64> = self.all(
            "SELECT id FROM edit_job WHERE work=?1 ORDER BY id",
            [work],
            |r| r.get(0),
        )?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.extend(self.job(id)?);
        }
        Ok(out)
    }

    /// Keeps the small change index and picture size of one stored segment,
    /// sealed, so timelapses can be planned without decoding footage.
    pub fn add_index(&mut self, track: i64, seq: u64, index: &SegmentIndex) -> Result<()> {
        let sealed = self.seal_row("index", &[&track.to_le_bytes(), &seq.to_le_bytes()], index)?;
        self.db
            .execute(
                "INSERT OR REPLACE INTO media_index(track,seq,data) VALUES(?1,?2,?3)",
                params![track, int(seq)?, sealed],
            )
            .map_err(db)?;
        Ok(())
    }

    /// The change index of a track, in segment order.
    pub fn index_for(&self, track: i64) -> Result<Vec<SegmentIndex>> {
        let rows: Vec<(i64, Vec<u8>)> = self.all(
            "SELECT seq,data FROM media_index WHERE track=?1 ORDER BY seq",
            [track],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        rows.into_iter()
            .map(|(seq, sealed)| {
                self.unseal_row(
                    "index",
                    &[&track.to_le_bytes(), &uint(seq)?.to_le_bytes()],
                    &sealed,
                )
            })
            .collect()
    }

    /// Replaces a job's output-to-source mapping. Refused with `job` once
    /// the job is gone and with `stale` once its inputs were deleted.
    pub fn set_spans(&mut self, job: i64, spans: &[EditSpan]) -> Result<()> {
        let tx = self.db.transaction().map_err(db)?;
        tx.execute("DELETE FROM edit_span WHERE job=?1", [job])
            .map_err(db)?;
        check_job(&tx, job)?;
        for span in spans {
            if span.output_start >= span.output_end {
                return Err("span");
            }
            tx.execute(
                "INSERT INTO edit_span(job,output_start,lane,output_end,track,segment,source_start_us,source_end_us)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    job,
                    span.output_start,
                    span.lane,
                    span.output_end,
                    span.track,
                    span.segment,
                    span.source.start,
                    span.source.end
                ],
            )
            .map_err(db)?;
        }
        // Now also every new span's track.
        check_job(&tx, job)?;
        tx.commit().map_err(db)
    }

    pub fn spans(&self, job: i64) -> Result<Vec<EditSpan>> {
        let mut out = Vec::new();
        for (output_start, lane, output_end, track, segment, start, end) in self.all(
            "SELECT output_start,lane,output_end,track,segment,source_start_us,source_end_us
                 FROM edit_span WHERE job=?1 ORDER BY output_start,lane",
            [job],
            |r| {
                Ok((
                    r.get::<_, u32>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            },
        )? {
            out.push(EditSpan {
                output_start,
                output_end,
                lane,
                track,
                segment,
                source: Span::new(start, end).ok_or("damaged")?,
            });
        }
        Ok(out)
    }

    /// Stores a job's encrypted result and points the job at it.
    pub fn write_output(&mut self, job: i64, data: &[u8]) -> Result<i64> {
        let mut writer = self.output_writer(job)?;
        writer.write(data)?;
        let finished = writer.finish()?;
        self.commit_output(finished)
    }

    /// Starts a job's result, sealed a chunk at a time as it is written, so
    /// the render worker never holds the whole result. Works on a reader.
    pub fn output_writer(&self, job: i64) -> Result<OutputWriter<'_>> {
        check_job(&self.db, job)?;
        let reservation = self.reserve(OUTPUT_HEAD)?;
        self.step(Step::Reserved)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "random")?;
        let name = hex(&random);
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(self.blob_path(&name, PART)?)
            .map_err(io)?;
        let mut writer = OutputWriter {
            store: self,
            job,
            name,
            file: None,
            buf: Vec::with_capacity(CHUNK),
            index: 1,
            data_len: 0,
            reservation,
            keep: false,
        };
        // The header goes in last, once the length is known.
        file.write_all(&[0; OUTPUT_HEAD as usize]).map_err(io)?;
        writer.file = Some(file);
        Ok(writer)
    }

    /// Points the job at a finished result: one small commit. A previous
    /// result of the same job is removed only after the new one commits.
    /// Refused like [`Self::set_spans`] when a render finishes after its job
    /// or its footage was deleted; the refused result's file goes with it.
    pub fn commit_output(&mut self, mut finished: FinishedOutput) -> Result<i64> {
        if finished.path != self.blob_path(&finished.name, BLOB)? {
            return Err("output");
        }
        let job = finished.job;
        let previous = check_job(&self.db, job)?;
        self.open_blob(&finished.name, Owner::Output { job }, finished.len)?;
        let tx = self.db.transaction().map_err(db)?;
        tx.execute(
            "INSERT INTO media_output(job,blob,byte_len) VALUES(?1,?2,?3)",
            params![job, finished.name, int(finished.len)?],
        )
        .map_err(db)?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "UPDATE edit_job SET output=?2 WHERE id=?1",
            params![job, id],
        )
        .map_err(db)?;
        tx.commit().map_err(db)?;
        finished.name.clear();
        if let Some(old) = previous {
            self.remove_output(old)?;
        }
        Ok(id)
    }

    /// Reads a finished result that is not committed yet, for checking it.
    pub fn read_finished(
        &self,
        finished: &FinishedOutput,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>> {
        let owner = Owner::Output { job: finished.job };
        let mut blob = self.open_blob(&finished.name, owner, finished.len)?;
        self.read_data(&mut blob, owner, offset, len)
    }

    /// Plaintext length of a result.
    pub fn output_len(&self, output: i64) -> Result<u64> {
        let (job, name, len) = self.output_row(output)?;
        Ok(self.open_blob(&name, Owner::Output { job }, len)?.data_len)
    }

    /// Reads `len` bytes of a result from `offset`, decrypting only the
    /// chunks that hold them.
    pub fn read_output(&self, output: i64, offset: u64, len: u64) -> Result<Vec<u8>> {
        let (job, name, byte_len) = self.output_row(output)?;
        let owner = Owner::Output { job };
        let mut blob = self.open_blob(&name, owner, byte_len)?;
        self.read_data(&mut blob, owner, offset, len)
    }

    fn output_row(&self, output: i64) -> Result<(i64, String, u64)> {
        let row: Option<(i64, String, i64)> = self
            .db
            .query_row(
                "SELECT job,blob,byte_len FROM media_output WHERE id=?1",
                [output],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db)?;
        let (job, name, len) = row.ok_or("output")?;
        Ok((job, name, uint(len)?))
    }

    /// Removes a result file, then its row.
    pub(super) fn remove_output(&mut self, output: i64) -> Result<()> {
        if let Ok((_, name, _)) = self.output_row(output) {
            self.remove_blob(&name)?;
        }
        self.db
            .execute("UPDATE edit_job SET output=NULL WHERE output=?1", [output])
            .map_err(db)?;
        self.db
            .execute("DELETE FROM media_output WHERE id=?1", [output])
            .map_err(db)?;
        Ok(())
    }

    /// Drops a job and its result.
    pub fn discard_job(&mut self, job: i64) -> Result<()> {
        let outputs: Vec<i64> =
            self.all("SELECT id FROM media_output WHERE job=?1", [job], |r| {
                r.get(0)
            })?;
        for output in outputs {
            self.remove_output(output)?;
        }
        self.db
            .execute("DELETE FROM edit_job WHERE id=?1", [job])
            .map_err(db)?;
        Ok(())
    }

    // ---- deletion ----

    /// What deleting `target` removes, without changing anything.
    pub fn deletion_impact(&self, target: &Target) -> Result<Impact> {
        let (work, tracks) = self.target_tracks(target, false)?;
        let mut impact = Impact {
            jobs: self.target_jobs(&work, target, &tracks)?,
            ..Impact::default()
        };
        for &track in &tracks {
            let (count, bytes): (i64, i64) = self
                .db
                .query_row(
                    "SELECT COUNT(*),COALESCE(SUM(byte_len),0) FROM media_segment WHERE track=?1",
                    [track],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(db)?;
            impact.segments += uint(count)?;
            impact.bytes += uint(bytes)?;
        }
        if matches!(target, Target::Work(_)) {
            let (images,bytes):(i64,i64)=self.db.query_row("SELECT COUNT(*),COALESCE(SUM(length(stamp)+length(png)),0) FROM window_image WHERE work=?1",[&work],|r|Ok((r.get(0)?,r.get(1)?))).map_err(db)?;
            impact.images = uint(images)?;
            impact.bytes += uint(bytes)?;
        }
        impact.tracks = tracks;
        Ok(impact)
    }

    /// Marks the target deleting and moves the input revision first, so
    /// running renders are refused; then removes footage, results and links;
    /// then drops the rows. Reopening the store finishes a deletion that a
    /// crash interrupted.
    pub fn delete(&mut self, target: &Target) -> Result<()> {
        let (work, tracks) = self.target_tracks(target, false)?;
        let tx = self.db.transaction().map_err(db)?;
        let track = match target {
            Target::Work(_) => None,
            Target::Track(id) => Some(*id),
        };
        tx.execute(
            "INSERT INTO media_deletion(work,track) VALUES(?1,?2)",
            params![work, track],
        )
        .map_err(db)?;
        let id = tx.last_insert_rowid();
        if track.is_none() {
            tx.execute("DELETE FROM window_image WHERE work=?1", [&work])
                .map_err(db)?;
            tx.execute(
                "UPDATE media_run SET state='deleting' WHERE work=?1",
                [&work],
            )
            .map_err(db)?;
        }
        for track in &tracks {
            tx.execute(
                "UPDATE media_track SET state='deleting' WHERE id=?1",
                [track],
            )
            .map_err(db)?;
        }
        bump(&tx, &work)?;
        tx.commit().map_err(db)?;
        self.step(Step::Marked)?;
        self.finish_deletion(id, &work, track)
    }

    /// Removes files first and rows last, so every step can run again.
    pub(super) fn finish_deletion(
        &mut self,
        id: i64,
        work: &str,
        track: Option<i64>,
    ) -> Result<()> {
        let target = match track {
            Some(track) => Target::Track(track),
            None => Target::Work(work.to_owned()),
        };
        let (_, tracks) = self.target_tracks(&target, true)?;
        for job in self.target_jobs(work, &target, &tracks)? {
            self.discard_job(job)?;
        }
        for &track in &tracks {
            let blobs: Vec<String> = self.all(
                "SELECT blob FROM media_segment WHERE track=?1",
                [track],
                |r| r.get(0),
            )?;
            for name in blobs {
                self.remove_blob(&name)?;
            }
        }
        self.step(Step::Removed)?;
        let tx = self.db.transaction().map_err(db)?;
        for track in &tracks {
            // Segments, gaps and links go with the track.
            tx.execute("DELETE FROM media_track WHERE id=?1", [track])
                .map_err(db)?;
        }
        if track.is_none() {
            // Only what delete() marked: never a run started since.
            tx.execute(
                "DELETE FROM work_marker WHERE work=?1 AND (run IS NULL OR run IN
                   (SELECT id FROM media_run WHERE work=?1 AND state='deleting'))",
                [work],
            )
            .map_err(db)?;
            tx.execute(
                "DELETE FROM media_run WHERE work=?1 AND state='deleting'",
                [work],
            )
            .map_err(db)?;
        }
        tx.execute("DELETE FROM media_deletion WHERE id=?1", [id])
            .map_err(db)?;
        tx.commit().map_err(db)
    }

    /// The session and track IDs a target covers: live tracks, or with
    /// `deleting` only the tracks a deletion marked, so finishing it later
    /// never reaches footage recorded since.
    fn target_tracks(&self, target: &Target, deleting: bool) -> Result<(String, Vec<i64>)> {
        match target {
            Target::Work(work) => {
                let tracks = self.all(
                    "SELECT t.id FROM media_run r JOIN media_track t ON t.run=r.id
                     WHERE r.work=?1 AND IIF(?2, r.state='deleting', t.state='live')
                     ORDER BY t.id",
                    params![work, deleting],
                    |r| r.get(0),
                )?;
                Ok((work.clone(), tracks))
            }
            Target::Track(track) => {
                let work: Option<String> = self
                    .db
                    .query_row(
                        "SELECT r.work FROM media_track t JOIN media_run r ON r.id=t.run
                         WHERE t.id=?1 AND t.state=IIF(?2,'deleting','live')",
                        params![track, deleting],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db)?;
                match (work, deleting) {
                    (Some(work), _) => Ok((work, vec![*track])),
                    // Already gone: a restarted deletion only has rows left.
                    (None, true) => Ok((String::new(), Vec::new())),
                    (None, false) => Err("track"),
                }
            }
        }
    }

    /// Jobs whose results use the target: every job of a deleted session,
    /// or the jobs that map frames from a deleted track or are unfinished.
    fn target_jobs(&self, work: &str, target: &Target, tracks: &[i64]) -> Result<Vec<i64>> {
        let mut jobs: Vec<i64> = match target {
            Target::Work(_) => self.all("SELECT id FROM edit_job WHERE work=?1", [work], |r| {
                r.get(0)
            })?,
            // A render still under way may hold the track's footage before
            // it records any span, so it goes too.
            Target::Track(_) => {
                let mut jobs = self.all(
                    "SELECT id FROM edit_job WHERE work=?1
                     AND state IN ('queued','planning','rendering','verifying')",
                    [work],
                    |r| r.get::<_, i64>(0),
                )?;
                for track in tracks {
                    jobs.extend(self.all(
                        "SELECT DISTINCT job FROM edit_span WHERE track=?1",
                        [track],
                        |r| r.get::<_, i64>(0),
                    )?);
                }
                jobs
            }
        };
        jobs.sort_unstable();
        jobs.dedup();
        Ok(jobs)
    }

    /// Every row of a query, mapped.
    pub(super) fn all<T>(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut stmt = self.db.prepare_cached(sql).map_err(db)?;
        stmt.query_map(params, map)
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }

    // ---- blobs ----

    /// The path of one of our files. Any other name is refused, so a
    /// tampered index never reaches outside the directory.
    pub(super) fn blob_path(&self, name: &str, ext: &str) -> Result<PathBuf> {
        if !is_blob_name(name) {
            return Err("damaged");
        }
        Ok(self.dir.join(format!("{name}.{ext}")))
    }

    /// A name that is not ours has no file of ours to remove.
    pub(super) fn remove_blob(&self, name: &str) -> Result<()> {
        match self.blob_path(name, BLOB) {
            Ok(path) => remove(&path),
            Err(_) => Ok(()),
        }
    }

    /// Writes a sealed blob under a fresh opaque name and makes it durable.
    /// Nothing refers to it until the caller commits the index row.
    fn store_blob(
        &self,
        owner: Owner,
        body: &[u8],
        pieces: &[&[u8]],
    ) -> Result<(String, u64, Reservation)> {
        let data_len: u64 = pieces.iter().map(|p| p.len() as u64).sum();
        let chunks = data_len.div_ceil(CHUNK as u64);
        let mut header = Vec::with_capacity(14 + body.len());
        header.push(VERSION);
        header.push(owner.kind());
        header.extend_from_slice(&data_len.to_le_bytes());
        header.extend_from_slice(&(CHUNK as u32).to_le_bytes());
        header.extend_from_slice(body);
        let total = blob_len(header.len() as u64, data_len);
        let reservation = self.reserve(total)?;
        self.step(Step::Reserved)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "random")?;
        let name = hex(&random);
        let temp = self.blob_path(&name, PART)?;
        let path = self.blob_path(&name, BLOB)?;
        let result = (|| {
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(io)?;
            file.write_all(MAGIC).map_err(io)?;
            let sealed = self.seal_chunk(owner, 0, chunks == 0, &header)?;
            file.write_all(
                &u32::try_from(sealed.len())
                    .map_err(|_| "range")?
                    .to_le_bytes(),
            )
            .map_err(io)?;
            file.write_all(&sealed).map_err(io)?;
            let mut buf = Vec::with_capacity(CHUNK.min(data_len as usize));
            let mut index = 1u32;
            for piece in pieces {
                let mut piece = *piece;
                while !piece.is_empty() {
                    let take = (CHUNK - buf.len()).min(piece.len());
                    buf.extend_from_slice(&piece[..take]);
                    piece = &piece[take..];
                    if buf.len() == CHUNK {
                        let last = u64::from(index) == chunks;
                        file.write_all(&self.seal_chunk(owner, index, last, &buf)?)
                            .map_err(io)?;
                        index += 1;
                        buf.clear();
                    }
                }
            }
            if !buf.is_empty() {
                file.write_all(&self.seal_chunk(owner, index, true, &buf)?)
                    .map_err(io)?;
            }
            self.step(Step::Written)?;
            file.sync_all().map_err(io)?;
            self.step(Step::Synced)?;
            drop(file);
            fs::rename(&temp, &path).map_err(io)?;
            self.step(Step::Renamed)?;
            sync_dir(&self.dir)?;
            self.step(Step::DirSynced)
        })();
        match result {
            Ok(()) => Ok((name, total, reservation)),
            // A simulated crash leaves its files for recovery to find.
            Err("crash") => Err("crash"),
            Err(err) => {
                let _ = fs::remove_file(&temp);
                let _ = fs::remove_file(&path);
                Err(err)
            }
        }
    }

    fn seal_chunk(&self, owner: Owner, index: u32, last: bool, msg: &[u8]) -> Result<Vec<u8>> {
        seal(&self.cipher, &self.chunk_aad(owner, index, last), msg)
    }

    fn chunk_aad(&self, owner: Owner, index: u32, last: bool) -> Vec<u8> {
        let mut aad = Vec::with_capacity(128);
        aad.extend_from_slice(b"hhh:media:blob:1\0");
        aad.extend_from_slice(self.service.as_bytes());
        aad.push(0);
        aad.extend_from_slice(self.project.as_bytes());
        aad.push(owner.kind());
        match owner {
            Owner::Segment {
                track,
                generation,
                seq,
            } => {
                aad.extend_from_slice(&track.to_le_bytes());
                aad.extend_from_slice(&generation.to_le_bytes());
                aad.extend_from_slice(&seq.to_le_bytes());
            }
            Owner::Output { job } => aad.extend_from_slice(&job.to_le_bytes()),
        }
        aad.extend_from_slice(&index.to_le_bytes());
        aad.push(u8::from(last));
        aad
    }

    /// Opens a blob and authenticates its header. A size that differs from
    /// the index, a foreign owner or a bad tag is `damaged`; a failing read
    /// is `storage`, never `damaged`.
    pub(super) fn open_blob(&self, name: &str, owner: Owner, expected: u64) -> Result<Blob> {
        let mut file = match File::open(self.blob_path(name, BLOB)?) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err("missing"),
            Err(err) => return Err(io(err)),
        };
        let len = file.metadata().map_err(io)?.len();
        if len != expected {
            return Err("damaged");
        }
        let mut lead = [0u8; 12];
        file.read_exact(&mut lead).map_err(read_err)?;
        if &lead[..8] != MAGIC {
            return Err("damaged");
        }
        let sealed_len = u32::from_le_bytes(lead[8..].try_into().map_err(|_| "damaged")?) as usize;
        if !(NONCE + TAG..=HEADER_MAX).contains(&sealed_len) {
            return Err("damaged");
        }
        let mut sealed = vec![0u8; sealed_len];
        file.read_exact(&mut sealed).map_err(read_err)?;
        let data_start = 12 + sealed_len as u64;
        let has_data = len > data_start;
        let header = unseal(&self.cipher, &self.chunk_aad(owner, 0, !has_data), &sealed)?;
        let mut cursor = Cursor(&header);
        if cursor.u8()? != VERSION || cursor.u8()? != owner.kind() {
            return Err("damaged");
        }
        let data_len = cursor.u64()?;
        let chunk = u64::from(cursor.u32()?);
        if chunk == 0
            || chunk > HEADER_MAX as u64
            || blob_len_with(header.len() as u64, data_len, chunk) != len
        {
            return Err("damaged");
        }
        let body = cursor.0.to_vec();
        Ok(Blob {
            file,
            body,
            data_len,
            chunk,
            data_start,
        })
    }

    /// Decrypts the chunks covering `[offset, offset + len)` of a blob's data.
    pub(super) fn read_data(
        &self,
        blob: &mut Blob,
        owner: Owner,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>> {
        let end = offset.checked_add(len).ok_or("range")?;
        if end > blob.data_len {
            return Err("range");
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let chunks = blob.data_len.div_ceil(blob.chunk);
        let first = offset / blob.chunk;
        let last = (end - 1) / blob.chunk;
        let mut out = Vec::with_capacity(usize::try_from(len).map_err(|_| "range")?);
        let mut sealed = Vec::new();
        for index in first..=last {
            let at = index * blob.chunk;
            let size = blob.chunk.min(blob.data_len - at);
            blob.file
                .seek(SeekFrom::Start(
                    blob.data_start + index * (blob.chunk + (NONCE + TAG) as u64),
                ))
                .map_err(io)?;
            sealed.resize((size as usize) + NONCE + TAG, 0);
            blob.file.read_exact(&mut sealed).map_err(read_err)?;
            let index32 = u32::try_from(index + 1).map_err(|_| "damaged")?;
            let plain = unseal(
                &self.cipher,
                &self.chunk_aad(owner, index32, index + 1 == chunks),
                &sealed,
            )?;
            let from = offset.max(at) - at;
            let to = end.min(at + size) - at;
            out.extend_from_slice(&plain[from as usize..to as usize]);
        }
        Ok(out)
    }

    // ---- sealed row details ----

    fn row_aad(&self, table: &str, keys: &[u8]) -> Vec<u8> {
        [
            b"hhh:media:row:1\0".as_slice(),
            self.service.as_bytes(),
            b"\0",
            self.project.as_bytes(),
            b"\0",
            table.as_bytes(),
            b"\0",
            keys,
        ]
        .concat()
    }

    fn seal_row<T: Serialize>(&self, table: &str, keys: &[&[u8]], value: &T) -> Result<Vec<u8>> {
        let msg = serde_json::to_vec(value).map_err(|_| "encode")?;
        seal(&self.cipher, &self.row_aad(table, &keys.concat()), &msg)
    }

    fn unseal_row<T: DeserializeOwned>(
        &self,
        table: &str,
        keys: &[&[u8]],
        sealed: &[u8],
    ) -> Result<T> {
        let msg = unseal(&self.cipher, &self.row_aad(table, &keys.concat()), sealed)?;
        serde_json::from_slice(&msg).map_err(|_| "damaged")
    }
}

/// Run, generation, start, end, track state, run state, session.
type TrackRow = (i64, i64, i64, Option<i64>, String, String, String);
/// Session, revision, plan, settings tag, sealed settings, state, progress, output.
type JobRow = (String, i64, u32, Vec<u8>, Vec<u8>, String, i64, Option<i64>);

/// An open blob with its authenticated header.
pub(super) struct Blob {
    file: File,
    /// The header after the common prefix.
    pub(super) body: Vec<u8>,
    pub(super) data_len: u64,
    chunk: u64,
    data_start: u64,
}

/// Magic, length and the sealed header of a result blob.
const OUTPUT_HEAD: u64 = 12 + (OUTPUT_HEADER + NONCE + TAG) as u64;
/// Version, owner kind, data length and chunk size.
const OUTPUT_HEADER: usize = 14;

/// A job's result being written: full chunks are sealed and written as
/// they fill, the last one when it is known to be last. Each chunk is
/// reserved before it is written. Dropped unfinished, its file goes.
pub struct OutputWriter<'a> {
    store: &'a Store,
    job: i64,
    name: String,
    file: Option<File>,
    buf: Vec<u8>,
    index: u32,
    data_len: u64,
    reservation: Reservation,
    /// A simulated crash leaves its files for recovery.
    keep: bool,
}

impl OutputWriter<'_> {
    pub fn write(&mut self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            if self.buf.len() == CHUNK {
                self.flush(false)?;
            }
            let take = (CHUNK - self.buf.len()).min(bytes.len());
            self.buf.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            self.data_len += take as u64;
        }
        Ok(())
    }

    fn flush(&mut self, last: bool) -> Result<()> {
        let owner = Owner::Output { job: self.job };
        let sealed = self.store.seal_chunk(owner, self.index, last, &self.buf)?;
        let more = self.store.reserve(sealed.len() as u64)?;
        self.reservation.absorb(more);
        self.file
            .as_mut()
            .ok_or("output")?
            .write_all(&sealed)
            .map_err(io)?;
        self.index = self.index.checked_add(1).ok_or("range")?;
        self.buf.clear();
        Ok(())
    }

    /// Seals the rest and the header, then makes the blob durable under its
    /// own name, refused like [`Store::commit_output`] once the job is stale.
    /// Nothing refers to it until [`Store::commit_output`].
    pub fn finish(mut self) -> Result<FinishedOutput> {
        let result = self.seal_and_sync();
        match result {
            Ok(path) => {
                self.file = None;
                Ok(FinishedOutput {
                    job: self.job,
                    name: std::mem::take(&mut self.name),
                    len: blob_len(OUTPUT_HEADER as u64, self.data_len),
                    data_len: self.data_len,
                    path,
                    _reservation: self.reservation.take(),
                })
            }
            Err(err) => {
                self.keep = err == "crash";
                Err(err)
            }
        }
    }

    fn seal_and_sync(&mut self) -> Result<PathBuf> {
        if !self.buf.is_empty() {
            self.flush(true)?;
        }
        let owner = Owner::Output { job: self.job };
        let mut header = Vec::with_capacity(OUTPUT_HEADER);
        header.push(VERSION);
        header.push(owner.kind());
        header.extend_from_slice(&self.data_len.to_le_bytes());
        header.extend_from_slice(&(CHUNK as u32).to_le_bytes());
        let sealed = self
            .store
            .seal_chunk(owner, 0, self.data_len == 0, &header)?;
        let mut file = self.file.take().ok_or("output")?;
        file.seek(SeekFrom::Start(0)).map_err(io)?;
        file.write_all(MAGIC).map_err(io)?;
        file.write_all(&(sealed.len() as u32).to_le_bytes())
            .map_err(io)?;
        file.write_all(&sealed).map_err(io)?;
        self.store.step(Step::Written)?;
        file.sync_all().map_err(io)?;
        self.store.step(Step::Synced)?;
        drop(file);
        // A result whose job or footage was deleted meanwhile never gets a
        // blob name.
        check_job(&self.store.db, self.job)?;
        let path = self.store.blob_path(&self.name, BLOB)?;
        fs::rename(self.store.blob_path(&self.name, PART)?, &path).map_err(io)?;
        self.store.step(Step::Renamed)?;
        sync_dir(&self.store.dir)?;
        self.store.step(Step::DirSynced)?;
        Ok(path)
    }
}

impl Drop for OutputWriter<'_> {
    fn drop(&mut self) {
        if self.name.is_empty() || self.keep {
            return;
        }
        self.file = None;
        for ext in [PART, BLOB] {
            if let Ok(path) = self.store.blob_path(&self.name, ext) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// A result written in full and durable, not yet committed. Its file goes
/// when it is dropped uncommitted, so a refused or lost render leaves
/// nothing behind; recovery finds it after a crash.
pub struct FinishedOutput {
    job: i64,
    name: String,
    len: u64,
    data_len: u64,
    path: PathBuf,
    _reservation: Reservation,
}

impl FinishedOutput {
    /// Plaintext length.
    pub fn data_len(&self) -> u64 {
        self.data_len
    }
}

impl Drop for FinishedOutput {
    fn drop(&mut self) {
        if !self.name.is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) struct SampleMeta {
    pts: Us,
    duration: Us,
    offset: u64,
    len: u32,
    key: bool,
}

pub(super) struct SegmentHeader {
    pub(super) span: Span,
    format: Vec<u8>,
    samples: Vec<SampleMeta>,
}

pub(super) fn parse_segment(body: &[u8]) -> Result<SegmentHeader> {
    let mut cursor = Cursor(body);
    let span = Span::new(cursor.i64()?, cursor.i64()?).ok_or("damaged")?;
    let format_len = cursor.u32()? as usize;
    let format = cursor.take(format_len)?.to_vec();
    let count = cursor.u32()? as usize;
    if count > cursor.0.len() / 21 {
        return Err("damaged");
    }
    let mut samples = Vec::with_capacity(count);
    let mut offset = 0u64;
    for _ in 0..count {
        let pts = cursor.i64()?;
        let duration = cursor.i64()?;
        let len = cursor.u32()?;
        let key = cursor.u8()? != 0;
        samples.push(SampleMeta {
            pts,
            duration,
            offset,
            len,
            key,
        });
        offset += u64::from(len);
    }
    if !cursor.0.is_empty() {
        return Err("damaged");
    }
    Ok(SegmentHeader {
        span,
        format,
        samples,
    })
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.0.len() < n {
            return Err("damaged");
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| "damaged")?,
        ))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| "damaged")?,
        ))
    }
    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| "damaged")?,
        ))
    }
}

const INDEXES: &str = "
CREATE TABLE IF NOT EXISTS media_index(
  track INTEGER NOT NULL REFERENCES media_track ON DELETE CASCADE,
  seq INTEGER NOT NULL, data BLOB NOT NULL, PRIMARY KEY(track, seq));
";

/// Every ID is `AUTOINCREMENT`: a deleted row's ID never comes back, so a
/// blob's owner in its chunk binding, a stale confirmation or a late render
/// can never name a newer track, job or result.
const TABLES: &str = "
CREATE TABLE media_meta(key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE media_run(id INTEGER PRIMARY KEY AUTOINCREMENT, work TEXT NOT NULL, run_order INTEGER NOT NULL,
  state TEXT NOT NULL, detail BLOB NOT NULL, UNIQUE(work, run_order));
CREATE TABLE media_track(id INTEGER PRIMARY KEY AUTOINCREMENT,
  run INTEGER NOT NULL REFERENCES media_run ON DELETE CASCADE,
  generation INTEGER NOT NULL, ordinal INTEGER NOT NULL, start_us INTEGER NOT NULL,
  end_us INTEGER, state TEXT NOT NULL, detail BLOB NOT NULL, UNIQUE(run, ordinal));
CREATE TABLE media_segment(id INTEGER PRIMARY KEY AUTOINCREMENT,
  track INTEGER NOT NULL REFERENCES media_track ON DELETE CASCADE,
  generation INTEGER NOT NULL, seq INTEGER NOT NULL,
  start_us INTEGER NOT NULL, end_us INTEGER NOT NULL, blob TEXT NOT NULL UNIQUE,
  byte_len INTEGER NOT NULL, codec TEXT NOT NULL, timebase INTEGER NOT NULL,
  samples INTEGER NOT NULL, UNIQUE(track, generation, seq));
CREATE INDEX media_segment_time ON media_segment(track, generation, start_us);
CREATE TABLE media_gap(id INTEGER PRIMARY KEY AUTOINCREMENT,
  run INTEGER NOT NULL REFERENCES media_run ON DELETE CASCADE,
  track INTEGER REFERENCES media_track ON DELETE CASCADE,
  start_us INTEGER NOT NULL, end_us INTEGER NOT NULL, reason TEXT NOT NULL);
CREATE INDEX media_gap_run ON media_gap(run, track, start_us);
CREATE TABLE work_marker(id INTEGER PRIMARY KEY AUTOINCREMENT, work TEXT NOT NULL, row INTEGER NOT NULL,
  run INTEGER REFERENCES media_run ON DELETE SET NULL, observed_us INTEGER,
  committed_at INTEGER NOT NULL, source TEXT NOT NULL, basis TEXT NOT NULL,
  UNIQUE(work, row));
CREATE TABLE media_link(marker INTEGER NOT NULL REFERENCES work_marker ON DELETE CASCADE,
  track INTEGER NOT NULL REFERENCES media_track ON DELETE CASCADE,
  basis TEXT, revision INTEGER NOT NULL, PRIMARY KEY(marker, track));
CREATE INDEX media_link_track ON media_link(track);
CREATE TABLE work_revision(work TEXT PRIMARY KEY, revision INTEGER NOT NULL);
CREATE TABLE edit_job(id INTEGER PRIMARY KEY AUTOINCREMENT, work TEXT NOT NULL,
  input_revision INTEGER NOT NULL, plan_version INTEGER NOT NULL,
  settings_mac BLOB NOT NULL, settings BLOB NOT NULL, state TEXT NOT NULL,
  progress INTEGER NOT NULL, output INTEGER,
  UNIQUE(work, input_revision, plan_version, settings_mac));
CREATE TABLE edit_span(job INTEGER NOT NULL REFERENCES edit_job ON DELETE CASCADE,
  output_start INTEGER NOT NULL, lane INTEGER NOT NULL, output_end INTEGER NOT NULL,
  track INTEGER NOT NULL, segment INTEGER,
  source_start_us INTEGER NOT NULL, source_end_us INTEGER NOT NULL,
  PRIMARY KEY(job, output_start, lane));
CREATE INDEX edit_span_track ON edit_span(track);
CREATE TABLE media_output(id INTEGER PRIMARY KEY AUTOINCREMENT, job INTEGER NOT NULL,
  blob TEXT NOT NULL UNIQUE, byte_len INTEGER NOT NULL);
CREATE TABLE media_deletion(id INTEGER PRIMARY KEY AUTOINCREMENT, work TEXT NOT NULL, track INTEGER);
";

pub(super) fn insert_gap(
    tx: &Connection,
    run: i64,
    track: Option<i64>,
    span: Span,
    reason: GapReason,
) -> Result<i64> {
    let work: Option<String> = tx
        .query_row("SELECT work FROM media_run WHERE id=?1", [run], |r| {
            r.get(0)
        })
        .optional()
        .map_err(db)?;
    let work = work.ok_or("run")?;
    if let Some(track) = track {
        let owned: Option<i64> = tx
            .query_row("SELECT run FROM media_track WHERE id=?1", [track], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db)?;
        if owned != Some(run) {
            return Err("track");
        }
    }
    tx.execute(
        "INSERT INTO media_gap(run,track,start_us,end_us,reason) VALUES(?1,?2,?3,?4,?5)",
        params![run, track, span.start, span.end, text(&reason)],
    )
    .map_err(db)?;
    let id = tx.last_insert_rowid();
    bump(tx, &work)?;
    Ok(id)
}

/// A job's result may be stored only while the job exists, nothing in its
/// session is being deleted and every span names a live track of that
/// session. Returns the job's current result.
fn check_job(tx: &Connection, job: i64) -> Result<Option<i64>> {
    let row: Option<(String, Option<i64>)> = tx
        .query_row("SELECT work,output FROM edit_job WHERE id=?1", [job], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(db)?;
    let (work, output) = row.ok_or("job")?;
    let stale: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM media_deletion WHERE work=?2)
                 OR EXISTS(SELECT 1 FROM edit_span s WHERE s.job=?1 AND NOT EXISTS(
                      SELECT 1 FROM media_track t JOIN media_run r ON r.id=t.run
                      WHERE t.id=s.track AND t.state='live'
                        AND r.work=?2 AND r.state<>'deleting'))",
            params![job, work],
            |r| r.get(0),
        )
        .map_err(db)?;
    if stale { Err("stale") } else { Ok(output) }
}

pub(super) fn bump(tx: &Connection, work: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO work_revision(work,revision) VALUES(?1,1)
         ON CONFLICT(work) DO UPDATE SET revision=revision+1",
        [work],
    )
    .map_err(db)?;
    Ok(())
}

fn blob_len(header: u64, data: u64) -> u64 {
    blob_len_with(header, data, CHUNK as u64)
}

/// Magic, length, sealed header, then each sealed chunk.
fn blob_len_with(header: u64, data: u64, chunk: u64) -> u64 {
    let overhead = (NONCE + TAG) as u64;
    12 + header + overhead + data.div_ceil(chunk) * overhead + data
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    out.extend_from_slice(
        &u32::try_from(bytes.len())
            .map_err(|_| "range")?
            .to_le_bytes(),
    );
    out.extend_from_slice(bytes);
    Ok(())
}

fn mac(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let mut h = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).expect("valid HMAC key size");
    h.update(data);
    h.finalize().into_bytes().into()
}

/// `nonce || ciphertext || tag` with a fresh random nonce.
fn seal(cipher: &Aes256Gcm, aad: &[u8], msg: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE];
    getrandom::fill(&mut nonce).map_err(|_| "random")?;
    let body = cipher
        .encrypt(&nonce.into(), Payload { msg, aad })
        .map_err(|_| "encrypt")?;
    let mut out = Vec::with_capacity(NONCE + body.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&body);
    Ok(out)
}

fn unseal(cipher: &Aes256Gcm, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
    let (nonce, msg) = sealed.split_first_chunk::<NONCE>().ok_or("damaged")?;
    cipher
        .decrypt(nonce.into(), Payload { msg, aad })
        .map_err(|_| "damaged")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn text<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        _ => String::new(),
    }
}

fn parse<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(text.to_owned())).map_err(|_| "damaged")
}

fn int(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| "range")
}

fn uint(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| "damaged")
}

pub(super) fn db(err: rusqlite::Error) -> &'static str {
    match err.sqlite_error_code() {
        Some(ErrorCode::DiskFull) => "disk",
        _ => "storage",
    }
}

fn io(err: std::io::Error) -> &'static str {
    match err.kind() {
        std::io::ErrorKind::StorageFull => "disk",
        _ => "storage",
    }
}

/// A blob shorter than its checked size is damaged; any other read failure
/// is the device's, so recovery stops instead of discarding the footage.
fn read_err(err: std::io::Error) -> &'static str {
    if err.kind() == std::io::ErrorKind::UnexpectedEof {
        "damaged"
    } else {
        io(err)
    }
}

/// Removes a file; one that is already gone counts as removed.
pub(super) fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io(err)),
    }
}

/// Makes a rename durable. Windows has no directory handle for this; NTFS
/// journals the rename itself.
fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir).and_then(|d| d.sync_all()).map_err(io)?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stats = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: NUL-terminated path and writable output, read only after success.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    Some(u64::from(stats.f_bavail).saturating_mul(stats.f_frsize))
}

#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0;
    // SAFETY: path is terminated; the two unused outputs are optional.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(bytes)
}

/// Unknown here: only the project limit applies.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}
