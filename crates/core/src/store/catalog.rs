//! Private, disposable index plus a separate append-only event ledger.
//! Attach both under SQLite's rollback journal for atomic state/event updates.
use super::{Result, cipher, mac, seal, storage, unseal};
use crate::scope::{FileCounts, InventoryPage, Opened, Scope};
use crate::watch::fallback::Action;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[path = "local_formats.rs"]
mod local_formats;
use local_formats::Local;
pub use local_formats::LocalPolicy;

pub(crate) static IO: Mutex<()> = Mutex::new(());
#[derive(Clone, Serialize, Deserialize)]
pub struct Policy {
    pub enabled: bool,
    pub skip: bool,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            skip: true,
        }
    }
}
#[path = "catalog_analysis.rs"]
mod analysis;
pub(crate) use analysis::Analysis;

#[derive(Serialize, Deserialize)]
pub(crate) struct Entry {
    baseline_at: Option<u64>,
    path: String,
    id: String,
    parent: String,
    pub(crate) size: u64,
    #[serde(with = "file_time")]
    modified: std::time::SystemTime,
    hash: Option<[u8; 32]>,
    /// Local detail read from the same bytes as `hash`. Never serialized.
    #[serde(skip)]
    local: Option<Result<crate::local::Basis>>,
    #[serde(skip)]
    pending: Option<analysis::Pending>,
}
/// File times before 1970 (old archives, FAT/ZIP defaults, time zone shifts)
/// are valid on every supported file system. serde's own `SystemTime` format
/// rejects them, which used to fail the whole index. Times from 1970 on keep
/// serde's exact bytes so existing indexes are reused unchanged. Earlier times
/// use separate field names that older builds reject as unknown, so they
/// rebuild the index instead of misreading it.
mod file_time {
    use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
    use serde::ser::{SerializeStruct, Serializer};
    use std::fmt;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const AFTER: [&str; 2] = ["secs_since_epoch", "nanos_since_epoch"];
    const BEFORE: [&str; 2] = ["secs_before_epoch", "nanos_before_epoch"];
    const FIELDS: &[&str] = &[AFTER[0], AFTER[1], BEFORE[0], BEFORE[1]];

    pub(super) fn serialize<S: Serializer>(time: &SystemTime, s: S) -> Result<S::Ok, S::Error> {
        let (names, offset) = match time.duration_since(UNIX_EPOCH) {
            Ok(offset) => (AFTER, offset),
            Err(before) => (BEFORE, before.duration()),
        };
        let mut out = s.serialize_struct("SystemTime", 2)?;
        out.serialize_field(names[0], &offset.as_secs())?;
        out.serialize_field(names[1], &offset.subsec_nanos())?;
        out.end()
    }

    fn time<E: de::Error>(before: bool, secs: u64, nanos: u32) -> Result<SystemTime, E> {
        if nanos >= 1_000_000_000 {
            return Err(E::custom("file time nanoseconds out of range"));
        }
        let offset = Duration::new(secs, nanos);
        if before {
            UNIX_EPOCH.checked_sub(offset)
        } else {
            UNIX_EPOCH.checked_add(offset)
        }
        .ok_or_else(|| E::custom("file time out of range"))
    }

    struct Time;
    impl<'de> Visitor<'de> for Time {
        type Value = SystemTime;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a file time")
        }
        // serde's compact form for times from 1970 on.
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<SystemTime, A::Error> {
            let secs = seq
                .next_element()?
                .ok_or_else(|| de::Error::invalid_length(0, &self))?;
            let nanos = seq
                .next_element()?
                .ok_or_else(|| de::Error::invalid_length(1, &self))?;
            if seq.next_element::<de::IgnoredAny>()?.is_some() {
                return Err(de::Error::invalid_length(3, &self));
            }
            time(false, secs, nanos)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SystemTime, A::Error> {
            let (mut secs, mut nanos, mut before) = (None, None, None);
            while let Some(name) = map.next_key::<String>()? {
                let Some(i) = FIELDS.iter().position(|f| *f == name) else {
                    return Err(de::Error::unknown_field(&name, FIELDS));
                };
                let side = i >= 2;
                if before.is_some_and(|b| b != side) {
                    return Err(de::Error::custom("mixed file time fields"));
                }
                before = Some(side);
                if i % 2 == 0 {
                    if secs.replace(map.next_value::<u64>()?).is_some() {
                        return Err(de::Error::duplicate_field(FIELDS[i]));
                    }
                } else if nanos.replace(map.next_value::<u32>()?).is_some() {
                    return Err(de::Error::duplicate_field(FIELDS[i]));
                }
            }
            let before = before.unwrap_or(false);
            let names = if before { BEFORE } else { AFTER };
            time(
                before,
                secs.ok_or_else(|| de::Error::missing_field(names[0]))?,
                nanos.ok_or_else(|| de::Error::missing_field(names[1]))?,
            )
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<SystemTime, D::Error> {
        d.deserialize_struct("SystemTime", FIELDS, Time)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Creation {
    // A confirmed arrival without proof of a new file (e.g. an
    // undirected rename, or discovery in an arriving directory).
    Arrival,
    AfterRemoval,
    None,
    Hint,
    DuringWatch,
    BeforeWatch,
}
impl Creation {
    /// Classify a create notification from the file's creation (birth) and
    /// modification times. A modification time later than `now` (clock skew,
    /// extracted archives, a wrong camera clock) says nothing about when the
    /// file was written, so only the creation time decides. `observe` then
    /// skips a `BeforeWatch` notification only while the file still matches
    /// its stored baseline (and, for a future time, only when the notification
    /// arrives after that baseline); any difference is logged as before.
    pub(crate) fn of(
        birth: Option<std::time::SystemTime>,
        modified: std::time::SystemTime,
        started: std::time::SystemTime,
        now: std::time::SystemTime,
    ) -> Self {
        match birth {
            Some(t) if t >= started => Self::DuringWatch,
            Some(_) if modified < started || modified > now => Self::BeforeWatch,
            _ => Self::Hint,
        }
    }
}

pub(crate) struct Catalog {
    pub quiet: bool,
    recovering: bool,
    /// Some folder could not be listed, so a file missing together with its
    /// folder is not known to be deleted.
    pub unlisted: bool,
    pub cancel: Arc<AtomicBool>,
    selection: u64,
    db: Connection,
    key: [u8; 32],
    scope_id: [u8; 32],
    pub policy: Policy,
    warm: Vec<String>,
    generation: i64,
    // Only previously unseen paths from the current live full scan.
    // A delayed directory or child hint can still confirm their arrival.
    provisional: std::collections::HashSet<[u8; 32]>,
    budget: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub suggested: u64,
    pub bytes: u128,
    local: Option<Local>,
    // Folders looked up during the current transaction only.
    #[cfg(windows)]
    absent: std::cell::RefCell<std::collections::HashMap<PathBuf, bool>>,
}
/// The catalog version a local basis belongs to: identity, size and time.
fn version(e: &Entry) -> [u8; 32] {
    let (after, t) = match e.modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (1u8, d),
        Err(before) => (0, before.duration()),
    };
    let mut h = Sha256::new();
    h.update((e.id.len() as u64).to_le_bytes());
    h.update(e.id.as_bytes());
    h.update(e.size.to_le_bytes());
    h.update([after]);
    h.update(t.as_nanos().to_le_bytes());
    h.finalize().into()
}
fn shared_budget() -> std::sync::Arc<std::sync::atomic::AtomicU64> {
    use std::sync::{Arc, Weak, atomic::AtomicU64};
    static POOL: Mutex<Weak<AtomicU64>> = Mutex::new(Weak::new());
    let mut pool = POOL.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(b) = pool.upgrade() {
        return b;
    }
    let b = Arc::new(AtomicU64::new(64 * 1024 * 1024));
    *pool = Arc::downgrade(&b);
    b
}
pub(crate) fn now() -> u64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_millis() as u64
}
/// A value that cannot be written is a fault of that one value ("encode").
/// Keep it apart from "index", which means stored data could not be read.
fn encode(key: &[u8; 32], tag: &[u8], v: &impl Serialize) -> Result<Vec<u8>> {
    seal(
        &cipher(key),
        tag,
        &serde_json::to_vec(v).map_err(|_| "encode")?,
    )
}
fn decode<T: serde::de::DeserializeOwned>(key: &[u8; 32], tag: &[u8], data: &[u8]) -> Result<T> {
    serde_json::from_slice(&unseal(&cipher(key), tag, data)?).map_err(|_| "index")
}
/// Catalog files sit beside the project database. Open them through its
/// resolved folder, as [`super::database_path`] explains.
fn resolved(path: &Path) -> Result<PathBuf> {
    super::database_path(path).map_err(|_| "storage")
}
fn connection(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        resolved(path)?,
        rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    db.busy_timeout(Catalog::WRITER_WAIT).map_err(storage)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; CREATE TABLE IF NOT EXISTS config(k TEXT PRIMARY KEY,v BLOB NOT NULL); CREATE TABLE IF NOT EXISTS changes(id INTEGER PRIMARY KEY,v BLOB NOT NULL);").map_err(storage)?;
    Ok(db)
}
fn get<T: serde::de::DeserializeOwned>(
    db: &Connection,
    key: &[u8; 32],
    name: &str,
) -> Result<Option<T>> {
    db.query_row("SELECT v FROM config WHERE k=?", [name], |r| {
        r.get::<_, Vec<u8>>(0)
    })
    .optional()
    .map_err(storage)?
    .map(|v| decode(key, name.as_bytes(), &v))
    .transpose()
}
fn put(db: &Connection, key: &[u8; 32], name: &str, value: &impl Serialize) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO config VALUES(?,?)",
        params![name, encode(key, name.as_bytes(), value)?],
    )
    .map_err(storage)?;
    Ok(())
}
// The marker lives with the disposable inventory, never in a project file.
// It authorizes comparison only against the same scope and consent revision.
fn recording_tag(scope_id: &[u8; 32], revision: u64) -> [u8; 32] {
    mac(scope_id, &revision.to_le_bytes())
}
pub(crate) fn recording(
    path: &Path,
    scope: &Scope,
    key: &[u8; 32],
    active: bool,
    other: Option<bool>,
) -> Result<()> {
    let path = resolved(path)?;
    let db = connection(&path.with_extension("activity-index"))?;
    db.execute(
        "ATTACH DATABASE ? AS idx",
        [path.with_extension("inventory").to_str().ok_or("index")?],
    )
    .map_err(storage)?;
    if active {
        let policy = policy_for(&db, key, other)?;
        if policy.enabled {
            let tag = recording_tag(&scope_key(scope, key, &policy)?, selection(&db, key)?);
            db.execute("INSERT OR REPLACE INTO idx.recording VALUES(1,?)", [tag])
                .map_err(storage)?;
        }
    } else {
        db.execute("DELETE FROM idx.recording", [])
            .map_err(storage)?;
    }
    Ok(())
}
fn policy_for(db: &Connection, key: &[u8; 32], other: Option<bool>) -> Result<Policy> {
    let mut policy = get::<Policy>(db, key, "policy")?.unwrap_or_default();
    if let Some(enabled) = other {
        policy.enabled = enabled;
    }
    Ok(policy)
}

/// A change to the saved policy, exclusion preset or selected comparisons
/// invalidates an open recording dialog without modifying any setting.
pub fn recording_policy(path: &Path, key: &[u8; 32]) -> Result<(bool, u64)> {
    let db = connection(&path.with_extension("activity-index"))?;
    let tx = db.unchecked_transaction().map_err(storage)?;
    Ok((policy_for(&tx, key, None)?.enabled, selection(&tx, key)?))
}

fn scope_key(scope: &Scope, key: &[u8; 32], policy: &Policy) -> Result<[u8; 32]> {
    Ok(mac(
        key,
        &serde_json::to_vec(&(1, scope.verified_selection()?, policy)).map_err(|_| "index")?,
    ))
}
#[derive(Deserialize, Default)]
pub struct Query {
    #[serde(rename = "summaryOnly")]
    pub summary_only: Option<bool>,
    pub policy: Option<Policy>,
    pub reset: Option<bool>,
    pub before: Option<i64>,
    pub after: Option<i64>,
    pub through: Option<i64>,
    #[serde(rename = "pageOnly")]
    pub page_only: Option<bool>,
    pub from: Option<u64>,
    pub until: Option<u64>,
    pub session: Option<String>,
    pub kind: Option<String>,
    /// Replace the per-project choice of local formats.
    pub local: Option<LocalPolicy>,
    /// Erase one disabled format's private details without deleting its events.
    #[serde(rename = "eraseLocal")]
    pub erase_local: Option<String>,
    /// Count local-format candidates per folder from the inventory.
    #[serde(rename = "localCandidates")]
    pub local_candidates: Option<bool>,
}
impl Query {
    pub fn writes(&self) -> bool {
        self.erase_local.is_some()
            || self.policy.is_some()
            || self.local.is_some()
            || self.reset == Some(true)
    }
}
// Old clients could save unknown strings. They cannot grant permission
// to open any of the newly supported types on upgrade.
fn choices(db: &Connection, key: &[u8; 32]) -> Result<LocalPolicy> {
    let mut policy = get::<LocalPolicy>(db, key, "local")?.unwrap_or_default();
    policy
        .formats
        .retain(|f| matches!(f.as_str(), "txt" | "md" | "png" | "svg"));
    if let Some(extra) = get::<LocalPolicy>(db, key, "more-formats")? {
        policy.formats.extend(extra.formats);
    }
    Ok(policy)
}

fn selection(db: &Connection, key: &[u8; 32]) -> Result<u64> {
    Ok(get(db, key, "selection")?.unwrap_or_default())
}

pub(crate) fn optional_versions(
    path: &Path,
    key: &[u8; 32],
    live: bool,
) -> Result<Vec<&'static str>> {
    let path = path.with_extension("activity-index");
    if !path.try_exists().map_err(|_| "index")? {
        return Ok(Vec::new());
    }
    let db = Connection::open_with_flags(
        resolved(&path)?,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    // The other-file inventory holds an exclusive lock while syncing. The
    // default wait can occupy both live readers past the next save. Even
    // short retries add up across a burst. Never wait on this optional
    // check. No choice means no extra analysis. Recovery still waits.
    if cfg!(windows) && live {
        db.busy_timeout(std::time::Duration::ZERO)
            .map_err(storage)?;
    }
    db.execute_batch("PRAGMA trusted_schema=OFF")
        .map_err(storage)?;
    Ok(choices(&db, key)?
        .known()
        .into_iter()
        .filter(|f| crate::registry::version_only(f))
        .collect())
}
pub fn report(path: &Path, scope: &Scope, key: [u8; 32], q: Query) -> Result<Value> {
    let mut db = connection(&path.with_extension("activity-index"))?;
    if let Some(ext) = q.erase_local.as_deref() {
        if q.local.is_some()
            || q.policy.is_some()
            || q.reset == Some(true)
            || (!crate::registry::local_formats().contains(&ext)
                && !crate::registry::version_only(ext))
            || choices(&db, &key)?.known().contains(&ext)
        {
            return Err("invalid");
        }
        if crate::registry::version_only(ext) {
            if path.try_exists().map_err(|_| "index")? {
                super::Store::open(&resolved(path)?, scope.root(), key)?
                    .forget_optional(&[ext], true)?;
            }
        } else {
            local_formats::erase(&db, &key, ext)?;
        }
    } else if q.writes() {
        let cache = path.with_extension("inventory");
        // Policy keys partition the cache. Only an explicit reset discards it.
        if q.reset == Some(true) && cache.try_exists().map_err(|_| "index")? {
            std::fs::remove_file(cache).map_err(|_| "busy")?;
        }
        db.execute("DELETE FROM config WHERE k IN ('summary','warm')", [])
            .map_err(storage)?;
        // Serialize changes with readers. A reader observing the new version
        // ledger revision must never receive the old activity selection.
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)
            .map_err(storage)?;
        let next = selection(&tx, &key)?.checked_add(1).ok_or("limited")?;
        put(&tx, &key, "selection", &next)?;
        if let Some(p) = q.policy {
            put(&tx, &key, "policy", &p)?;
        }
        if let Some(l) = &q.local {
            let selected = l.known();
            let revoked: Vec<_> = choices(&tx, &key)?
                .known()
                .into_iter()
                .filter(|f| crate::registry::version_only(f) && !selected.contains(f))
                .collect();
            if !revoked.is_empty() && path.try_exists().map_err(|_| "index")? {
                super::Store::open(&resolved(path)?, scope.root(), key)?
                    .forget_optional(&revoked, false)?;
            }
            let (basic, extra) = selected
                .iter()
                .map(|f| f.to_string())
                .partition(|f| matches!(f.as_str(), "txt" | "md" | "png" | "svg"));
            put(&tx, &key, "local", &LocalPolicy { formats: basic })?;
            put(&tx, &key, "more-formats", &LocalPolicy { formats: extra })?;
        }
        tx.commit().map_err(storage)?;
        if let Some(l) = &q.local {
            // Turning a format off deletes its stored bases at once.
            let inventory = resolved(path)?.with_extension("inventory");
            if inventory.try_exists().map_err(|_| "index")? {
                db.execute(
                    "ATTACH DATABASE ? AS idx",
                    [inventory.to_str().ok_or("index")?],
                )
                .map_err(storage)?;
                let pruned = db
                    .execute_batch(local_formats::TABLE)
                    .map_err(storage)
                    .and_then(|()| local_formats::prune(&db, &key, &l.known()));
                db.execute_batch("DETACH DATABASE idx").map_err(storage)?;
                pruned?;
            }
        }
    }
    let policy = get::<Policy>(&db, &key, "policy")?.unwrap_or_default();
    let local = choices(&db, &key)?;
    let mut local = json!({"formats":local.known()});
    if q.local_candidates == Some(true) {
        local["candidates"] = local_formats::candidates(
            &resolved(path)?.with_extension("inventory"),
            &key,
            policy.skip,
        )?;
    }
    let id = scope_key(scope, &key, &policy)?;
    let summary = get::<([u8; 32], Value)>(&db, &key, "summary")?
        .filter(|(s, _)| s == &id)
        .map(|(_, v)| v);
    let mut rows = vec![];
    let mut totals = std::collections::BTreeMap::<String, u64>::new();
    let (mut plus, mut minus) = (0i128, 0i128);
    if q.summary_only == Some(true) {
        return Ok(
            json!({"policy":policy,"local":local,"summary":summary,"rows":[],"totals":{},"net":"0","plus":"0","minus":"0"}),
        );
    }
    let tx = db.unchecked_transaction().map_err(storage)?;
    let latest: i64 = tx
        .query_row("SELECT coalesce(max(id),0) FROM changes", [], |r| r.get(0))
        .map_err(storage)?;
    let page = q.page_only == Some(true)
        && q.before.is_some()
        && q.through.is_some_and(|n| (0..=latest).contains(&n));
    let after = q.after.filter(|n| !page && (0..=latest).contains(n));
    let mode = if page {
        "page"
    } else if after.is_some() {
        "delta"
    } else {
        "full"
    };
    let through = if page {
        q.through.unwrap_or(latest)
    } else {
        latest
    };
    let limit = if page {
        through.min(q.before.unwrap_or_default().saturating_sub(1))
    } else {
        through
    };
    let mut stmt = tx
        .prepare("SELECT id,v FROM changes WHERE id>? AND id<=? ORDER BY id DESC")
        .map_err(storage)?;
    let mut it = stmt
        .query(params![after.unwrap_or_default(), limit])
        .map_err(storage)?;
    #[cfg(test)]
    DECRYPTED.set(0);
    while let Some(row) = it.next().map_err(storage)? {
        let seq: i64 = row.get(0).map_err(storage)?;
        #[cfg(test)]
        DECRYPTED.set(DECRYPTED.get() + 1);
        let mut v: Value = decode(
            &key,
            &seq.to_le_bytes(),
            &row.get::<_, Vec<u8>>(1).map_err(storage)?,
        )?;
        let at = v["at"].as_u64().ok_or("index")?;
        if q.session.as_ref().is_some_and(|s| v["session"] != *s)
            || q.kind.as_ref().is_some_and(|s| v["kind"] != *s)
            || q.from.is_some_and(|t| at < t)
            || q.until.is_some_and(|t| at >= t)
        {
            continue;
        }
        *totals
            .entry(v["kind"].as_str().ok_or("index")?.into())
            .or_default() += 1;
        if let Some(d) = v["delta"].as_str() {
            let n = d.parse::<i128>().map_err(|_| "index")?;
            plus += n.max(0);
            minus -= n.min(0);
        }
        if rows.len() < 51 && seq < q.before.unwrap_or(i64::MAX) {
            v["seq"] = json!(seq);
            rows.push(v);
            if page && rows.len() == 51 {
                break;
            }
        }
    }
    Ok(
        json!({"through":through,"after":after,"mode":mode,"policy":policy,"local":local,"summary":summary,"rows":rows,"totals":totals,"plus":plus.to_string(),"minus":minus.to_string(),"net":(plus-minus).to_string()}),
    )
}
pub(crate) fn suggested(path: &Path) -> bool {
    path.components().any(|c| {
        [".git", "node_modules", ".cache", "__pycache__"]
            .iter()
            .any(|v| c.as_os_str().eq_ignore_ascii_case(v))
    })
}
// Contention must never look like an unsupported file or erase a live
// basis. Keep the checked handle, the global admission limits and the final
// stamp check. Both live edits and the initial inventory need a valid basis.
fn admit_detail<T>(cancel: &AtomicBool, reserve: impl Fn() -> Result<T>) -> Result<T> {
    use std::time::Duration;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        match reserve() {
            Err("reader_busy") => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

impl Catalog {
    pub fn open(path: &Path, scope: &Scope, key: [u8; 32]) -> Result<Self> {
        Self::open_for_session(path, scope, key, None)
    }
    pub(crate) fn open_for_session(
        path: &Path,
        scope: &Scope,
        key: [u8; 32],
        other: Option<bool>,
    ) -> Result<Self> {
        // The quarantine check and ATTACH below open these files with NOFOLLOW too.
        let path = &resolved(path)?;
        let cache = path.with_extension("inventory");
        // Quarantine only a malformed, disposable index. Never replace a busy database or the ledger.
        if cache.is_file()
            && let Err(rusqlite::Error::SqliteFailure(code, _)) = Connection::open_with_flags(
                &cache,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .and_then(|c| {
                c.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
                    r.get::<_, i64>(0)
                })
            })
            && matches!(
                code.code,
                rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt
            )
        {
            std::fs::rename(
                &cache,
                path.with_extension(format!("inventory-invalid-{}", now())),
            )
            .map_err(|_| "index")?;
        }
        let db = connection(&path.with_extension("activity-index"))?;
        let selection = selection(&db, &key)?;
        let policy = policy_for(&db, &key, other)?;
        let scope_id = scope_key(scope, &key, &policy)?;
        db.execute(
            "ATTACH DATABASE ? AS idx",
            [path.with_extension("inventory").to_str().ok_or("index")?],
        )
        .map_err(storage)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS idx.files(k BLOB PRIMARY KEY,identity BLOB,g INTEGER,v BLOB); CREATE INDEX IF NOT EXISTS idx.by_file ON files(identity,g); CREATE TABLE IF NOT EXISTS idx.pass(n INTEGER PRIMARY KEY AUTOINCREMENT);").map_err(storage)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS idx.recording(id INTEGER PRIMARY KEY,tag BLOB NOT NULL)",
        )
        .map_err(storage)?;
        let recovering = policy.enabled
            && db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM idx.recording WHERE id=1 AND tag=?)",
                    [recording_tag(&scope_id, selection)],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(storage)?;
        // A bounded page cache keeps random key inserts from repeatedly spilling
        // mid-batch. Keep rollback journals and synchronous commits on both DBs.
        db.execute_batch("PRAGMA idx.cache_size=-8192")
            .map_err(storage)?;
        let local = Local::new(&choices(&db, &key)?, &key);
        db.execute_batch(local_formats::TABLE).map_err(storage)?;
        local_formats::prune(&db, &key, local.as_ref().map_or(&[][..], |l| &l.formats))?;
        // Only this connection can promote old rows to the current scan.
        // Keep the new observation time separate from the authenticated snapshot.
        // No paths or file contents go into the transient membership table.
        db.execute_batch("CREATE TEMP TABLE verified(r INTEGER PRIMARY KEY, g INTEGER NOT NULL, at INTEGER NOT NULL)")
            .map_err(storage)?;
        db.execute("INSERT INTO idx.pass DEFAULT VALUES", [])
            .map_err(storage)?;
        let generation = db.last_insert_rowid();
        db.execute("DELETE FROM idx.pass WHERE n<?", [generation])
            .map_err(storage)?;
        Ok(Self {
            db,
            generation,
            provisional: Default::default(),
            #[cfg(windows)]
            absent: Default::default(),
            quiet: false,
            recovering,
            unlisted: false,
            selection,
            cancel: Arc::default(),
            warm: Vec::new(),
            key,
            scope_id,
            policy,
            budget: shared_budget(),
            suggested: 0,
            bytes: 0,
            local,
        })
    }
    // Only give the first page a head start. Never skip verification based on a cache hit.
    pub fn candidates(&self, scope: &Scope) -> Result<Vec<std::path::PathBuf>> {
        let Some((tag, paths)) = get::<([u8; 32], Vec<String>)>(&self.db, &self.key, "warm")?
        else {
            return Ok(vec![]);
        };
        if tag != self.scope_id {
            return Ok(vec![]);
        }
        Ok(paths
            .into_iter()
            .take(64)
            .map(|p| scope.root().join(p))
            .filter(|p| scope.approved(p).is_ok() && crate::scope::eligible(p))
            .collect())
    }
    /// `listed` means every folder was enumerated. `untracked` counts the files
    /// this pass could not open or save. Only a pass with both claims coverage:
    /// it alone may drop older rows and reuse its first documents on restart.
    pub fn summary(&self, counts: &FileCounts, listed: bool, untracked: usize) -> Result<()> {
        let complete = listed && untracked == 0;
        if complete && self.policy.enabled {
            // Preserve the inactive policy on an OFF scan. Clean stale entries in bounded batches.
            self.db
                .execute(
                    "DELETE FROM idx.files WHERE rowid IN (
                    SELECT f.rowid FROM idx.files f WHERE f.g<? AND NOT EXISTS (
                        SELECT 1 FROM temp.verified t WHERE t.r=f.rowid AND t.g=f.g
                    ) LIMIT 512
                )",
                    [self.generation],
                )
                .map_err(storage)?;
        }
        if complete {
            self.db
                .execute(
                    "DELETE FROM idx.local WHERE k NOT IN (SELECT k FROM idx.files)",
                    [],
                )
                .map_err(storage)?;
            put(&self.db, &self.key, "warm", &(self.scope_id, &self.warm))?;
        }
        put(
            &self.db,
            &self.key,
            "summary",
            &(
                self.scope_id,
                json!({"counts":counts,"at":now(),"complete":complete,"untracked":untracked,"suggested":self.suggested,"bytes":self.bytes.to_string()}),
            ),
        )
    }
    fn token(&self, path: &Path) -> Result<[u8; 32]> {
        Ok(mac(
            &self.scope_id,
            crate::scope::relative_key(path)?
                .as_os_str()
                .as_encoded_bytes(),
        ))
    }
    fn lookup(&self, k: &[u8]) -> Result<Option<Entry>> {
        let row = self
            .db
            .prepare_cached(
                "SELECT f.v,f.g,t.at FROM idx.files f LEFT JOIN temp.verified t ON t.r=f.rowid AND t.g=f.g
                 WHERE f.k=? AND (f.g=? OR t.r IS NOT NULL)",
            )
            .map_err(storage)?
            .query_row(params![k, self.generation], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                ))
            })
            .optional()
            .map_err(storage)?;
        let Some((v, g, at)) = row else {
            return Ok(None);
        };
        let mut e: Entry = decode(&self.key, k, &v)?;
        if g != self.generation {
            e.baseline_at = at.and_then(|n| n.try_into().ok());
        }
        Ok(Some(e))
    }
    #[allow(clippy::too_many_arguments)]
    fn entry(
        budget: &std::sync::atomic::AtomicU64,
        scope: &Scope,
        path: &Path,
        mut file: Opened,
        live: bool,
        hash: bool,
        mut directory: Option<&mut crate::scope::PageDirectory>,
        local: Option<&Local>,
        cancel: &AtomicBool,
        analysis: Option<&mut Analysis>,
    ) -> Result<Entry> {
        let mut deferred = None;
        let mut fingerprint = None;
        let mut detail = None;
        let wanted = local.and_then(|l| Some((l, l.wants(Path::new(&file.relative))?)));
        let complex = wanted.is_some_and(|(_, f)| crate::registry::structured(f));
        let large = file.size >= crate::watch::hashing::THRESHOLD;
        // The thread that records live changes does not wait to read a large
        // file that is not going to be compared. Others would be overwritten
        // meanwhile. It is recorded without a digest then, as an even larger
        // one always is.
        let compared = wanted.is_some() && (complex || file.size <= crate::local::MAX_BYTES);
        let admission = (large && live && !compared).then(|| {
            let slot = crate::reader::Slot::detail()?;
            Ok((slot, crate::reader::Execution::try_large()?))
        });
        let crowded = matches!(admission, Some(Err("reader_busy")));
        let admission = admission.filter(|_| !crowded).transpose()?;
        let admitted = admission.is_some();
        if crowded && wanted.is_some() {
            detail = Some(Err("limited"));
        }
        if hash
            && !crowded
            && file.size
                <= if complex {
                    128 * 1024 * 1024
                } else if live {
                    16 * 1024 * 1024
                } else {
                    1024 * 1024
                }
            && (live
                || budget
                    .try_update(
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                        |n| n.checked_sub(file.size),
                    )
                    .is_ok())
        {
            let reserve = if live {
                crate::reader::Slot::detail
            } else {
                crate::reader::Slot::inventory
            };
            let _slot = (!admitted && (large || complex))
                .then(|| admit_detail(cancel, reserve))
                .transpose()?;
            let _io = (!admitted && large)
                .then(|| crate::reader::Execution::large(cancel))
                .transpose()?;
            let mut sha = Sha256::new();
            // Opted-in local formats are analysed from the same bytes.

            let mut kept = wanted
                .filter(|_| !complex && file.size <= crate::local::MAX_BYTES)
                .map(|_| Vec::with_capacity(file.size as usize));
            if file.size != 0 || directory.is_none() {
                let mut input = (&mut file.file).take(file.size + 1);
                let mut bytes = [0u8; 64 * 1024];
                let mut n = 0;
                loop {
                    if cancel.load(Ordering::Acquire) {
                        return Err("cancelled");
                    }
                    let got = input.read(&mut bytes).map_err(|_| "locked")?;
                    if got == 0 {
                        break;
                    }
                    sha.update(&bytes[..got]);
                    if let Some(k) = &mut kept {
                        k.extend_from_slice(&bytes[..got]);
                    }
                    n += got as u64;
                }
                if n != file.size {
                    return Err("locked");
                }
            }
            let digest: [u8; 32] = sha.finalize().into();
            if let Some((local, format)) = wanted.filter(|_| complex) {
                detail = Some((|| {
                    let mut sample =
                        crate::reader::optional_sample(format, &file.file, cancel, live)?;
                    sample.protect(&local.key);
                    let mut basis = crate::local::Basis::new(format);
                    basis.content = digest;
                    basis.sample = Some(Box::new(sample));
                    Ok(basis)
                })());
                if detail.as_ref().is_some_and(Result::is_ok)
                    && crate::reader::details::fingerprint(&file.file)? != (digest, file.size)
                {
                    return Err("locked");
                }
            }
            match directory.as_deref_mut() {
                #[cfg(windows)]
                Some(_) => file.confirm_sample(path)?,
                #[cfg(not(windows))]
                Some(d) => {
                    if !file.unchanged(&d.open(scope, path)?) {
                        return Err("locked");
                    }
                }
                None => {
                    if !file.unchanged(&Self::open_byte(scope, path)?) {
                        return Err("locked");
                    }
                }
            }
            fingerprint = Some(digest);
            if let Some((l, format)) = wanted.filter(|_| !complex) {
                match (kept, analysis) {
                    (Some(bytes), Some(worker)) => deferred = Some((worker, format, bytes, l.key)),
                    (Some(bytes), None) => {
                        detail = Some(crate::local::analyze(format, &bytes, &l.key))
                    }
                    (None, _) => detail = Some(Err("limited")),
                }
            }
        }
        let parent = match directory {
            Some(d) => d.identity()?,
            None => scope.parent_identity(path)?,
        };
        let mut pending = None;
        if let Some((worker, format, bytes, key)) = deferred {
            match worker.submit(format, bytes, key) {
                Ok(rx) => pending = Some(rx),
                Err(code) => detail = Some(Err(code)),
            }
        }
        Ok(Entry {
            baseline_at: (!live).then(now),
            parent,
            path: file.relative,
            id: file.identity,
            size: file.size,
            modified: file.modified,
            hash: fingerprint,
            local: detail,
            pending,
        })
    }
    fn comparison(&self, source: &[u8], old: Option<&Entry>, new: &Entry) -> Result<Option<Value>> {
        let (Some(l), Some(result)) = (&self.local, &new.local) else {
            return Ok(None);
        };
        let previous = match old {
            Some(e) => local_formats::previous(&self.db, &l.key, source, e.hash, version(e))?,
            None => None,
        };
        let format = crate::registry::local_format(Path::new(&new.path)).unwrap_or("");
        Ok(Some(local_formats::detail(format, result, previous)))
    }
    fn save(&self, k: &[u8], e: &Entry) -> Result<()> {
        #[cfg(test)]
        if let Some(code) = inject::save_failure(&e.path) {
            return Err(code);
        }
        self.db
            .prepare_cached("INSERT OR REPLACE INTO idx.files VALUES(?,?,?,?)")
            .map_err(storage)?
            .execute(params![
                k,
                mac(&self.scope_id, e.id.as_bytes()),
                self.generation,
                encode(&self.key, k, e)?
            ])
            .map_err(storage)?;
        // Keep only the basis of this version. A sample that was not read
        // (a pass over its size or budget) keeps the basis while identity,
        // size and time still match. Any other outcome leaves none.
        if let Some(l) = &self.local
            && crate::registry::local_format(Path::new(&e.path)).is_some()
        {
            match &e.local {
                Some(Ok(basis)) => local_formats::store(&self.db, &l.key, k, basis, version(e))?,
                None if local_formats::made(&self.db, &l.key, k)?
                    .is_some_and(|m| m.version == version(e)) => {}
                _ => local_formats::forget(&self.db, k)?,
            }
        }
        Ok(())
    }
    pub fn baseline(
        &mut self,
        scope: &Scope,
        path: &Path,
        file: Opened,
        recording: bool,
        other: bool,
    ) -> Result<()> {
        let relative = scope.approved(path)?;
        if other && suggested(relative) {
            self.suggested += 1;
            self.bytes += file.size as u128;
            if self.policy.skip {
                return Ok(());
            }
        }
        let k = self.token(relative)?;
        if self.lookup(&k)?.is_some() {
            return Ok(());
        }
        if !other && self.warm.len() < 64 {
            self.warm.push(file.relative.clone());
        }
        let e = Self::entry(
            &self.budget,
            scope,
            path,
            file,
            false,
            recording && other,
            None,
            self.local.as_ref(),
            &self.cancel,
            None,
        )?;
        self.save(&k, &e)
    }
    pub(crate) const WRITER_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

    pub fn transaction<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(storage)?;
        self.in_transaction(false, f)
    }

    /// Do not occupy the Windows reader while another connection owns
    /// settings. Only a busy BEGIN can defer work. Never replay a callback
    /// or a commit, and restore the normal timeout before touching any row.
    #[cfg(windows)]
    pub(crate) fn try_capture<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<Option<T>> {
        self.db
            .busy_timeout(std::time::Duration::ZERO)
            .map_err(storage)?;
        let begin = self.db.execute_batch("BEGIN IMMEDIATE");
        self.db.busy_timeout(Self::WRITER_WAIT).map_err(storage)?;
        if let Err(error) = begin {
            return if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                && self.db.is_autocommit()
            {
                Ok(None)
            } else {
                Err(storage(error))
            };
        }
        self.in_transaction(true, f).map(Some)
    }

    fn in_transaction<T>(
        &mut self,
        check_selection: bool,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        #[cfg(windows)]
        self.absent.borrow_mut().clear();
        let result = (|| {
            if self.cancel.load(Ordering::Acquire)
                || ((check_selection || self.local.is_some() || self.recovering)
                    && self.selection != selection(&self.db, &self.key)?)
            {
                return Err("cancelled");
            }
            let value = f(self)?;
            if self.cancel.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            Ok(value)
        })();
        self.db
            .execute_batch(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })
            .map_err(storage)?;
        result
    }
    /// Bytes that were read for this entry.
    pub(crate) fn read(entry: &Entry) -> u64 {
        entry.hash.map_or(0, |_| entry.size)
    }
    /// Notes of documents only. A plain transaction leaves the list of changes
    /// alone, which another connection may be reading or writing for longer
    /// than this thread may wait. The first statement takes the write lock.
    pub fn notes<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.db
            .execute_batch("BEGIN; DELETE FROM idx.files WHERE 0")
            .map_err(storage)?;
        #[cfg(windows)]
        self.absent.borrow_mut().clear();
        let result = f(self);
        self.db
            .execute_batch(if result.is_ok() { "COMMIT" } else { "ROLLBACK" })
            .map_err(storage)?;
        result
    }
    /// One file of a shared transaction. Its own failure undoes only its rows.
    pub fn part<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.db.execute_batch("SAVEPOINT part").map_err(storage)?;
        let result = f(self);
        self.db
            .execute_batch(if result.is_ok() {
                "RELEASE part"
            } else {
                "ROLLBACK TO part; RELEASE part"
            })
            .map_err(storage)?;
        result
    }
    #[allow(clippy::too_many_arguments)]
    fn log(
        &self,
        session: Option<&str>,
        path: &Path,
        kind: &str,
        sizes: (Option<u64>, Option<u64>),
        from: Option<&str>,
        at: u64,
        local: Option<Value>,
    ) -> Result<()> {
        if self.quiet {
            if sizes.1.is_none() {
                return Err("locked");
            }
            return Ok(());
        }
        let (a, b) = sizes;
        let delta = a
            .zip(b)
            .filter(|_| kind != "unknown")
            .map(|(a, b)| (b as i128 - a as i128).to_string());
        let mut event = json!({"path":path,"from":from,"session":session,"kind":kind,"at":at,"before":a.map(|n|n.to_string()),"after":b.map(|n|n.to_string()),"delta":delta,"source":if session.is_some(){"live"}else{"rescan"}});
        if let Some(detail) = local {
            event["local"] = detail;
        }
        self.insert_change(event)
    }
    fn insert_change(&self, event: Value) -> Result<()> {
        self.db
            .execute("INSERT INTO changes(v) VALUES(x'')", [])
            .map_err(storage)?;
        let seq = self.db.last_insert_rowid();
        self.db
            .execute(
                "UPDATE changes SET v=? WHERE id=?",
                params![encode(&self.key, &seq.to_le_bytes(), &event)?, seq],
            )
            .map_err(storage)?;
        Ok(())
    }
    fn open_byte(scope: &Scope, path: &Path) -> Result<Opened> {
        if crate::scope::eligible(path) {
            scope.open(path)
        } else {
            scope.open_other(path)
        }
    }
    pub(crate) fn sample(&mut self, scope: &Scope, path: &Path, live: bool) -> Result<Entry> {
        let f = Self::open_byte(scope, path)?;
        Self::entry(
            &self.budget,
            scope,
            path,
            f,
            live,
            true,
            None,
            self.local.as_ref(),
            &self.cancel,
            None,
        )
    }
    // A create notification may be delivered after enumeration, or refer
    // to a file that already existed when the observer was installed. Use
    // only the checked handle, never re-open a notification path directly.
    pub(crate) fn sample_hint(
        &mut self,
        scope: &Scope,
        path: &Path,
        create: bool,
        started: std::time::SystemTime,
        analysis: &mut Analysis,
    ) -> (Result<Entry>, Creation) {
        let file = match Self::open_byte(scope, path) {
            Ok(file) => file,
            Err(err) => {
                return (
                    Err(err),
                    if create {
                        Creation::Hint
                    } else {
                        Creation::None
                    },
                );
            }
        };
        let creation = if create {
            let birth = file.file.metadata().and_then(|m| m.created()).ok();
            Creation::of(birth, file.modified, started, std::time::SystemTime::now())
        } else {
            Creation::None
        };
        let sample = Self::entry(
            &self.budget,
            scope,
            path,
            file,
            true,
            true,
            None,
            self.local.as_ref(),
            &self.cancel,
            Some(analysis),
        );
        (sample, creation)
    }

    /// Whether a live change of this file is compared on the analysis thread.
    pub(crate) fn compares(&self, path: &Path) -> bool {
        self.local
            .as_ref()
            .and_then(|l| l.wants(path))
            .is_some_and(|format| !crate::registry::structured(format))
    }

    /// Sample only detached paths here. No SQLite connection, write
    /// transaction or enumeration lock crosses a helper boundary.
    pub(crate) fn sample_page(
        &self,
        scope: &Scope,
        paths: &[std::path::PathBuf],
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<Result<Entry>>> {
        // At most two extra readers across all projects, only on dense pages.
        // Contending scanners keep working on their own thread without waiting.
        static HELPERS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
        let budget = self.budget.as_ref();
        let local = self.local.as_ref();
        let sample = |chunk: &[std::path::PathBuf]| -> Result<Vec<Result<Entry>>> {
            let mut directory = crate::scope::PageDirectory::default();
            let mut rows = Vec::with_capacity(chunk.len());
            for path in chunk {
                if cancel.load(std::sync::atomic::Ordering::Acquire) {
                    return Err("cancelled");
                }
                // The shared budget only decreases within this pass.
                let limit = budget.load(std::sync::atomic::Ordering::Relaxed).min(
                    if local
                        .and_then(|l| l.wants(path))
                        .is_some_and(crate::registry::structured)
                    {
                        128 * 1024 * 1024
                    } else {
                        1024 * 1024
                    },
                );
                rows.push(
                    directory
                        .open_sample(scope, path, Some(limit))
                        .and_then(|f| {
                            Self::entry(
                                budget,
                                scope,
                                path,
                                f,
                                false,
                                true,
                                Some(&mut directory),
                                local,
                                cancel,
                                None,
                            )
                        }),
                );
            }
            Ok(rows)
        };
        if paths.len() < 128
            || local.is_some_and(|l| {
                paths
                    .iter()
                    .any(|p| l.wants(p).is_some_and(crate::registry::structured))
            })
        {
            return sample(paths);
        }
        let permits: Vec<_> = HELPERS.iter().filter_map(|s| s.try_lock().ok()).collect();
        if permits.is_empty() {
            return sample(paths);
        }
        std::thread::scope(|threads| {
            let mut chunks = paths.chunks(paths.len().div_ceil(1 + permits.len()));
            let first = chunks.next().ok_or("index")?;
            let jobs: Vec<_> = chunks
                .map(|part| {
                    let job = std::thread::Builder::new()
                        .name("inventory-sample".into())
                        .spawn_scoped(threads, move || sample(part));
                    (part, job)
                })
                .collect();
            let mut results = sample(first)?;
            for (part, job) in jobs {
                let rows = match job {
                    Ok(worker) => worker.join().map_err(|_| "index")??,
                    Err(_) => sample(part)?,
                };
                results.extend(rows);
            }
            Ok(results)
        })
    }
    pub(crate) fn reset_discoveries(&mut self) {
        self.provisional.clear();
    }

    pub(crate) fn save_discovery(
        &mut self,
        scope: &Scope,
        path: &Path,
        entry: Entry,
    ) -> Result<()> {
        self.save_sample(scope, path, entry)?;
        self.provisional.insert(self.token(scope.approved(path)?)?);
        Ok(())
    }

    pub(crate) fn needs_sample(&self, scope: &Scope, path: &Path, arrival: bool) -> Result<bool> {
        let k = self.token(scope.approved(path)?)?;
        Ok((arrival && self.provisional.contains(&k)) || self.lookup(&k)?.is_none())
    }

    pub(crate) fn save_sample(&self, scope: &Scope, path: &Path, e: Entry) -> Result<()> {
        let k = self.token(scope.approved(path)?)?;
        // The key includes the root identity, exclusions and policy. Never
        // substitute a cached hash for a fresh reading. When neither sample
        // has a digest, identical metadata can be kept but content stays
        // unknown. A digest gained or lost always requires a new row.
        let stored = self
            .db
            .prepare_cached(
                "SELECT f.rowid,f.g,f.identity,f.v,t.r IS NOT NULL
                 FROM idx.files f LEFT JOIN temp.verified t ON t.r=f.rowid AND t.g=f.g
                 WHERE f.k=?",
            )
            .map_err(storage)?
            .query_row([k], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            })
            .optional()
            .map_err(storage)?;
        let recover =
            self.recovering && crate::registry::local_format(Path::new(&e.path)).is_some();
        let mut changed = recover;
        let mut previous = None;
        if let Some((row, g, identity, blob, verified)) = stored {
            let prior = decode::<Entry>(&self.key, &k, &blob);
            // A live hint may have won the race with enumeration.
            if g == self.generation || verified {
                prior?;
                return Ok(());
            }
            if recover {
                let old = prior.as_ref().map_err(|e| *e)?;

                changed = old.size != e.size || old.hash.zip(e.hash).is_some_and(|(a, b)| a != b);
            }
            previous = prior.ok();
            if let Some(old) = &previous
                && let Some(at) = e.baseline_at.and_then(|n| i64::try_from(n).ok())
                && old.hash == e.hash
                && old.path == e.path
                && old.id == e.id
                && old.parent == e.parent
                && old.size == e.size
                && old.modified == e.modified
                && identity == mac(&self.scope_id, e.id.as_bytes())
            {
                self.db
                    .prepare_cached("INSERT OR REPLACE INTO temp.verified VALUES(?,?,?)")
                    .map_err(storage)?
                    .execute(params![row, g, at])
                    .map_err(storage)?;
                // An unchanged file can still gain its first local basis here.
                if let (Some(l), Some(Ok(basis))) = (&self.local, &e.local)
                    && local_formats::made(&self.db, &l.key, &k)?
                        .is_none_or(|m| m.content != basis.content || m.version != version(&e))
                {
                    local_formats::store(&self.db, &l.key, &k, basis, version(&e))?;
                }
                return Ok(());
            }
        }
        if cfg!(windows) && self.quiet {
            // Nothing is logged now, so no notice will settle this. An entry
            // left at an earlier name would later pass for its last place.
            for (other, _) in self.earlier_names(scope, &k, &e.id)? {
                self.db
                    .execute("DELETE FROM idx.files WHERE k=?", [&other])
                    .map_err(storage)?;
                local_formats::forget(&self.db, &other)?;
            }
        }
        // A gap proves neither the edit time nor attribution. Save the new
        // baseline and the observation in the same attached transaction.
        let detail = if changed {
            self.comparison(&k, previous.as_ref(), &e)?
        } else {
            None
        };
        self.save(&k, &e)?;
        if changed {
            let before = previous.map(|old| old.size.to_string());
            let mut event = json!({"path":e.path,"from":null,"session":null,"kind":"unknown",
                "at":now(),"before":before,"after":e.size.to_string(),"delta":null,"source":"rescan"});
            if let Some(v) = detail {
                event["local"] = v;
            }
            self.insert_change(event)?;
        }
        Ok(())
    }
    pub(crate) fn finish_recovery(&mut self) -> Result<()> {
        if self.recovering {
            self.db
                .execute(
                    "DELETE FROM idx.recording WHERE tag=?",
                    [recording_tag(&self.scope_id, self.selection)],
                )
                .map_err(storage)?;
            self.recovering = false;
        }
        Ok(())
    }
    /// Proven that the name, or the folder that held it, is gone.
    fn left(&self, scope: &Scope, path: &Path, parent: &str) -> bool {
        // Windows names a moved folder, never the files in it.
        #[cfg(windows)]
        if let Some(folder) = path.parent() {
            // Outside a transaction the answer may be old by the next call.
            let kept = !self.db.is_autocommit();
            let known = self.absent.borrow().get(folder).copied().filter(|_| kept);
            let gone = known.unwrap_or_else(|| scope.folder_absent(folder) == Ok(true));
            if kept && known.is_none() {
                self.absent.borrow_mut().insert(folder.to_owned(), gone);
            }
            if gone {
                return true;
            }
        }
        scope.confirmed_absent(path, parent) == Ok(true)
    }
    /// Entries of the same file under names it no longer has.
    fn earlier_names(&self, scope: &Scope, k: &[u8], id: &str) -> Result<Vec<(Vec<u8>, Entry)>> {
        let mut stmt = self
            .db
            .prepare_cached(
                "SELECT f.k,f.v FROM idx.files f LEFT JOIN temp.verified t ON t.r=f.rowid AND t.g=f.g
                 WHERE f.identity=? AND (f.g=? OR t.r IS NOT NULL)",
            )
            .map_err(storage)?;
        let rows = stmt
            .query_map(
                params![mac(&self.scope_id, id.as_bytes()), self.generation],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )
            .map_err(storage)?;
        let mut found = Vec::new();
        for row in rows.take(if cfg!(windows) { usize::MAX } else { 1 }) {
            let (other, data) = row.map_err(storage)?;
            if other == k {
                continue;
            }
            let e: Entry = decode(&self.key, &other, &data)?;
            if self.left(scope, &scope.root().join(&e.path), &e.parent) {
                found.push((other, e));
            }
        }
        Ok(found)
    }
    /// This file had its own entry under a name it no longer has.
    pub(crate) fn recorded_elsewhere(
        &self,
        scope: &Scope,
        path: &Path,
        file: &Entry,
    ) -> Result<bool> {
        let k = self.token(scope.approved(path)?)?;
        Ok(!self.earlier_names(scope, &k, &file.id)?.is_empty())
    }
    pub(crate) fn promote_skipped(
        &mut self,
        scope: &Scope,
        path: &Path,
        stamp: Option<crate::scope::Stamp>,
        action: Action,
        session: Option<&str>,
    ) -> Result<bool> {
        let k = self.token(scope.approved(path)?)?;
        if action == Action::Remove {
            if scope.open(path).is_ok() {
                return Ok(false);
            }
            if let Some(old) = self.lookup(&k)?
                && scope.confirmed_absent(path, &old.parent) == Ok(true)
            {
                self.transaction(|cat| {
                    cat.db
                        .execute("DELETE FROM idx.files WHERE k=?", [k])
                        .map_err(storage)?;
                    local_formats::forget(&cat.db, &k)?;
                    if !cat.quiet {
                        cat.log(
                            session,
                            scope.approved(path)?,
                            "deleted",
                            (Some(old.size), Some(0)),
                            None,
                            now(),
                            None,
                        )?
                    }
                    Ok(())
                })?;
            }
            return Ok(false);
        }
        let f = scope.open(path).map_err(|_| "locked")?;
        if !stamp.is_some_and(|s| s.matches(&f)) {
            return Err("unstable");
        }
        let action = if action == Action::Recover {
            Action::Detailed
        } else {
            action
        };
        let live = !self.quiet && action != Action::Baseline;
        let e = Self::entry(
            &self.budget,
            scope,
            path,
            f,
            live,
            action != Action::Detailed,
            None,
            self.local.as_ref(),
            &self.cancel,
            None,
        )?;
        scope.verified_selection()?;
        if !live || action == Action::Detailed {
            self.save(&k, &e)?
        } else {
            self.transaction(|cat| {
                cat.observe(
                    scope,
                    path,
                    session,
                    if action == Action::Add {
                        Creation::Hint
                    } else {
                        Creation::None
                    },
                    now(),
                    (true, Ok(e)),
                )
            })?;
        }
        Ok(!matches!(action, Action::Detailed | Action::Recover))
    }
    pub fn observe(
        &mut self,
        scope: &Scope,
        path: &Path,
        session: Option<&str>,
        creation: Creation,
        at: u64,
        (last, sample): (bool, Result<Entry>),
    ) -> Result<()> {
        let rel = scope.approved(path)?;
        if !self.policy.enabled || self.policy.skip && suggested(rel) {
            return Ok(());
        }
        let k = self.token(rel)?;
        let mut old = self.lookup(&k)?; // Current watch generation only.
        let create = !matches!(creation, Creation::None | Creation::Arrival);
        let new = match sample {
            Ok(f) => f,
            Err(_) if scope.folder_id(path).is_ok() => return Ok(()),
            Err(_) => {
                if let Some(e) = old.as_ref()
                    && if self.unlisted {
                        scope.confirmed_absent(path, &e.parent) == Ok(true)
                    } else {
                        self.left(scope, path, &e.parent)
                    }
                {
                    self.db
                        .execute("DELETE FROM idx.files WHERE k=?", [k])
                        .map_err(storage)?;
                    local_formats::forget(&self.db, &k)?;
                    return self.log(
                        session,
                        rel,
                        if session.is_some() {
                            "deleted"
                        } else {
                            "unknown"
                        },
                        (Some(e.size), Some(0)),
                        None,
                        at,
                        None,
                    );
                }
                if !last {
                    return Err("locked");
                }
                self.forget(scope, path)?;
                return self.log(
                    session,
                    rel,
                    "unknown",
                    (old.map(|e| e.size), None),
                    None,
                    at,
                    None,
                );
            }
        };
        if self.provisional.remove(&k)
            && !matches!(creation, Creation::None | Creation::AfterRemoval)
            && old
                .as_ref()
                .is_some_and(|e| e.baseline_at.is_some() && e.id == new.id)
        {
            // Enumeration won the race. Its silent sample is not an
            // earlier version of the newly confirmed arrival.
            old = None;
        }
        // The debounce window can contain both an unlink and the arrival of
        // an unrelated document. A rename alone does not imply deletion.
        if creation == Creation::AfterRemoval
            && let Some(prior) = &old
            && prior.id != new.id
        {
            self.log(
                session,
                rel,
                "deleted",
                (Some(prior.size), Some(0)),
                None,
                at,
                None,
            )?;
            local_formats::forget(&self.db, &k)?;
            old = None;
        }
        if create
            && let Some(previous) = &old
            && let Some(cut) = previous.baseline_at
        {
            // Keep the original baseline (including a missing large-file
            // digest) on a delayed notification for an unchanged old file.
            // Windows creation times can round down before watcher startup.
            // Its ordered create notification still wins over a later scan.
            // A future modification time only proves an old file on a late
            // notification: a copy that keeps an old creation time, made
            // while the scan was running, is still recorded as added.
            if !(cfg!(windows) && cut >= at)
                && creation == Creation::BeforeWatch
                && previous.id == new.id
                && previous.modified == new.modified
                && previous.size == new.size
                && previous.hash.zip(new.hash).is_none_or(|(a, b)| a == b)
                && (cut < at
                    || previous.modified
                        <= std::time::UNIX_EPOCH + std::time::Duration::from_millis(at))
            {
                return Ok(());
            }
            if cut >= at || creation == Creation::DuringWatch && previous.id == new.id {
                old = None;
            }
        }
        let mut moved = false;
        let mut moved_from = None;
        if old.is_none() {
            let mut found = self.earlier_names(scope, &k, &new.id)?;
            for (other, _) in &found {
                self.db
                    .execute("DELETE FROM idx.files WHERE k=?", [other])
                    .map_err(storage)?;
            }
            // Two earlier names do not tell which one it moved from.
            if found.len() == 1
                && let Some((other, e)) = found.pop()
            {
                old = Some(e);
                moved = true;
                moved_from = Some(other);
            }
            for (other, _) in &found {
                local_formats::forget(&self.db, other)?;
            }
        }
        // Compare with the basis of the version this save replaces.
        let detail = self.comparison(moved_from.as_deref().unwrap_or(&k), old.as_ref(), &new)?;
        if let Some(from) = &moved_from {
            local_formats::forget(&self.db, from)?;
        }
        self.save(&k, &new)?;
        let before = old.as_ref().map(|e| e.size);
        let kind = match old.as_ref() {
            None if create => "added",
            None => "unknown",
            Some(e) if e.size != new.size || e.hash.zip(new.hash).is_some_and(|(a, b)| a != b) => {
                "changed"
            }
            Some(_) if moved => "moved",
            // A late name notification alone is not a second save. For
            // files over the digest limit an actual modification must
            // still be reported as unknown, even with equal metadata.
            Some(e)
                if !matches!(creation, Creation::None | Creation::AfterRemoval)
                    && e.baseline_at.is_none()
                    && e.id == new.id
                    && e.parent == new.parent
                    && e.modified == new.modified
                    && e.hash.is_none()
                    && new.hash.is_none() =>
            {
                return Ok(());
            }
            Some(e) if e.hash.is_some() && new.hash.is_some() => return Ok(()),
            _ => "unknown",
        };
        self.log(
            session,
            rel,
            if session.is_some() { kind } else { "unknown" },
            (
                before.or(if create { Some(0) } else { None }),
                Some(new.size),
            ),
            old.as_ref().filter(|_| moved).map(|e| e.path.as_str()),
            at,
            detail.filter(|_| kind != "moved"),
        )
    }
}

pub fn survey(
    scope: &Scope,
    path: &Path,
    key: [u8; 32],
    mut cancelled: impl FnMut(usize) -> bool,
) -> Result<FileCounts> {
    if cancelled(0) {
        return Err("cancelled");
    }
    let mut cat = Catalog::open(path, scope, key)?;
    let mut page = InventoryPage::start(scope);
    if cat.policy.enabled {
        page.extra = Some(vec![]);
    }
    while page.more() {
        if cancelled(page.counts.checked) {
            return Err("cancelled");
        }
        let _guard = IO.lock().map_err(|_| "index")?;
        let mut files = vec![];
        page.step(scope, |p, f| files.push((p, f)))?;
        if files.is_empty() && page.extra.as_ref().is_none_or(Vec::is_empty) && !page.incomplete {
            continue;
        }
        cat.transaction(|cat| {
            for (p, f) in files {
                if let Some(f) = f {
                    cat.baseline(scope, &p, f, false, false)?;
                }
            }
            if let Some(paths) = &mut page.extra {
                for p in paths.drain(..) {
                    if let Ok(f) = scope.open_other(&p) {
                        cat.baseline(scope, &p, f, false, true)?;
                    }
                }
            }
            if cancelled(page.counts.checked) {
                return Err("cancelled");
            }
            Ok(())
        })?;
        if page.incomplete {
            return Err("incomplete");
        }
    }
    scope.verified_selection()?;
    if cancelled(page.counts.checked) {
        return Err("cancelled");
    }
    // Keep the readable baselines, but a document that could not be opened
    // was never checked. Do not report the survey as complete.
    cat.summary(&page.counts, true, page.unreadable.len())?;
    if !page.unreadable.is_empty() {
        return Err("incomplete");
    }
    Ok(page.counts)
}

impl Catalog {
    // A rejected file cannot keep a live baseline. Previous generations
    // still require revalidation before lookup and are never authoritative.
    pub(crate) fn forget(&self, scope: &Scope, path: &Path) -> Result<()> {
        let k = self.token(scope.approved(path)?)?;
        self.db
            .execute("DELETE FROM idx.files WHERE k=?", [k])
            .map_err(storage)?;
        local_formats::forget(&self.db, &k)?;
        Ok(())
    }
    pub fn missing(&self, scope: &Scope, p: &Path) -> Result<bool> {
        Ok(self.lookup(&self.token(scope.approved(p)?)?)?.is_none())
    }
    pub fn recheck(&mut self, scope: &Scope, p: &Path) -> Result<()> {
        let k = self.token(scope.approved(p)?)?;
        // An uncertain discovery cannot be assigned to a live session.
        if let Some(e) = self.lookup(&k)?
            && let Ok(f) = scope.open_other(p)
            && (e.modified != f.modified || e.size != f.size || e.id != f.identity)
        {
            let sample = self.sample(scope, p, true);
            self.transaction(|cat| {
                cat.observe(scope, p, None, Creation::None, now(), (true, sample))
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {static DECRYPTED:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
/// Test-only failure injection for `Catalog::save`. Inventory runs on its own
/// thread, so failures are keyed by file name instead of a thread local.
/// Tests running in parallel must use names no other test uses.
#[cfg(test)]
pub(crate) mod inject {
    use std::sync::{Arc, Mutex};
    type Before = Option<Arc<dyn Fn() + Send + Sync>>;
    static SAVE: Mutex<Vec<(String, &'static str, Before)>> = Mutex::new(Vec::new());
    pub(crate) struct Failure(String);
    impl Drop for Failure {
        fn drop(&mut self) {
            let mut list = SAVE.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|(n, _, _)| *n != self.0);
        }
    }
    /// Every save of an entry whose file name is `name` fails with `code`.
    pub(crate) fn fail_save(name: &str, code: &'static str) -> Failure {
        add(name, code, None)
    }
    /// Like `fail_save`, and runs `before` first, for example to replace the
    /// selected folder at the moment the failure is handled.
    #[cfg(target_os = "macos")]
    pub(crate) fn fail_save_after(
        name: &str,
        code: &'static str,
        before: impl Fn() + Send + Sync + 'static,
    ) -> Failure {
        add(name, code, Some(Arc::new(before)))
    }
    fn add(name: &str, code: &'static str, before: Before) -> Failure {
        let mut list = SAVE.lock().unwrap_or_else(|p| p.into_inner());
        list.push((name.to_owned(), code, before));
        Failure(name.to_owned())
    }
    pub(super) fn save_failure(relative: &str) -> Option<&'static str> {
        let name = std::path::Path::new(relative).file_name()?.to_str()?;
        let (code, before) = {
            let list = SAVE.lock().unwrap_or_else(|p| p.into_inner());
            let (_, code, before) = list.iter().find(|(n, _, _)| n == name)?;
            (*code, before.clone())
        };
        if let Some(before) = before {
            before();
        }
        Some(code)
    }
}
#[cfg(test)]
#[test]
fn encode_and_decode_errors_are_distinct() {
    // JSON object keys must be strings, so this value cannot be written.
    let unwritable = std::collections::BTreeMap::from([(vec![1u8], 1u8)]);
    let key = [3; 32];
    assert_eq!(encode(&key, b"t", &unwritable), Err("encode"));
    let sealed = encode(&key, b"t", &json!({"a": 1})).unwrap();
    assert_eq!(decode::<Value>(&key, b"t", &sealed), Ok(json!({"a": 1})));
    // Sealed bytes that are not the expected JSON are a damaged index.
    let damaged = seal(&cipher(&key), b"t", b"not json").unwrap();
    assert_eq!(decode::<Value>(&key, b"t", &damaged), Err("index"));
    assert_eq!(
        decode::<Entry>(&key, b"t", &sealed).map(|_| ()),
        Err("index")
    );
    // put() and the change log share encode(); the code reaches the caller.
    let tmp = tempfile::tempdir().unwrap();
    let db = connection(&tmp.path().join("a.activity-index")).unwrap();
    assert_eq!(put(&db, &key, "x", &unwritable), Err("encode"));
    put(&db, &key, "x", &1).unwrap();
    assert_eq!(get::<u8>(&db, &key, "x"), Ok(Some(1)));
    // The test hook reports its code through Catalog::save unchanged.
    let root = tmp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let p = root.join("encode-distinct.bin");
    std::fs::write(&p, b"x").unwrap();
    let mut cat = Catalog::open(&tmp.path().join("c.sqlite"), &scope, key).unwrap();
    let _fail = inject::fail_save("encode-distinct.bin", "encode");
    let entry = cat.sample(&scope, &p, false).unwrap();
    assert_eq!(
        cat.transaction(|c| c.save_sample(&scope, &p, entry)),
        Err("encode")
    );
}
#[cfg(test)]
fn check_refresh(n: usize) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("test");
    std::fs::create_dir(&root).unwrap();
    let s = Scope::new(&root, &[]).unwrap();
    let db = tmp.path().join("test.sqlite");
    let k = [19; 32];
    let mut cat = Catalog::open(&db, &s, k).unwrap();
    let add = |cat: &mut Catalog, count| {
        cat.transaction(|c| {
            for i in 0..count {
                c.log(
                    Some("s"),
                    Path::new("x.bin"),
                    "added",
                    (Some(0), Some(1)),
                    None,
                    i as u64,
                    None,
                )?;
            }
            Ok(())
        })
        .unwrap()
    };
    add(&mut cat, n);
    let read = |q| report(&db, &s, k, q).unwrap();
    let now = std::time::Instant::now();
    let full = read(Query::default());
    let t = now.elapsed();
    assert_eq!(DECRYPTED.get(), n);
    let after = full["through"].as_i64();
    let start = std::time::Instant::now();
    for _ in 0..20 {
        let d = read(Query {
            after,
            ..Default::default()
        });
        assert_eq!(d["mode"], "delta");
        assert_eq!(DECRYPTED.get(), 0);
    }
    let elapsed = start.elapsed();
    add(&mut cat, 3);
    let delta = read(Query {
        after,
        ..Default::default()
    });
    assert_eq!(DECRYPTED.get(), 3);
    assert_eq!(delta["plus"], "3");
    let all = read(Query::default());
    assert_eq!(all["plus"], (n + 3).to_string());
    let page = read(Query {
        through: after,
        before: Some(n as i64),
        page_only: Some(true),
        ..Default::default()
    });
    assert_eq!(page["rows"][0]["seq"], n - 1);
    assert_eq!(DECRYPTED.get(), 51);
    let filtered = read(Query {
        after,
        kind: Some("deleted".into()),
        ..Default::default()
    });
    assert_eq!(filtered["through"], all["through"]);
    assert_eq!(filtered["rows"], json!([]));
    println!("history={n} full={t:?} unchanged20={elapsed:?} decrypted=0/3/51");
}
#[test]
fn report_incremental_matches_full() {
    check_refresh(110)
}
#[test]
#[ignore = "encrypted report benchmark"]
fn report_large() {
    check_refresh(100_000)
}

// The detailed writer commits either a real change or a sealed receipt.
// The byte ledger deduplicates the ciphertext before acknowledging it, so a
// crash between the two commits cannot charge the next session or replay twice.
#[derive(Serialize, Deserialize)]
pub(crate) struct Repair {
    pub path: String,
    pub before: u64,
    pub after: u64,
    pub session: String,
    pub epoch: u64,
    pub ticket: Option<i64>,
    pub at: u64,
}
impl super::Store {
    pub(crate) fn save_repair(&self, r: &Repair) -> Result<()> {
        let data = seal(
            &self.cipher,
            b"byte-repair-v1",
            &serde_json::to_vec(r).map_err(|_| "index")?,
        )?;
        self.db
            .execute_batch("CREATE TABLE IF NOT EXISTS pending_repairs(v BLOB PRIMARY KEY) STRICT;")
            .map_err(storage)?;
        self.db
            .execute("INSERT INTO pending_repairs(v) VALUES(?)", [data])
            .map_err(storage)?;
        Ok(())
    }
}
impl Catalog {
    pub(crate) fn flush_repairs(&mut self, path: &Path, scope: &Scope, ack: bool) -> Result<()> {
        if !path.try_exists().map_err(|_| "storage")? {
            return Ok(());
        }
        let db = Connection::open_with_flags(
            resolved(path)?,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(storage)?;
        let pending = "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='pending_repairs')";
        if !db
            .query_row(pending, [], |r| r.get::<_, bool>(0))
            .map_err(storage)?
        {
            return Ok(());
        }
        let key = cipher(&self.key);
        while let Some(data) = db
            .query_row("SELECT v FROM pending_repairs LIMIT 1", [], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .optional()
            .map_err(storage)?
        {
            let item: Repair = serde_json::from_slice(&unseal(&key, b"byte-repair-v1", &data)?)
                .map_err(|_| "integrity")?;
            let token = mac(&self.key, &data);
            let rel = Path::new(&item.path);
            if self.policy.enabled
                && !(self.policy.skip && suggested(rel))
                && scope.approved(&scope.root().join(rel)).is_ok()
            {
                const CREATE: &str =
                    "CREATE TABLE IF NOT EXISTS repair_receipts(k BLOB PRIMARY KEY) STRICT;";
                const INSERT: &str = "INSERT OR IGNORE INTO repair_receipts(k) VALUES(?)";
                self.transaction(|cat| {
                    cat.db.execute_batch(CREATE).map_err(storage)?;
                    if cat.db.execute(INSERT, [token]).map_err(storage)? == 1 {
                        cat.log(
                            Some(&item.session),
                            rel,
                            "changed",
                            (Some(item.before), Some(item.after)),
                            None,
                            item.at,
                            None,
                        )?;
                    }
                    Ok(())
                })?;
            }
            if !ack {
                break;
            }
            db.execute("DELETE FROM pending_repairs WHERE v=?", [data])
                .map_err(storage)?;
        }
        Ok(())
    }
}
#[test]
fn replay_repair_after_interruption() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("art");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("r.sqlite");
    let key = [42; 32];
    let scope = Scope::new(&root, &[]).unwrap();
    let store = super::Store::open(&db, &root, key).unwrap();
    report(
        &db,
        &scope,
        key,
        Query {
            policy: Some(Policy {
                enabled: true,
                skip: true,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let receipt = Repair {
        path: "a.tscn".to_owned(),
        before: 4,
        after: 9,
        session: "original".to_owned(),
        epoch: 1,
        ticket: Some(9),
        at: 123,
    };
    store.save_repair(&receipt).unwrap();
    let mut cat = Catalog::open(&db, &scope, key).unwrap();
    // Simulate interruption after the activity ledger committed but before acknowledgement.
    cat.flush_repairs(&db, &scope, false).unwrap();
    drop(cat);
    let mut cat = Catalog::open(&db, &scope, key).unwrap();
    cat.flush_repairs(&db, &scope, true).unwrap();
    cat.flush_repairs(&db, &scope, true).unwrap();
    let r = report(&db, &scope, key, Query::default()).unwrap();
    assert_eq!(r["plus"], "5");
    assert_eq!(r["rows"][0]["session"], "original");
    assert_eq!(r["totals"]["changed"], 1);
}
// A GUI app on macOS gets a temporary folder under /var -> /private/var.
#[cfg(all(test, unix))]
#[test]
fn catalog_files_open_through_a_linked_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let linked = tmp.path().join("linked");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let root = tmp.path().join("art");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.bin"), b"x").unwrap();
    let db = linked.join("r.sqlite");
    let key = [44; 32];
    let scope = Scope::new(&root, &[]).unwrap();
    let store = super::Store::open(&db, &root, key).unwrap();
    let enable = Query {
        policy: Some(Policy {
            enabled: true,
            skip: true,
        }),
        ..Default::default()
    };
    report(&db, &scope, key, enable).unwrap();
    store
        .save_repair(&Repair {
            path: "a.tscn".to_owned(),
            before: 1,
            after: 3,
            session: "linked".to_owned(),
            epoch: 1,
            ticket: Some(1),
            at: 123,
        })
        .unwrap();
    let mut cat = Catalog::open(&db, &scope, key).unwrap();
    cat.flush_repairs(&db, &scope, true).unwrap();
    drop(cat);
    assert_eq!(
        report(&db, &scope, key, Query::default()).unwrap()["plus"],
        "2"
    );
    // A damaged index reached through the link is still set aside.
    std::fs::write(db.with_extension("inventory"), b"corrupt test cache").unwrap();
    assert_eq!(survey(&scope, &db, key, |_| false).unwrap().checked, 1);
    assert!(std::fs::read_dir(&real).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("r.inventory-invalid-")
    }));
    // The database name itself is never followed.
    let alias = real.join("alias.sqlite");
    std::os::unix::fs::symlink(real.join("r.sqlite"), &alias).unwrap();
    let mut cat = Catalog::open(&db, &scope, key).unwrap();
    assert_eq!(cat.flush_repairs(&alias, &scope, true), Err("storage"));
    std::os::unix::fs::symlink(
        real.join("r.activity-index"),
        real.join("alias.activity-index"),
    )
    .unwrap();
    assert_eq!(
        report(&alias, &scope, key, Query::default()).map(|_| ()),
        Err("storage")
    );
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn parallel_page_preserves_order_failures_and_shared_budget() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let scope = Scope::new(&root, &["private".into()]).unwrap();
    let paths: Vec<_> = (0..257)
        .map(|i| {
            let p = root.join(format!("asset-{i}.bin"));
            std::fs::write(&p, (i as u32).to_le_bytes()).unwrap();
            p
        })
        .collect();
    let mut catalog = Catalog::open(&tmp.path().join("db.sqlite"), &scope, [17; 32]).unwrap();
    let mut paths = paths;
    paths[103] = root.join("private/hidden.bin");
    paths[195] = root.join("missing.bin");
    let cancelled = AtomicBool::new(true);
    assert!(matches!(
        catalog.sample_page(&scope, &paths, &cancelled),
        Err("cancelled")
    ));
    cancelled.store(false, Ordering::Release);
    catalog.budget = std::sync::Arc::new(AtomicU64::new(4 * 90));
    let results = catalog.sample_page(&scope, &paths, &cancelled).unwrap();
    assert_eq!(results.len(), 257);
    let mut verified = 0;
    for (i, result) in results.into_iter().enumerate() {
        if i == 103 || i == 195 {
            assert!(result.is_err());
            continue;
        }
        let row = result.unwrap();
        assert_eq!(row.path, format!("asset-{i}.bin"));
        if let Some(hash) = row.hash {
            assert_eq!(
                hash,
                <[u8; 32]>::from(Sha256::digest((i as u32).to_le_bytes()))
            );
            verified += 1;
        }
    }
    assert_eq!(verified, 90);
    assert_eq!(catalog.budget.load(Ordering::Acquire), 0);
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn verified_restart_keeps_ciphertext_but_rejects_stale_baselines() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("store.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [7; 32];
    report(
        &db,
        &scope,
        key,
        Query {
            policy: Some(Policy {
                enabled: true,
                skip: true,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let path = root.join("file.bin");
    let stale = root.join("gone.bin");
    std::fs::write(&path, b"abcd").unwrap();
    std::fs::write(&stale, b"gone").unwrap();
    let sample = |cat: &mut Catalog, p: &Path| {
        let entry = cat.sample(&scope, p, false).unwrap();
        cat.transaction(|c| c.save_sample(&scope, p, entry))
            .unwrap();
    };
    let mut first = Catalog::open(&db, &scope, key).unwrap();
    let k = first.token(Path::new("file.bin")).unwrap();
    let gone = first.token(Path::new("gone.bin")).unwrap();
    let cipherbytes = |cat: &Catalog| {
        cat.db
            .query_row("SELECT v FROM idx.files WHERE k=?", [k], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .unwrap()
    };
    sample(&mut first, &path);
    sample(&mut first, &stale);
    let saved = cipherbytes(&first);
    let original_time = std::fs::metadata(&path).unwrap().modified().unwrap();
    drop(first);
    std::fs::remove_file(&stale).unwrap();
    let mut second = Catalog::open(&db, &scope, key).unwrap();
    assert!(second.lookup(&k).unwrap().is_none());
    let fresh = second.sample(&scope, &path, false).unwrap();
    let observed = fresh.baseline_at;
    let failed = second.transaction(|cat| {
        cat.save_sample(&scope, &path, fresh)?;
        Err::<(), _>("cancelled")
    });
    assert_eq!(failed, Err("cancelled"));
    assert!(second.lookup(&k).unwrap().is_none());
    sample(&mut second, &path);
    assert!(second.lookup(&k).unwrap().unwrap().baseline_at >= observed);
    assert_eq!(
        cipherbytes(&second),
        saved,
        "unchanged authenticated entry was rewritten"
    );
    assert!(second.lookup(&k).unwrap().is_some());
    assert!(second.lookup(&gone).unwrap().is_none());
    second.summary(&FileCounts::default(), true, 0).unwrap();
    assert!(second.lookup(&k).unwrap().is_some());
    drop(second);
    std::fs::write(&path, b"efgh").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(original_time)
        .unwrap();
    let mut third = Catalog::open(&db, &scope, key).unwrap();
    sample(&mut third, &path);
    assert_ne!(cipherbytes(&third), saved);
    assert_eq!(
        third.lookup(&k).unwrap().unwrap().hash,
        Some(Sha256::digest(b"efgh").into())
    );
    third
        .db
        .execute("UPDATE idx.files SET v=x'00' WHERE k=?", [k])
        .unwrap();
    drop(third);
    let mut fourth = Catalog::open(&db, &scope, key).unwrap();
    sample(&mut fourth, &path);
    assert_eq!(
        fourth.lookup(&k).unwrap().unwrap().hash,
        Some(Sha256::digest(b"efgh").into())
    );
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn restart_preserves_unknown_content_without_retaining_a_stale_digest() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("store.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [5; 32];
    report(
        &db,
        &scope,
        key,
        Query {
            policy: Some(Policy {
                enabled: true,
                skip: true,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let p = root.join("asset.bin");
    std::fs::write(&p, b"aaaa").unwrap();
    let open = |hashed: bool| {
        let mut cat = Catalog::open(&db, &scope, key).unwrap();
        let file = scope.open_other(&p).unwrap();
        let entry = Catalog::entry(
            &std::sync::atomic::AtomicU64::new(4),
            &scope,
            &p,
            file,
            false,
            hashed,
            None,
            None,
            &cat.cancel,
            None,
        )
        .unwrap();
        cat.transaction(|c| c.save_sample(&scope, &p, entry))
            .unwrap();
        cat
    };
    let first = open(true);
    let k = first.token(Path::new("asset.bin")).unwrap();
    assert!(first.lookup(&k).unwrap().unwrap().hash.is_some());
    drop(first);
    let second = open(false);
    assert!(second.lookup(&k).unwrap().unwrap().hash.is_none());
    let previous = second.generation;
    drop(second);
    let mut third = open(false);
    assert_eq!(
        third
            .db
            .query_row("SELECT g FROM idx.files WHERE k=?", [k], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        previous
    );
    assert!(third.lookup(&k).unwrap().unwrap().hash.is_none());
    std::fs::write(&p, b"bbbb").unwrap();
    let sample = third.sample(&scope, &p, true);
    third
        .transaction(|c| {
            c.observe(
                &scope,
                &p,
                Some("run"),
                Creation::None,
                now(),
                (true, sample),
            )
        })
        .unwrap();
    let report = report(&db, &scope, key, Query::default()).unwrap();
    assert_eq!(report["totals"]["unknown"], 1, "{report}");
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn survey_treats_unopened_documents_as_incomplete() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    std::fs::create_dir(&root).unwrap();
    let db = base.join("store.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [23; 32];
    std::fs::write(root.join("draft.tscn"), b"x").unwrap();
    let outside = base.join("outside.tscn");
    std::fs::write(&outside, b"shared").unwrap();
    // A hard link is listed but never opened.
    std::fs::hard_link(&outside, root.join("linked.tscn")).unwrap();
    let summary = || {
        report(
            &db,
            &scope,
            key,
            Query {
                summary_only: Some(true),
                ..Default::default()
            },
        )
        .unwrap()["summary"]
            .clone()
    };
    assert_eq!(
        survey(&scope, &db, key, |_| false).err(),
        Some("incomplete")
    );
    let s = summary();
    assert_eq!(s["complete"], false, "{s}");
    assert_eq!(s["untracked"], 1, "{s}");
    assert_eq!(s["counts"]["candidates"], 2, "{s}");
    std::fs::remove_file(&outside).unwrap();
    assert_eq!(survey(&scope, &db, key, |_| false).unwrap().candidates, 2);
    let s = summary();
    assert_eq!(s["complete"], true, "{s}");
    assert_eq!(s["untracked"], 0, "{s}");
}

#[cfg(test)]
mod file_time_tests {
    use super::*;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn entry(modified: SystemTime) -> Entry {
        Entry {
            baseline_at: Some(7),
            path: "a/b.docx".into(),
            id: "id".into(),
            parent: "a".into(),
            size: 3,
            modified,
            hash: None,
            local: None,
            pending: None,
        }
    }
    fn round_trip(t: SystemTime) -> SystemTime {
        let bytes = serde_json::to_vec(&entry(t)).unwrap();
        serde_json::from_slice::<Entry>(&bytes).unwrap().modified
    }
    fn before(secs: u64, nanos: u32) -> SystemTime {
        UNIX_EPOCH - Duration::new(secs, nanos)
    }

    #[test]
    fn legacy_entry_bytes_still_decode_and_post_epoch_bytes_are_unchanged() {
        // serde's own SystemTime encoding, as written by every earlier build.
        // Nanoseconds are a multiple of 100, the step Windows file times keep.
        #[derive(Serialize)]
        struct Legacy {
            baseline_at: Option<u64>,
            path: String,
            id: String,
            parent: String,
            size: u64,
            modified: SystemTime,
            hash: Option<[u8; 32]>,
        }
        const SAVED: &str = r#"{"baseline_at":7,"path":"a/b.docx","id":"id","parent":"a","size":3,"modified":{"secs_since_epoch":1700000000,"nanos_since_epoch":123456700},"hash":null}"#;
        let t = UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_700);
        let legacy = Legacy {
            baseline_at: Some(7),
            path: "a/b.docx".into(),
            id: "id".into(),
            parent: "a".into(),
            size: 3,
            modified: t,
            hash: None,
        };
        assert_eq!(serde_json::to_string(&legacy).unwrap(), SAVED);
        assert_eq!(serde_json::to_string(&entry(t)).unwrap(), SAVED);
        let read: Entry = serde_json::from_str(SAVED).unwrap();
        assert_eq!(read.modified, t);
        assert_eq!(serde_json::to_string(&read).unwrap(), SAVED);
        for t in [UNIX_EPOCH, UNIX_EPOCH + Duration::new(0, 100)] {
            assert_eq!(
                serde_json::to_value(entry(t)).unwrap()["modified"],
                serde_json::to_value(t).unwrap()
            );
        }
        // serde also accepts its compact sequence form.
        let seq = SAVED.replace(
            r#"{"secs_since_epoch":1700000000,"nanos_since_epoch":123456700}"#,
            "[1700000000,123456700]",
        );
        assert_eq!(serde_json::from_str::<Entry>(&seq).unwrap().modified, t);
    }

    #[test]
    fn pre_epoch_times_round_trip_with_their_own_fields() {
        for t in [
            before(86_400, 250_000_000),
            before(32_400, 0),
            before(0, 100),
        ] {
            assert_eq!(round_trip(t), t);
            let json = serde_json::to_value(entry(t)).unwrap();
            assert!(
                json["modified"].get("secs_before_epoch").is_some(),
                "{json}"
            );
            assert!(json["modified"].get("secs_since_epoch").is_none());
        }
        assert_eq!(
            serde_json::to_value(entry(before(86_400, 250_000_000))).unwrap()["modified"],
            json!({"secs_before_epoch": 86400, "nanos_before_epoch": 250000000})
        );
        // An older build fails cleanly on the new fields instead of misreading them.
        let new = serde_json::to_vec(&entry(before(1, 0))).unwrap();
        #[derive(Deserialize)]
        struct Older {
            #[allow(dead_code)]
            modified: SystemTime,
        }
        assert!(serde_json::from_slice::<Older>(&new).is_err());
    }

    #[test]
    fn far_future_round_trip() {
        // 9999-12-31T23:59:59Z and the latest time APFS can store (i64 ns).
        for secs in [253_402_300_799, 9_223_372_036] {
            let t = UNIX_EPOCH + Duration::new(secs, 854_775_807);
            assert_eq!(round_trip(t), t);
        }
    }

    #[test]
    fn file_time_rejects_malformed_without_panic() {
        let with = |modified: &str| {
            format!(
                r#"{{"baseline_at":null,"path":"p","id":"i","parent":"","size":0,"modified":{modified},"hash":null}}"#
            )
        };
        for bad in [
            r#"{"secs_since_epoch":1,"nanos_since_epoch":1000000000}"#,
            r#"{"secs_before_epoch":1,"nanos_before_epoch":1000000000}"#,
            r#"{"secs_since_epoch":1,"nanos_before_epoch":0}"#,
            r#"{"secs_before_epoch":1,"nanos_since_epoch":0}"#,
            r#"{"secs_since_epoch":1,"secs_since_epoch":2,"nanos_since_epoch":0}"#,
            r#"{"secs_since_epoch":1}"#,
            r#"{"nanos_before_epoch":0}"#,
            r#"{}"#,
            r#"{"secs_since_epoch":1,"nanos_since_epoch":0,"zone":1}"#,
            r#"{"secs_since_epoch":-1,"nanos_since_epoch":0}"#,
            r#"{"secs_since_epoch":18446744073709551615,"nanos_since_epoch":999999999}"#,
            r#"{"secs_before_epoch":18446744073709551615,"nanos_before_epoch":999999999}"#,
            r#"[1]"#,
            r#"[1,2,3]"#,
            r#"[1,1000000000]"#,
            r#""1970-01-01""#,
            r#"null"#,
        ] {
            let parsed = std::panic::catch_unwind(|| serde_json::from_str::<Entry>(&with(bad)));
            assert!(matches!(parsed, Ok(Err(_))), "{bad}");
        }
    }

    #[test]
    fn pre_epoch_entries_round_trip_and_verify_across_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let db = tmp.path().join("store.sqlite");
        let scope = Scope::new(&root, &[]).unwrap();
        let key = [11; 32];
        let times = [before(86_400, 250_000_000), before(32_400, 0)];
        let paths: Vec<_> = ["old.docx", "kst.bin"]
            .iter()
            .zip(times)
            .map(|(name, t)| {
                let p = root.join(name);
                std::fs::write(&p, b"archive").unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(&p)
                    .unwrap()
                    .set_modified(t)
                    .unwrap();
                p
            })
            .collect();
        let sample = |cat: &mut Catalog, p: &Path| {
            let entry = cat.sample(&scope, p, false).unwrap();
            cat.transaction(|c| c.save_sample(&scope, p, entry))
                .unwrap();
        };
        let saved = |cat: &Catalog, k: [u8; 32]| {
            cat.db
                .query_row("SELECT v FROM idx.files WHERE k=?", [k], |r| {
                    r.get::<_, Vec<u8>>(0)
                })
                .unwrap()
        };
        let mut first = Catalog::open(&db, &scope, key).unwrap();
        let keys: Vec<_> = ["old.docx", "kst.bin"]
            .iter()
            .map(|n| first.token(Path::new(n)).unwrap())
            .collect();
        for p in &paths {
            sample(&mut first, p);
        }
        let bytes: Vec<_> = keys.iter().map(|k| saved(&first, *k)).collect();
        for (k, t) in keys.iter().zip(times) {
            let found = first.lookup(k).unwrap().unwrap();
            assert_eq!(found.modified, t);
            assert_eq!(found.hash, Some(Sha256::digest(b"archive").into()));
        }
        drop(first);
        let mut second = Catalog::open(&db, &scope, key).unwrap();
        for p in &paths {
            sample(&mut second, p);
        }
        for ((k, t), b) in keys.iter().zip(times).zip(&bytes) {
            assert_eq!(second.lookup(k).unwrap().unwrap().modified, t);
            assert_eq!(
                &saved(&second, *k),
                b,
                "unchanged pre-1970 entry was rewritten"
            );
        }
    }
}

#[cfg(test)]
mod creation_tests {
    use super::Creation;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn future_modification_time_is_judged_by_creation_time() {
        let started = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let now = started + Duration::from_secs(60);
        let before = started - Duration::from_secs(60);
        let during = started + Duration::from_secs(1);
        let hour = now + Duration::from_secs(3600);
        let year_2200 = UNIX_EPOCH + Duration::from_secs(7_258_118_400);
        let of = |birth, modified| Creation::of(birth, modified, started, now);
        // An old file keeps its baseline, whatever its modification time.
        for modified in [before, hour, year_2200] {
            assert!(of(Some(before), modified) == Creation::BeforeWatch);
        }
        // A file created during the watch is new, even with a future time.
        for modified in [during, hour, year_2200] {
            assert!(of(Some(during), modified) == Creation::DuringWatch);
        }
        // An old file written during the watch, or a file without a
        // creation time, stays uncertain.
        assert!(of(Some(before), during) == Creation::Hint);
        assert!(of(Some(before), now) == Creation::Hint);
        for modified in [before, during, hour, year_2200] {
            assert!(of(None, modified) == Creation::Hint);
        }
    }
}
#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn live_detail_survives_reader_contention() {
    // The two reader slots are process-wide. Isolate this saturation test.
    const MARKER: &str = "HHH_CATALOG_CONTENTION_TEST";
    if std::env::var_os(MARKER).is_none() {
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("live_detail_survives_reader_contention")
            .env(MARKER, "1")
            .output()
            .unwrap();
        assert!(
            run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&run.stdout)
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("root");
    std::fs::create_dir(&root).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let db = tmp.path().join("project.sqlite");
    let key = [6; 32];
    report(
        &db,
        &scope,
        key,
        Query {
            policy: Some(Policy {
                enabled: true,
                skip: true,
            }),
            local: Some(LocalPolicy {
                formats: crate::registry::local_formats()
                    .iter()
                    .map(|&f| f.to_owned())
                    .collect(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let mut cat = Catalog::open(&db, &scope, key).unwrap();
    let path = root.join("scene.gd");
    std::fs::write(&path, b"extends Node\n@export var score = 42\n").unwrap();
    // A completed large import may be collected by the same caller only
    // after this sample returns. It must not retain the large I/O permit.
    use crate::watch::hashing::{Permit, Task};
    let import = Task::launch(Permit::reserve(true).unwrap(), |_, _| Ok(())).unwrap();
    while !import.ready() {
        std::thread::yield_now();
    }
    let _second = crate::reader::Slot::reserve().unwrap();
    let sample = cat.sample(&scope, &path, true).unwrap();
    sample.local.unwrap().map(|_| ()).unwrap();
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[1, 2, 3, 255]).unwrap();
    writer.finish().unwrap();
    for (name, data) in [
        ("small.txt", b"text".as_slice()),
        ("small.md", b"# title"),
        ("small.png", png.as_slice()),
    ] {
        let path = root.join(name);
        std::fs::write(&path, data).unwrap();
        cat.sample(&scope, &path, true)
            .unwrap()
            .local
            .unwrap()
            .map(|_| ())
            .unwrap();
    }
    let path = root.join("large.svg");
    let mut bytes = b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec();
    bytes.resize(crate::watch::hashing::THRESHOLD as usize, b' ');
    std::fs::write(&path, bytes).unwrap();
    let cancel = cat.cancel.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let timeout = std::thread::spawn(move || {
        if rx.recv_timeout(std::time::Duration::from_secs(5)).is_err() {
            cancel.store(true, Ordering::Release);
        }
    });
    let result = cat.sample(&scope, &path, true);
    let _ = tx.send(());
    timeout.join().unwrap();
    result.unwrap().local.unwrap().map(|_| ()).unwrap();
}
