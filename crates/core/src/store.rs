//! Local-only SQLite history. Bind ciphertext to its row and purpose before
//! SQLite sees it, including writes that go through the WAL.
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::Sha256;
use std::path::{Path, PathBuf};

pub mod activity_store;
pub mod catalog;
#[cfg(windows)]
pub(crate) mod contention;
mod corrections;
pub mod delegation;
pub(crate) mod detail;
mod folders;
pub mod scenes;
pub use corrections::Correction;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use folders::PendingFolder;
#[path = "lineage.rs"]
mod lineage;
pub use lineage::HistoryEdit;
pub mod migration;
pub mod queue;
mod revisions;
pub use revisions::Revision;

type Result<T> = std::result::Result<T, &'static str>;

pub struct Store {
    db: Connection,
    cipher: Aes256Gcm,
    path_mac: Hmac<Sha256>,
}

// A reserved writer belongs to this store and its original connection.
// Only BEGIN may yield to the observer. The operation itself runs once.
#[cfg(windows)]
pub(crate) struct Writer<'a> {
    store: &'a Store,
    tx: rusqlite::Transaction<'a>,
}
#[cfg(windows)]
impl Writer<'_> {
    pub(crate) fn commit(self, entries: &[Verified<'_>]) -> Result<Vec<Option<i64>>> {
        self.store.write_group(self.tx, entries)
    }
}
#[cfg(windows)]
impl Store {
    pub(crate) fn writer_timeout(&self) -> Result<std::time::Duration> {
        self.db
            .query_row("PRAGMA busy_timeout", [], |row| row.get::<_, u32>(0))
            .map(|ms| std::time::Duration::from_millis(u64::from(ms)))
            .map_err(storage)
    }

    /// Temporarily shorten the wait for this BEGIN alone. Restore the
    /// connection's own timeout on both success and failure before the
    /// caller runs any other SQL. Other connections retain their settings.
    pub(crate) fn reserve_writer(
        &self,
        wait: std::time::Duration,
        original: std::time::Duration,
    ) -> Result<Option<Writer<'_>>> {
        self.db.busy_timeout(wait.min(original)).map_err(storage)?;
        let begin = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate);
        self.db.busy_timeout(original).map_err(storage)?;
        match begin {
            Ok(tx) => Ok(Some(Writer { store: self, tx })),
            Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => Ok(None),
            Err(e) => Err(storage(e)),
        }
    }
}

pub struct Head {
    pub revision: Option<Revision>,
    pub id: i64,
    pub identity: String,
    pub hash: String,
    pub tokens: Option<Vec<[u8; 32]>>,
}

#[derive(Clone, Copy)]
pub struct Commit<'a> {
    pub epoch: u64,
    pub relative: &'a str,
    pub identity: &'a str,
    pub hash: &'a str,
    pub previous: Option<i64>,
    pub record: &'a Value,
    pub tokens: Option<&'a [[u8; 32]]>,
}

/// A verified version with everything its transaction must prove or consume.
pub(crate) struct Verified<'a> {
    pub input: Commit<'a>,
    pub moved_from: Option<&'a str>,
    pub intent: Option<i64>,
    pub expected: Option<Revision>,
    pub local_changes: Option<&'a detail::Extras>,
    pub repair: Option<&'a catalog::Repair>,
}

fn storage(err: rusqlite::Error) -> &'static str {
    match err.sqlite_error_code() {
        Some(ErrorCode::DiskFull) => "full",
        _ => "storage",
    }
}

/// SQLite rejects a link anywhere in a path opened with NOFOLLOW, and macOS
/// temporary folders sit under /var -> /private/var. Resolve the trusted
/// parent folder only and never follow a link in the database name itself.
pub(crate) fn database_path(path: &Path) -> Result<PathBuf> {
    let dir = path.parent().ok_or("path")?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    Ok(dir
        .canonicalize()
        .map_err(|_| "path")?
        .join(path.file_name().ok_or("path")?))
}

fn mac(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let mut h = Hmac::<Sha256>::new_from_slice(key).expect("valid HMAC key size");
    h.update(data);
    h.finalize().into_bytes().into()
}

fn cipher(key: &[u8; 32]) -> Aes256Gcm {
    Aes256Gcm::new(&mac(key, b"hhh:local:encryption:1").into())
}

fn seal(cipher: &Aes256Gcm, aad: &[u8], msg: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|_| "random")?;
    let mut blob = cipher
        .encrypt(&nonce.into(), Payload { msg, aad })
        .map_err(|_| "encrypt")?;
    blob.extend_from_slice(&nonce);
    Ok(blob)
}

fn unseal(cipher: &Aes256Gcm, aad: &[u8], blob: &[u8]) -> Result<Vec<u8>> {
    let (msg, nonce) = blob.split_last_chunk::<12>().ok_or("decrypt")?;
    cipher
        .decrypt(nonce.into(), Payload { msg, aad })
        .map_err(|_| "decrypt")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Grant {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rebound_file: Option<String>,
    path: PathBuf,
    identity: Option<String>,
    exclusions: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    children: Vec<delegation::Delegation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preparing: Option<delegation::Delegation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual: Option<Vec<PathBuf>>,
}

fn read_grant(db: &Connection, cipher: &Aes256Gcm) -> Result<Grant> {
    let path: Vec<u8> = db
        .query_row("SELECT path FROM roots WHERE id=1", [], |r| r.get(0))
        .map_err(storage)?;
    let bytes = unseal(cipher, b"root", &path)?;
    if bytes.starts_with(b"{") {
        return serde_json::from_slice(&bytes).map_err(|_| "decrypt");
    }
    // Early CLI databases stored just the absolute path. Bind them on next explicit start.
    Ok(Grant {
        rebound_file: None,
        path: PathBuf::from(String::from_utf8(bytes).map_err(|_| "decrypt")?),
        identity: None,
        exclusions: vec![],
        children: vec![],
        manual: None,
        preparing: None,
    })
}

fn read_root(db: &Connection, cipher: &Aes256Gcm) -> Result<PathBuf> {
    Ok(read_grant(db, cipher)?.path)
}

/// Recover the original selection without creating a database or advancing its epoch.
pub fn database_root(db: &Path, key: [u8; 32]) -> Result<PathBuf> {
    let conn =
        Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(storage)?;
    read_root(&conn, &cipher(&key))
}

/// Read only the authenticated grant for a folder picked in a native
/// dialog. Never accept a new object occupying an old path as the old root.
pub fn matching_grant(
    db: &Path,
    key: [u8; 32],
    selected: &crate::scope::Scope,
) -> Result<(u64, bool)> {
    let conn =
        Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(storage)?;
    let grant = read_grant(&conn, &cipher(&key))?;
    if grant.identity != Some(selected.root_identity()?) {
        return Err("root_changed");
    }
    let rebound = grant.path == selected.root()
        && grant
            .rebound_file
            .as_deref()
            .is_some_and(|s| Some(s) == db.file_name().and_then(|v| v.to_str()));
    Ok((current_epoch(&conn)?, rebound))
}

fn version_aad(id: i64, previous: Option<i64>) -> String {
    format!("version:{id}:{}", previous.unwrap_or(0))
}

#[derive(serde::Deserialize)]
struct Version {
    local_changes: Option<Value>,
    origin: Option<Revision>,
    epoch: Option<u64>,
    relative: String,
    identity: String,
    hash: String,
    record: Value,
    evidence: Option<Value>,
    history: Option<Vec<String>>,
}

fn version(cipher: &Aes256Gcm, row: &rusqlite::Row<'_>) -> Result<(i64, Version)> {
    let id = row.get(0).map_err(storage)?;
    let previous = row.get(1).map_err(storage)?;
    let blob = row
        .get_ref(2)
        .map_err(storage)?
        .as_blob()
        .map_err(|_| "storage")?;
    let bytes = unseal(cipher, version_aad(id, previous).as_bytes(), blob)?;
    Ok((id, serde_json::from_slice(&bytes).map_err(|_| "decrypt")?))
}

fn latest(db: &Connection, cipher: &Aes256Gcm, tag: &[u8]) -> Result<Option<(i64, Version)>> {
    let mut statement = db
        .prepare(
            "SELECT id,previous,payload FROM versions WHERE path_key=? ORDER BY id DESC LIMIT 1",
        )
        .map_err(storage)?;
    let mut rows = statement.query([tag]).map_err(storage)?;
    rows.next()
        .map_err(storage)?
        .map(|row| version(cipher, row))
        .transpose()
}

// Immutable snapshots keep their original relative paths. A sealed location
// journal projects the latest binding across moves, including vacant sources.
fn current(db: &Connection, cipher: &Aes256Gcm, tag: &[u8]) -> Result<Option<(i64, Version)>> {
    let binding: Option<(i64, i64, Option<i64>, Vec<u8>)> = db.query_row(
        "SELECT seq,watermark,head,payload FROM locations WHERE path_key=? ORDER BY seq DESC LIMIT 1",
        [tag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(storage)?;
    let Some((seq, watermark, head, blob)) = binding else {
        return latest(db, cipher, tag);
    };
    let bytes = unseal(cipher, &location_aad(seq, watermark, head, tag), &blob)?;
    let relative = String::from_utf8(bytes).map_err(|_| "decrypt")?;
    if let Some(newer) = latest(db, cipher, tag)?
        && newer.0 > watermark
    {
        return Ok(Some(newer));
    }
    let Some(id) = head else { return Ok(None) };
    let mut stmt = db
        .prepare("SELECT id,previous,payload FROM versions WHERE id=?")
        .map_err(storage)?;
    let mut rows = stmt.query([id]).map_err(storage)?;
    let (_, mut snapshot) = version(cipher, rows.next().map_err(storage)?.ok_or("storage")?)?;
    snapshot.relative = relative;
    Ok(Some((id, snapshot)))
}

fn location_aad(seq: i64, watermark: i64, head: Option<i64>, tag: &[u8]) -> Vec<u8> {
    let mut aad = format!("location:{seq}:{watermark}:{}:", head.unwrap_or(0)).into_bytes();
    aad.extend_from_slice(tag);
    aad
}

fn current_epoch(db: &Connection) -> Result<u64> {
    let epoch: i64 = db
        .query_row("SELECT epoch FROM roots WHERE id=1", [], |row| row.get(0))
        .map_err(storage)?;
    epoch.try_into().map_err(|_| "storage")
}

fn insert_version(
    tx: &Connection,
    cipher: &Aes256Gcm,
    tag: &[u8; 32],
    input: &Commit<'_>,
    evidence: Option<&Value>,
    origin: Option<Revision>,
    local_changes: Option<&Value>,
) -> Result<i64> {
    let id: i64 = tx
        .query_row("SELECT coalesce(max(id),0)+1 FROM versions", [], |row| {
            row.get(0)
        })
        .map_err(storage)?;
    let mut data = json!({"relative":input.relative,"identity":input.identity,"hash":input.hash,"record":input.record});
    if let Some(r) = origin {
        data["origin"] = json!(r);
    }
    if let Some(changes) = local_changes {
        data["local_changes"] = changes.clone();
    }
    if evidence.is_none()
        && matches!(
            input.record["observation"]["source"].as_str(),
            Some("local_snapshot" | "rescan")
        )
    {
        data["epoch"] = json!(input.epoch);
    }
    if input.record["observation"]["format"] == "psd"
        && let Some(blocks) = input.tokens
        && let Some(events) = crate::reader::history(blocks)
        && !events.is_empty()
    {
        data["history"] = json!(events);
    }
    if let Some(info) = evidence {
        data["evidence"] = info.clone();
    }
    let payload = seal(
        cipher,
        version_aad(id, input.previous).as_bytes(),
        &serde_json::to_vec(&data).map_err(|_| "invalid")?,
    )?;
    tx.execute(
        "INSERT INTO versions(id,path_key,previous,payload) VALUES(?,?,?,?)",
        params![id, tag, input.previous, payload],
    )
    .map_err(storage)?;
    Ok(id)
}

fn save_tokens(tx: &Connection, cipher: &Aes256Gcm, id: i64, tokens: &[[u8; 32]]) -> Result<()> {
    let blob = seal(
        cipher,
        format!("tokens:1.0.0:{id}").as_bytes(),
        tokens.as_flattened(),
    )?;
    tx.execute(
        "INSERT INTO comparison_cache(version,tokens) VALUES(?,?)",
        params![id, blob],
    )
    .map_err(storage)?;
    tx.execute(
        "DELETE FROM comparison_cache WHERE version IN (
                SELECT version FROM (
                    SELECT version, sum(length(tokens)) OVER (ORDER BY version DESC) AS total
                    FROM comparison_cache
                ) WHERE total > 1073741824
            )",
        [],
    )
    .map_err(storage)?;
    Ok(())
}

impl Store {
    pub fn open(db: &Path, root: &Path, key: [u8; 32]) -> Result<Self> {
        if rusqlite::version_number() < 3_051_003 {
            return Err("sqlite_version");
        }
        let path = root.to_str().ok_or("path")?;
        let mut db = Connection::open_with_flags(
            db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .map_err(storage)?;
        // Reject newer databases before touching their journaling mode.
        // Repeat the check inside the writer transaction for a racing open.
        if !matches!(migration::schema(&db)?, 0 | 1)
            || db.table_exists(None, "tracking_meta").map_err(storage)?
        {
            return Err("schema");
        }
        let journal: String = db
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .map_err(storage)?;
        if journal != "wal" {
            return Err("storage");
        }
        db.execute_batch(
            "PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;",
        )
        .map_err(storage)?;

        let cipher = cipher(&key);
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if tx.table_exists(None, "tracking_meta").map_err(storage)? {
            return Err("schema");
        }
        match tx
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .map_err(storage)?
        {
            0 => {
                tx.execute_batch(include_str!("../migrations/001_local.sql"))
                    .map_err(storage)?;
                tx.execute(
                    "INSERT INTO roots(id,path) VALUES(1,?)",
                    [seal(&cipher, b"root", path.as_bytes())?],
                )
                .map_err(storage)?;
            }
            1 => {
                if read_root(&tx, &cipher)? != root {
                    return Err("root_mismatch");
                }
            }
            _ => return Err("schema"),
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS locations(
             seq INTEGER PRIMARY KEY, path_key BLOB NOT NULL, watermark INTEGER NOT NULL,
             head INTEGER REFERENCES versions(id),payload BLOB NOT NULL) STRICT;
             CREATE INDEX IF NOT EXISTS location_head ON locations(path_key,seq DESC);",
        )
        .map_err(storage)?;
        tx.execute_batch(detail::DDL).map_err(storage)?;
        tx.execute_batch(scenes::DDL).map_err(storage)?;
        tx.execute_batch(revisions::DDL).map_err(storage)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS bindings(version INTEGER PRIMARY KEY REFERENCES versions(id), identity BLOB NOT NULL) STRICT;").map_err(storage)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS local_edits(version INTEGER PRIMARY KEY REFERENCES versions(id) ON DELETE CASCADE, payload BLOB NOT NULL) STRICT;").map_err(storage)?;
        tx.commit().map_err(storage)?;
        let path_mac = Hmac::<Sha256>::new_from_slice(&mac(&key, b"hhh:local:path:1"))
            .map_err(|_| "key_invalid")?;
        Ok(Self {
            db,
            cipher,
            path_mac,
        })
    }

    pub fn exclusions(&self) -> Result<Vec<PathBuf>> {
        Ok(read_grant(&self.db, &self.cipher)?.exclusions)
    }
    // A missing flag on a later invocation must never widen the original scope.
    pub fn bind_scope(&mut self, identity: String, additions: &[PathBuf]) -> Result<Vec<PathBuf>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut grant = read_grant(&tx, &self.cipher)?;
        if grant.identity.as_ref().is_some_and(|id| id != &identity) {
            return Err("root_changed");
        }
        grant.identity = Some(identity);
        for path in additions {
            if let Some(manual) = &mut grant.manual
                && !manual.contains(path)
            {
                manual.push(path.clone());
            }
            if !grant.exclusions.contains(path) {
                detail::invalidate(&tx, &self.cipher)?;
                grant.exclusions.push(path.clone());
            }
        }
        let bytes = serde_json::to_vec(&grant).map_err(|_| "path")?;
        tx.execute(
            "UPDATE roots SET path=? WHERE id=1",
            [seal(&self.cipher, b"root", &bytes)?],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(grant.exclusions)
    }

    pub fn begin_epoch(&mut self) -> Result<u64> {
        let tx = self.db.transaction().map_err(storage)?;
        tx.execute("UPDATE roots SET epoch=epoch+1 WHERE id=1", [])
            .map_err(storage)?;
        let epoch = current_epoch(&tx)?;
        tx.commit().map_err(storage)?;
        Ok(epoch)
    }

    fn path_key(&self, relative: &str) -> [u8; 32] {
        let mut h = self.path_mac.clone();
        h.update(relative.as_bytes());
        h.finalize().into_bytes().into()
    }

    pub fn head(&self, relative: &str) -> Result<Option<Head>> {
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        let Some((id, v)) = current(&tx, &self.cipher, &self.path_key(relative))? else {
            return Ok(None);
        };
        if v.relative != relative {
            return Err("decrypt");
        }
        let tokens = lineage::cached(&tx, &self.cipher, id)?;
        let identity = revisions::binding(&tx, &self.cipher, id, &v.identity)?;
        revisions::verify_origin(&tx, id, v.origin)?;
        let revision =
            revisions::lookup(&tx, &self.cipher, id, &self.path_key(relative), &identity)?;
        Ok(Some(Head {
            revision,
            id,
            identity,
            hash: v.hash,
            tokens,
        }))
    }

    /// The observer checks generation and scope before this call. Check the
    /// durable epoch and predecessor under the same write lock as the insert.
    pub fn commit(&mut self, input: Commit<'_>) -> Result<Option<i64>> {
        let expected = self.head(input.relative)?.and_then(|head| head.revision);
        self.commit_observed(input, None, None, expected, None)
    }

    pub(crate) fn commit_observed(
        &mut self,
        input: Commit<'_>,
        moved_from: Option<&str>,
        intent: Option<i64>,
        expected: Option<Revision>,
        local_changes: Option<&detail::Extras>,
    ) -> Result<Option<i64>> {
        self.commit_verified(&Verified {
            input,
            moved_from,
            intent,
            expected,
            local_changes,
            repair: None,
        })
    }
    pub(crate) fn commit_verified(&self, entry: &Verified<'_>) -> Result<Option<i64>> {
        Ok(self.commit_group(std::slice::from_ref(entry))?[0])
    }
    #[cfg(test)]
    pub(crate) fn wait_for_locks(&self, limit: std::time::Duration) {
        self.db.busy_timeout(limit).unwrap();
    }
    /// All entries become durable together, or none does. Each one still
    /// proves its own epoch, permission, ticket and predecessor.
    pub(crate) fn commit_group(&self, entries: &[Verified<'_>]) -> Result<Vec<Option<i64>>> {
        self.commit_together(entries).map_err(|refused| refused.0)
    }
    /// The flag tells that the transaction never began, as when another
    /// program keeps the database locked. Trying each entry alone would only
    /// wait as long again.
    pub(crate) fn commit_together(
        &self,
        entries: &[Verified<'_>],
    ) -> std::result::Result<Vec<Option<i64>>, (&'static str, bool)> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(|e| (storage(e), true))?;
        self.write_group(tx, entries).map_err(|e| (e, false))
    }
    fn write_group(
        &self,
        mut tx: rusqlite::Transaction<'_>,
        entries: &[Verified<'_>],
    ) -> Result<Vec<Option<i64>>> {
        let mut ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let input = entry.input;
            let detailed = input.previous.is_some()
                && input.record["observation"]["source"] == "local_snapshot";
            let id = self.write_observed(
                &mut tx,
                input,
                entry.moved_from,
                entry.intent,
                entry.expected,
                entry.local_changes,
            )?;
            if let Some(receipt) = entry.repair
                && !(detailed && id.is_some())
            {
                self.save_repair(receipt)?
            }
            ids.push(id);
        }
        tx.commit().map_err(storage)?;
        Ok(ids)
    }
    pub(crate) fn commit_baselines<'a>(
        &self,
        entries: impl Iterator<Item = (Commit<'a>, Option<Revision>, Option<&'a detail::Extras>)>,
    ) -> Result<()> {
        let mut tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(storage)?;
        for (input, expected, changes) in entries {
            self.write_observed(&mut tx, input, None, None, expected, changes)?;
        }
        tx.commit().map_err(storage)
    }
    fn write_observed(
        &self,
        tx: &mut rusqlite::Transaction<'_>,
        input: Commit<'_>,
        moved_from: Option<&str>,
        intent: Option<i64>,
        expected: Option<Revision>,
        local_changes: Option<&detail::Extras>,
    ) -> Result<Option<i64>> {
        let tag = self.path_key(input.relative);
        let source = moved_from.map(|name| self.path_key(name));
        let epoch = current_epoch(tx)?;
        if input.epoch != epoch || epoch == 0 {
            return Err("stale");
        }
        let mut current = current(tx, &self.cipher, &tag)?;
        if let Some(seq) = intent {
            queue::finish_claimed(
                tx,
                &self.cipher,
                epoch,
                seq,
                &tag,
                input.relative,
                current.as_ref().map(|x| x.0),
            )?;
        }
        if let (Some(from), Some(old_tag)) = (moved_from, source) {
            if current.is_some() || old_tag == tag {
                return Err("stale");
            }
            let (id, mut old) = self::current(tx, &self.cipher, &old_tag)?.ok_or("stale")?;
            if old.relative != from || Some(id) != input.previous {
                return Err("stale");
            }
            folders::relocate(
                tx,
                &self.cipher,
                (&old_tag, from),
                (&tag, input.relative),
                id,
            )?;
            old.relative = input.relative.to_owned();
            current = Some((id, old));
        }
        let next = revisions::next(
            tx,
            &self.cipher,
            source.as_ref().unwrap_or(&tag),
            current.as_ref(),
            expected,
            input.previous.is_some(),
        )?;
        if let Some(expected) = input.previous {
            let Some((id, v)) = &current else {
                return Err("stale");
            };
            if expected != *id || v.relative != input.relative {
                return Err("stale");
            }
            if v.hash == input.hash {
                // A replace-save can change the file ID without changing the version.
                let binding = seal(
                    &self.cipher,
                    format!("binding:{id}").as_bytes(),
                    input.identity.as_bytes(),
                )?;
                tx.execute(
                    "INSERT OR REPLACE INTO bindings(version,identity) VALUES(?,?)",
                    params![id, binding],
                )
                .map_err(storage)?;
                next.append(tx, &self.cipher, *id, &tag, input.identity)?;
                return Ok(None);
            }
        }
        if input.previous.is_none()
            && current
                .as_ref()
                .is_some_and(|(_, v)| v.evidence.is_some() && v.hash == input.hash)
        {
            return Ok(None);
        }
        let id = insert_version(
            tx,
            &self.cipher,
            &tag,
            &input,
            None,
            Some(next),
            local_changes.and_then(|x| x.legacy.as_ref()),
        )?;
        if local_changes.is_some() || current.is_some() {
            // Keep optional writes and retirement in one savepoint. If a detail
            // fails, undo its partial basis and still try to retire the old one.
            // A failed rollback (e.g. SQLite aborted the outer transaction)
            // must stop the entire save.
            let mut part = tx.savepoint().map_err(storage)?;
            if let Some(extra) = local_changes
                && self.put_detail(&part, id, &input, extra).is_err()
            {
                part.rollback().map_err(storage)?;
            }
            if let Some((old, _)) = &current
                && part
                    .execute("DELETE FROM recording_basis WHERE version=?", [old])
                    .is_err()
            {
                part.finish().map_err(storage)?;
            } else {
                part.commit().map_err(storage)?;
            }
        }
        next.append(tx, &self.cipher, id, &tag, input.identity)?;
        if let Some((old, prior)) = current {
            tx.execute("DELETE FROM bindings WHERE version=?", [old])
                .map_err(storage)?;
            if prior.evidence.is_none() {
                tx.execute("DELETE FROM comparison_cache WHERE version=?", [old])
                    .map_err(storage)?;
            }
        }
        if let Some(tokens) = input.tokens {
            save_tokens(tx, &self.cipher, id, tokens)?;
        }
        Ok(Some(id))
    }

    /// Includes private paths. Never forward these rows directly to an export.
    pub fn rows(&self) -> Result<Vec<Value>> {
        read_rows(&self.db, &self.cipher)
    }
}

fn read_rows(db: &Connection, cipher: &Aes256Gcm) -> Result<Vec<Value>> {
    scoped_rows(db, cipher, false)
}
fn scoped_rows(db: &Connection, cipher: &Aes256Gcm, report: bool) -> Result<Vec<Value>> {
    let mut stmt = db
        .prepare("SELECT id,previous,payload FROM versions ORDER BY id")
        .map_err(storage)?;
    let mut cursor = stmt.query([]).map_err(storage)?;
    let mut rows = Vec::new();
    while let Some(row) = cursor.next().map_err(storage)? {
        let (id, v) = version(cipher, row)?;
        let epoch = v.epoch;
        let mut item = lineage::row(db, cipher, id, v)?;
        if let Some(epoch) = epoch {
            item["epoch"] = json!(epoch);
            item["previous"] = json!(row.get::<_, Option<i64>>(1).map_err(storage)?);
        }
        rows.push(item);
    }
    corrections::project(db, cipher, &mut rows)?;
    // Reapply today's exclusions to the local projection only. Historical
    // location records stay immutable, including during offline recovery.
    let exclusions = delegation::manual(&read_grant(db, cipher)?);
    if !exclusions.is_empty() {
        let excluded = exclusions
            .iter()
            .map(|p| crate::scope::relative_key(p))
            .collect::<Result<Vec<_>>>()?;
        let allowed = |v: &Value| {
            v.as_str().is_some_and(|name| {
                crate::scope::relative_key(Path::new(name))
                    .is_ok_and(|p| !excluded.iter().any(|prefix| p.starts_with(prefix)))
            })
        };
        rows.retain_mut(|row| {
            if let Some(prior) = row.get_mut("priorRelatives").and_then(Value::as_array_mut) {
                prior.retain(allowed);
                if prior.is_empty() {
                    row.as_object_mut().unwrap().remove("priorRelatives");
                }
            }
            allowed(&row["relative"]) && row.get("currentRelative").is_none_or(allowed)
        });
        let visible: std::collections::BTreeSet<_> =
            rows.iter().filter_map(|r| r["id"].as_i64()).collect();
        for row in &mut rows {
            if row["earlier"]
                .as_i64()
                .is_some_and(|p| !visible.contains(&p))
            {
                lineage::hide_parent(db, cipher, row)?;
            }
            if row["previous"]
                .as_i64()
                .is_some_and(|p| !visible.contains(&p))
            {
                // The file can still be in scope after a move even though
                // its former location and the comparison basis are private.
                row["previous"] = Value::Null;
                // Keep the private withholding marker until the report has
                // removed the corrected row and any associated scene.
                if !report {
                    row.as_object_mut().ok_or("invalid")?.remove("correction");
                }
                if row["record"]["observation"]["state"] == "changed" {
                    corrections::withhold_change(row, "missing_basis")?;
                }
            }
        }
    }
    let _ = detail::project(db, cipher, &mut rows);
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const KEY: [u8; 32] = [0xda; 32];
    const NAME: &str = "private-plan.docx";

    fn input(epoch: u64, previous: Option<i64>, hash: &'static str) -> Commit<'static> {
        Commit {
            epoch,
            previous,
            relative: NAME,
            identity: "private-handle",
            hash,
            record: &Value::Null,
            tokens: Some(&[[0x9f; 32]]),
        }
    }

    #[test]
    fn restart_rejects_wrong_root_or_key_and_keeps_details_out_of_db_and_wal() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("test.sqlite");
        let root = dir.path().join("private-root");
        assert!(database_root(&db, KEY).is_err());
        assert!(!db.exists());
        let mut store = Store::open(&db, &root, KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let record = json!({"status":"private-state"});
        let id = store
            .commit(Commit {
                record: &record,
                ..input(epoch, None, "private-hash")
            })
            .unwrap()
            .unwrap();
        let check = || {
            for file in std::fs::read_dir(dir.path()).unwrap() {
                let bytes = std::fs::read(file.unwrap().path()).unwrap();
                for secret in ["private-".as_bytes(), &KEY, &[0x9f; 32]] {
                    assert!(!bytes.windows(secret.len()).any(|w| w == secret));
                }
            }
        };
        check();
        drop(store);
        check();
        assert!(Store::open(&db, dir.path(), KEY).is_err());
        assert!(Store::open(&db, &root, [8; 32]).is_err());
        assert_eq!(database_root(&db, KEY).unwrap(), root);
        let reopened = Store::open(&db, &root, KEY).unwrap();
        let head = reopened.head(NAME).unwrap().unwrap();
        assert_eq!(head.id, id);
        assert_eq!(head.hash, "private-hash");
        assert_eq!(head.identity, "private-handle");
        assert_eq!(head.tokens.unwrap(), [[0x9f; 32]]);
        assert_eq!(
            reopened.rows().unwrap(),
            [json!({"id":id,"relative":NAME,"record":record})]
        );
    }

    #[test]
    fn stale_results_and_duplicates_cannot_advance_heads_or_join_streams() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("test.sqlite");
        let mut store = Store::open(&db, dir.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let a = store.commit(input(epoch, None, "A")).unwrap();
        assert!(a.is_some());
        assert_eq!(store.commit(input(epoch, a, "A")), Ok(None));
        let mut resumed = Store::open(&db, dir.path(), KEY).unwrap();
        let next = resumed.begin_epoch().unwrap();
        assert_eq!(store.commit(input(epoch, a, "B")), Err("stale"));
        assert_eq!(
            resumed.commit(Commit {
                relative: "other.docx",
                ..input(next, a, "B")
            }),
            Err("stale")
        );
        let b = resumed.commit(input(next, a, "B")).unwrap();
        assert_eq!(resumed.commit(input(next, a, "C")), Err("stale"));
        let again = resumed
            .commit(Commit {
                tokens: Some(&[]),
                ..input(next, b, "A")
            })
            .unwrap()
            .unwrap();
        assert_eq!(resumed.head(NAME).unwrap().unwrap().tokens, Some(vec![]));
        let split = resumed
            .commit(Commit {
                tokens: None,
                ..input(next, None, "A")
            })
            .unwrap()
            .unwrap();
        assert_eq!(resumed.head(NAME).unwrap().unwrap().tokens, None);
        assert_eq!(resumed.commit(input(next, Some(again), "C")), Err("stale"));
        let ids: Vec<_> = resumed
            .rows()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_i64())
            .collect();
        assert_eq!(ids, [a, b, Some(again), Some(split)]);
    }

    #[test]
    fn sqlite_full_while_updating_cache_rolls_back_even_after_restart() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("test.sqlite");
        let mut store = Store::open(&db, dir.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let first = store.commit(input(epoch, None, "A")).unwrap();
        store.db.execute_batch("PRAGMA max_page_count=1").unwrap();
        let large = vec![[4; 32]; 4096];
        assert_eq!(
            store.commit(Commit {
                tokens: Some(&large),
                ..input(epoch, first, "B")
            }),
            Err("full")
        );
        drop(store);
        let mut recovered = Store::open(&db, dir.path(), KEY).unwrap();
        assert_eq!(recovered.rows().unwrap().len(), 1);
        let head = recovered.head(NAME).unwrap().unwrap();
        assert_eq!(head.hash, "A");
        assert_eq!(head.tokens.unwrap(), [[0x9f; 32]]);
        let epoch = recovered.begin_epoch().unwrap();
        assert!(
            recovered
                .commit(input(epoch, first, "B"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn swapping_encrypted_payloads_cannot_change_a_version_or_its_basis() {
        let dir = tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("test.sqlite"), dir.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let a = store.commit(input(epoch, None, "A")).unwrap();
        store.commit(input(epoch, a, "B")).unwrap();
        store
            .db
            .execute_batch(
                "UPDATE versions SET payload=(SELECT payload FROM versions WHERE id=1) WHERE id=2",
            )
            .unwrap();
        assert!(store.rows().is_err());
        assert!(store.head(NAME).is_err());
    }
}
