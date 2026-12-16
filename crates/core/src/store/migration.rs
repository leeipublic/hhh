//! Exclusive, verified v1 backup and staged v2 migration. There is no
//! startup switch to v2. The v1 writer and its key stay at their original path.
use super::*;
mod audit;
mod cutover;
mod publish;
pub use cutover::{CopyState, activate_copy, read_selected_rows, rollback_copy, staged_status};
use rusqlite::backup::{Backup, StepResult};

pub(super) fn schema(db: &Connection) -> Result<i64> {
    db.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(storage)
}

fn verify(db: &Connection) -> Result<()> {
    let integrity: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(storage)?;
    if integrity != "ok"
        || db
            .prepare("PRAGMA foreign_key_check")
            .map_err(storage)?
            .exists([])
            .map_err(storage)?
    {
        return Err("integrity");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn available(dir: &Path) -> Result<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(dir.as_os_str().as_bytes()).map_err(|_| "path")?;
    let mut stats = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: NUL-terminated path and writable output, read only after success.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return Err("storage");
        }
        stats.assume_init()
    };
    Ok(u64::from(stats.f_bavail).saturating_mul(stats.f_frsize))
}

#[cfg(windows)]
fn available(dir: &Path) -> Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut bytes = 0;
    // SAFETY: path is terminated; the two unused outputs are optional.
    if unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err("storage");
    }
    Ok(bytes)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn available(_: &Path) -> Result<u64> {
    Err("unsupported")
}

// macOS temporary directories may be under /var -> /private/var. Resolve
// trusted parent components only, and keep NOFOLLOW on the database itself.
fn database_path(path: &Path) -> Result<PathBuf> {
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

pub(super) fn exclusive(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        database_path(path)?,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    db.busy_timeout(std::time::Duration::ZERO)
        .map_err(storage)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA locking_mode=EXCLUSIVE; PRAGMA synchronous=FULL;").map_err(storage)?;
    Ok(db)
}

/// Create a v1 recovery copy or restore it to a new private location.
/// Never overwrite an existing database or allocate a second vault key.
pub fn backup_v1(source: &Path, destination: &Path, key: [u8; 32]) -> Result<()> {
    let src = exclusive(source)?;
    backup(&src, destination, &key, None, None)
}

/// Only the destination changes format. The original remains writable with v1.
pub fn prepare_copy(source: &Path, destination: &Path, key: [u8; 32]) -> Result<()> {
    let src = exclusive(source)?;
    backup(&src, destination, &key, Some(0), None)
}

fn ready_for_upgrade(src: &Connection, cipher: &Aes256Gcm) -> Result<()> {
    // Undispatched scan paths are represented by a single root marker.
    if audit::populated(src, "live_scan_state")? || audit::populated(src, "live_scan_checkpoint")? {
        let (epoch, payload): (i64, Vec<u8>) = src
            .query_row(
                "SELECT epoch,payload FROM live_scan_state WHERE root=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage)?;
        // Older stores have the original marker only. Once the richer
        // proof exists a clean bit alone must never authorize conversion.
        if u64::try_from(epoch).ok() != Some(current_epoch(src)?)
            || unseal(cipher, &queue::scan_aad(epoch), &payload)? != [0]
            || (src
                .table_exists(None, "live_scan_checkpoint")
                .map_err(storage)?
                && !queue::clean_scan(src, cipher, epoch)?)
        {
            return Err("incompatible_history");
        }
    }
    // Do not convert unfinished jobs into completed observations.
    for table in [
        "scene_settings",
        "live_intents",
        "live_pending_folder",
        "import_run",
        "import_progress",
    ] {
        if audit::populated(src, table)? {
            return Err("incompatible_history");
        }
    }
    Ok(())
}

fn backup(
    src: &Connection,
    destination: &Path,
    key: &[u8; 32],
    first_batch: Option<u16>,
    expected: Option<[u8; 32]>,
) -> Result<()> {
    let cipher = &cipher(key);
    // A read-only descriptor cannot acquire the SQLite WAL exclusive lock.
    // Retain query_only and the lease throughout the verified backup.
    src.execute_batch("PRAGMA query_only=ON; BEGIN;")
        .map_err(storage)?;
    if schema(src)? != 1 || src.table_exists(None, "tracking_meta").map_err(storage)? {
        return Err("schema");
    }
    let journal: String = src
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .map_err(storage)?;
    if journal != "wal" {
        return Err("schema");
    }
    let grant = read_grant(src, cipher)?;
    verify(src)?;
    let dest = database_path(destination)?;
    if grant.identity.is_some() && root_parts(&dest)?.starts_with(&root_parts(&grant.path)?) {
        return Err("overlap");
    }
    if first_batch.is_some() {
        ready_for_upgrade(src, cipher)?;
    }
    if let Some(expected) = expected
        && audit::fingerprint(src)? != expected
    {
        return Err("wrong_backup");
    }
    audit::rows(src, cipher, &mac(key, b"hhh:local:path:1"))?;
    let destination = dest.as_path();
    let parent = destination.parent().ok_or("path")?;
    let bytes: i64 = src
        .query_row(
            "SELECT page_count * page_size FROM pragma_page_count,pragma_page_size",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let bytes = u64::try_from(bytes).map_err(|_| "storage")?;
    // Allow for the copied pages, WAL and auxiliary indexes. SQLite can
    // still report FULL if free space changes after the estimate.
    if available(parent)? < bytes.saturating_mul(3).saturating_add(1024 * 1024) {
        return Err("full");
    }
    publish::verified(destination, |destination| {
        let mut opts = std::fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.write(true)
            .create_new(true)
            .open(destination)
            .map_err(|_| "create")?;
        let mut dst = exclusive(destination)?;
        {
            let backup = Backup::new(src, &mut dst).map_err(storage)?;
            loop {
                match backup.step(128).map_err(storage)? {
                    StepResult::More => continue,
                    StepResult::Done => break,
                    _ => return Err("busy"),
                }
            }
        }
        verify(&dst)?;
        if schema(&dst)? != 1 {
            return Err("integrity");
        }
        read_grant(&dst, cipher)?;
        for &name in audit::TABLES {
            if !src.table_exists(None, name).map_err(storage)? {
                continue;
            }
            // Compare ciphertext as well as counters. Stream at most one row
            // from each side without materializing the whole comparison cache.
            let sql = format!("SELECT * FROM {name} ORDER BY rowid");
            let mut a = src.prepare(&sql).map_err(storage)?;
            let mut b = dst.prepare(&sql).map_err(storage)?;
            let columns = a.column_count();
            if columns != b.column_count() {
                return Err("integrity");
            }
            let mut left = a.query([]).map_err(storage)?;
            let mut right = b.query([]).map_err(storage)?;
            loop {
                match (
                    left.next().map_err(storage)?,
                    right.next().map_err(storage)?,
                ) {
                    (None, None) => break,
                    (Some(x), Some(y)) => {
                        for i in 0..columns {
                            if x.get_ref(i).map_err(storage)? != y.get_ref(i).map_err(storage)? {
                                return Err("integrity");
                            }
                        }
                    }
                    _ => return Err("integrity"),
                }
            }
        }
        if let Some(batch) = first_batch {
            install(&mut dst, cipher)?;
            if batch > 0 {
                backfill_batch(&mut dst, *key, batch)?;
            }
            inspect(&dst, cipher)?;
        }
        Ok(dst)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct UpgradeStatus {
    pub mapped: i64,
    pub total: i64,
    pub complete: bool,
}

pub fn stage_upgrade(
    source: &Path,
    destination: &Path,
    key: [u8; 32],
    batch_size: u16,
) -> Result<UpgradeStatus> {
    if batch_size == 0 {
        return Err("limit");
    }
    let src = exclusive(source)?;
    backup(&src, destination, &key, Some(batch_size), None)?;
    upgrade_status(destination, key)
}

pub fn resume_upgrade(copy: &Path, key: [u8; 32], batch_size: u16) -> Result<UpgradeStatus> {
    backfill(copy, key, batch_size)?;
    upgrade_status(copy, key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ReadStatus {
    pub schema: i64,
    pub mapped: i64,
    pub total: i64,
    pub complete: bool,
    pub forward_only: bool,
}

fn reader(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        database_path(path)?,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN;")
        .map_err(storage)?;
    Ok(db)
}

/// UI-only status. Do not claim readiness for the original v1 database.
/// No project path, key, record, approval or writable handle is returned.
pub fn read_status(path: &Path, key: [u8; 32]) -> Result<ReadStatus> {
    status(&reader(path)?, &cipher(&key))
}

fn status(db: &Connection, cipher: &Aes256Gcm) -> Result<ReadStatus> {
    let schema = schema(db)?;
    if schema == 1 && db.table_exists(None, "tracking_meta").map_err(storage)? {
        return Err("schema");
    }
    read_grant(db, cipher)?;
    match schema {
        1 => Ok(ReadStatus {
            schema,
            mapped: 0,
            total: db
                .query_row("SELECT count(*) FROM versions", [], |r| r.get(0))
                .map_err(storage)?,
            complete: false,
            forward_only: false,
        }),
        2 => {
            let (_, forward_only) = audit::origin(db, cipher)?;
            let status = inspect(db, cipher)?;
            Ok(ReadStatus {
                schema,
                mapped: status.mapped,
                total: status.total,
                complete: status.complete,
                forward_only,
            })
        }
        _ => Err("schema"),
    }
}

/// Restore to a new private path only. Retain both source leases through
/// the byte comparison, so a racing writer cannot invalidate the decision.
pub fn restore_v1(
    copy: &Path,
    backup_path: &Path,
    destination: &Path,
    key: [u8; 32],
) -> Result<()> {
    let db = exclusive(copy)?;
    db.execute_batch("PRAGMA query_only=ON; BEGIN;")
        .map_err(storage)?;
    if schema(&db)? != 2 {
        return Err("schema");
    }
    let cipher = cipher(&key);
    read_grant(&db, &cipher)?;
    let (digest, forward) = audit::origin(&db, &cipher)?;
    if forward || audit::fingerprint(&db)? != digest {
        return Err("forward_only");
    }
    let source = exclusive(backup_path)?;
    backup(&source, destination, &key, None, Some(digest))
}

pub fn upgrade_status(copy: &Path, key: [u8; 32]) -> Result<UpgradeStatus> {
    let db = reader(copy)?;
    if schema(&db)? != 2 {
        return Err("schema");
    }
    let cipher = cipher(&key);
    read_grant(&db, &cipher)?;
    inspect(&db, &cipher)
}

pub(super) fn queue_ready(db: &Connection, cipher: &Aes256Gcm) -> Result<()> {
    if audit::populated(db, "locations")? || audit::populated(db, "live_corrections")? {
        // This rehearsal queue still compares heads by original path.
        return Err("incompatible_history");
    }
    if !inspect(db, cipher)?.complete {
        return Err("incomplete");
    }
    Ok(())
}

fn verify_legacy(db: &Connection, cipher: &Aes256Gcm) -> Result<()> {
    // Starting a queue disables rollback, but never waives verification.
    let (digest, _) = audit::origin(db, cipher)?;
    if audit::fingerprint(db)? != digest {
        return Err("integrity");
    }
    Ok(())
}

fn inspect(db: &Connection, cipher: &Aes256Gcm) -> Result<UpgradeStatus> {
    verify_legacy(db, cipher)?;
    let (mapped, total, valid): (i64, i64, bool) = db
        .query_row(
            "SELECT (SELECT count(*) FROM version_files),(SELECT count(*) FROM versions),
           backfill_cursor=(SELECT coalesce(max(version),0) FROM version_files)
           AND next_version=(SELECT coalesce(max(id),0)+1 FROM versions)
           AND NOT EXISTS(SELECT 1 FROM versions v LEFT JOIN version_files f ON f.version=v.id
             LEFT JOIN version_files p ON p.version=v.previous
             WHERE v.id<=backfill_cursor AND (f.version IS NULL OR f.seq IS NOT NULL
                  OR (v.previous IS NOT NULL AND f.logical_file_id IS NOT p.logical_file_id)))
           FROM tracking_meta WHERE root=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(storage)?;
    if !valid || mapped > total {
        return Err("integrity");
    }
    let complete = mapped == total;
    {
        verify(db)?;
        audit::mappings(db, cipher)?;
        let invalid: bool = db
            .query_row(
                "SELECT EXISTS(
            SELECT 1 FROM logical_files l LEFT JOIN version_files f USING(logical_file_id)
            LEFT JOIN versions v ON v.id=f.version
            GROUP BY l.logical_file_id HAVING max(f.version) IS NOT l.head
              OR count(f.version)<>l.revision OR sum(v.previous IS NULL)<>1)",
                [],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if invalid {
            return Err("integrity");
        }
    }
    Ok(UpgradeStatus {
        mapped,
        total,
        complete,
    })
}

fn install(db: &mut Connection, cipher: &Aes256Gcm) -> Result<()> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Exclusive)
        .map_err(storage)?;
    if schema(&tx)? != 1 {
        return Err("schema");
    }
    read_grant(&tx, cipher)?;
    let digest = audit::fingerprint(&tx)?;
    let mut project = [0u8; 16];
    getrandom::fill(&mut project).map_err(|_| "random")?;
    tx.execute_batch(include_str!("../../migrations/002_tracking.sql"))
        .map_err(storage)?;
    tx.execute(
        "INSERT INTO tracking_meta(root,project_id,next_seq,next_version,revision)
        SELECT 1,?,1,coalesce(max(id),0)+1,0 FROM versions",
        [project],
    )
    .map_err(storage)?;
    audit::checkpoint(&tx, cipher, &digest)?;
    for table in [
        "versions",
        "tracking_events",
        "analyses",
        "asset_refs",
        "activity_spans",
        "work_sessions",
        "lineage_edges",
        "path_history",
        "scan_checkpoints",
    ] {
        tx.execute_batch(&format!("CREATE TRIGGER migration_write_{table} AFTER INSERT ON {table} BEGIN UPDATE migration_origin SET forward_only=1; END;")).map_err(storage)?;
    }
    for table in [
        "corrections",
        "history_evidence",
        "version_files",
        "logical_files",
        "analysis_jobs",
        "session_members",
    ] {
        tx.execute_batch(&format!("CREATE TRIGGER migration_append_{table} AFTER INSERT ON {table} WHEN (SELECT backfill_cursor=next_version-1 FROM tracking_meta WHERE root=1) BEGIN UPDATE migration_origin SET forward_only=1; END;")).map_err(storage)?;
    }
    verify(&tx)?;
    tx.commit().map_err(storage)
}

/// Returns the number of mappings committed. Zero means this copy is caught up.
/// A batch can be retried after interruption without repeating its writes.
pub fn backfill(copy: &Path, key: [u8; 32], limit: u16) -> Result<usize> {
    if limit == 0 {
        return Err("limit");
    }
    backfill_batch(&mut exclusive(copy)?, key, limit)
}

fn backfill_batch(db: &mut Connection, key: [u8; 32], limit: u16) -> Result<usize> {
    let cipher = cipher(&key);
    let path_key = mac(&key, b"hhh:local:path:1");
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Exclusive)
        .map_err(storage)?;
    if schema(&tx)? != 2 {
        return Err("schema");
    }
    read_grant(&tx, &cipher)?;
    let (digest, forward) = audit::origin(&tx, &cipher)?;
    if forward {
        return Err("forward_only");
    }
    let moved = audit::populated(&tx, "locations")?;
    let (project, mut cursor): ([u8; 16], i64) = tx
        .query_row(
            "SELECT project_id,backfill_cursor FROM tracking_meta WHERE root=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    let mut count = 0;
    {
        let mut stmt = tx
            .prepare(
                "SELECT id,previous,payload,path_key FROM versions WHERE id>? ORDER BY id LIMIT ?",
            )
            .map_err(storage)?;
        let mut rows = stmt.query(params![cursor, limit]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let (id, v) = version(&cipher, row)?;
            let path: [u8; 32] = row.get(3).map_err(storage)?;
            if path != mac(&path_key, v.relative.as_bytes()) {
                return Err("decrypt");
            }
            let previous: Option<i64> = row.get(1).map_err(storage)?;
            let file = if let Some(parent) = previous {
                // Cross-path links require an authenticated journal replay.
                let file: [u8; 16] = tx
                    .query_row(
                        "SELECT vf.logical_file_id FROM version_files vf
                     JOIN versions v ON v.id=vf.version
                     WHERE vf.version=? AND (v.path_key=? OR ?)",
                        params![parent, path, moved],
                        |r| r.get(0),
                    )
                    .map_err(storage)?;
                let updated = tx
                    .execute(
                        "UPDATE logical_files SET head=?,revision=revision+1
                     WHERE logical_file_id=? AND head=?",
                        params![id, file, parent],
                    )
                    .map_err(storage)?;
                if updated != 1 {
                    return Err("lineage");
                }
                file
            } else {
                let mut file = [0u8; 16];
                getrandom::fill(&mut file).map_err(|_| "random")?;
                let aad = [b"logical-file:1:".as_slice(), &project, &file].concat();
                let payload = seal(&cipher, &aad, &id.to_be_bytes())?;
                tx.execute(
                    "INSERT INTO logical_files(logical_file_id,head,revision,state,payload)
                    VALUES(?,?,1,'legacy',?)",
                    params![file, id, payload],
                )
                .map_err(storage)?;
                file
            };
            tx.execute(
                "INSERT INTO version_files(version,logical_file_id) VALUES(?,?)",
                params![id, file],
            )
            .map_err(storage)?;
            audit::evidence(&tx, &cipher, &project, id, &v, true)?;
            cursor = id;
            count += 1;
        }
    }
    if count > 0 {
        tx.execute(
            "UPDATE tracking_meta SET backfill_cursor=?,revision=revision+1 WHERE root=1",
            [cursor],
        )
        .map_err(storage)?;
        audit::checkpoint(&tx, &cipher, &digest)?;
    }
    let finished: bool = tx
        .query_row(
            "SELECT backfill_cursor=next_version-1 FROM tracking_meta WHERE root=1",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if finished {
        inspect(&tx, &cipher)?;
    }
    tx.commit().map_err(storage)?;
    Ok(count)
}

/// Local compatibility view, including encrypted historical edits. Never
/// return a writable Store handle for a v2 copy.
pub fn read_rows(path: &Path, key: [u8; 32]) -> Result<Vec<Value>> {
    let db = reader(path)?;
    if !matches!(schema(&db)?, 1 | 2) {
        return Err("schema");
    }
    let cipher = cipher(&key);
    read_grant(&db, &cipher)?;
    if schema(&db)? == 2 {
        // Reconstruct from the authenticated legacy tables even if derived
        // mappings need repair. Do not rely on v2 corrections here.
        verify_legacy(&db, &cipher)?;
    }
    super::read_rows(&db, &cipher)
}

pub fn root_parts(path: &Path) -> Result<Vec<String>> {
    use std::path::Component;
    use unicode_normalization::UnicodeNormalization;
    if !path.is_absolute() {
        return Err("path");
    }
    path.components()
        .map(|part| {
            if matches!(part, Component::ParentDir | Component::CurDir) {
                return Err("path");
            }
            let s = part.as_os_str().to_str().ok_or("path")?;
            #[cfg(windows)]
            let s = s.strip_prefix(r"\\?\").unwrap_or(s);
            Ok(s.to_lowercase().nfc().collect())
        })
        .collect()
}

/// Rehearse explicit reselection on a v2 copy after releasing the queue owner.
/// The host must supply the other registered roots, including paused projects.
/// The database and key stay put. The old registration is never upgraded.
pub fn rebind_root(
    copy: &Path,
    key: [u8; 32],
    expected_epoch: u64,
    selected: &crate::scope::Scope,
    other_roots: &[PathBuf],
) -> Result<u64> {
    rebind(copy, None, key, expected_epoch, selected, other_roots)
}

/// Explicitly reconnect a stopped project after the user selects its moved
/// root. The host must retain the old database location and provide every
/// other registered root. An existing backup is never overwritten.
pub fn rebind_v1(
    db: &Path,
    recovery_copy: &Path,
    key: [u8; 32],
    expected_epoch: u64,
    selected: &crate::scope::Scope,
    other_roots: &[PathBuf],
) -> Result<u64> {
    let _lease = crate::watch::observer_lock(db, true)?;
    rebind(
        db,
        Some(recovery_copy),
        key,
        expected_epoch,
        selected,
        other_roots,
    )
}

fn rebind(
    copy: &Path,
    recovery_copy: Option<&Path>,
    key: [u8; 32],
    expected_epoch: u64,
    selected: &crate::scope::Scope,
    other_roots: &[PathBuf],
) -> Result<u64> {
    let db_path = database_path(copy)?;
    let root = root_parts(selected.root())?;
    if root_parts(&db_path)?.starts_with(&root) {
        return Err("overlap");
    }
    for candidate in other_roots {
        let other = root_parts(candidate)?;
        if other.starts_with(&root) || root.starts_with(&other) {
            return Err("overlap");
        }
    }
    let mut db = exclusive(&db_path)?;
    let cipher = cipher(&key);
    let expected_schema = if let Some(destination) = recovery_copy {
        let backup_path = root_parts(&database_path(destination)?)?;
        if backup_path.starts_with(&root) {
            return Err("overlap");
        }
        for other in other_roots {
            if backup_path.starts_with(&root_parts(other)?) {
                return Err("overlap");
            }
        }
        if current_epoch(&db)? != expected_epoch {
            return Err("stale");
        }
        if read_grant(&db, &cipher)?.identity != Some(selected.verified_selection()?.0) {
            return Err("root_changed");
        }
        // Retain this connection's WAL EXCLUSIVE lock across both phases.
        // An I/O error or a failed byte comparison cannot advance the epoch.
        backup(&db, destination, &key, None, None)?;
        db.execute_batch("ROLLBACK; PRAGMA query_only=OFF;")
            .map_err(storage)?;
        1
    } else {
        2
    };
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Exclusive)
        .map_err(storage)?;
    if schema(&tx)? != expected_schema {
        return Err("schema");
    }
    if current_epoch(&tx)? != expected_epoch {
        return Err("stale");
    }
    let mut grant = read_grant(&tx, &cipher)?;
    let (identity, exclusions) = selected.verified_selection()?;
    if grant.identity.as_ref() != Some(&identity) {
        return Err("root_changed");
    }
    for rule in exclusions {
        if !grant.exclusions.contains(rule) {
            grant.exclusions.push(rule.clone());
        }
    }
    if expected_schema == 1 {
        grant.rebound_file = Some(
            copy.file_name()
                .and_then(|s| s.to_str())
                .ok_or("path")?
                .to_owned(),
        );
    }
    // Rebinding is the only permitted v2 mutation of imported tables.
    // Verify the previous seal before issuing a new one in the same transaction.
    if expected_schema == 2 && !inspect(&tx, &cipher)?.complete {
        return Err("incomplete");
    }
    grant.path = selected.root().to_owned();
    let sealed = seal(
        &cipher,
        b"root",
        &serde_json::to_vec(&grant).map_err(|_| "path")?,
    )?;
    tx.execute("UPDATE roots SET path=?,epoch=epoch+1 WHERE id=1", [sealed])
        .map_err(storage)?;
    if expected_schema == 2 {
        tx.execute_batch(
            "DELETE FROM analysis_jobs;
                      DELETE FROM scan_checkpoints;
                      UPDATE tracking_meta SET revision=revision+1 WHERE root=1;",
        )
        .map_err(storage)?;
        audit::checkpoint(&tx, &cipher, &audit::fingerprint(&tx)?)?;
    } else {
        // A proof for the prior grant cannot authorize any later relocation.
        for table in ["live_intents", "live_pending_folder"] {
            if tx.table_exists(None, table).map_err(storage)? {
                tx.execute(&format!("DELETE FROM {table}"), [])
                    .map_err(storage)?;
            }
        }
    }
    let epoch = current_epoch(&tx)?;
    selected.verified_selection()?;
    tx.commit().map_err(storage)?;
    Ok(epoch)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_rolls_back_the_entire_schema_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clone.sqlite");
        let mut store = Store::open(&path, dir.path(), [1; 32]).unwrap();
        store.db.execute_batch("PRAGMA max_page_count=1").unwrap();
        assert_eq!(install(&mut store.db, &store.cipher), Err("full"));
        drop(store);
        let reopened = Store::open(&path, dir.path(), [1; 32]).unwrap();
        assert_eq!(schema(&reopened.db), Ok(1));
        assert!(!reopened.db.table_exists(None, "tracking_meta").unwrap());
    }
    #[test]
    fn sqlite_full_in_a_later_batch_restores_the_committed_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        let copy = dir.path().join("copy");
        let key = [23; 32];
        let mut store = Store::open(&path, dir.path(), key).unwrap();
        let epoch = store.begin_epoch().unwrap();
        for name in ["a.docx", "b.docx"] {
            store
                .commit(Commit {
                    epoch,
                    relative: name,
                    identity: "i",
                    hash: "h",
                    previous: None,
                    record: &Value::Null,
                    tokens: None,
                })
                .unwrap();
        }
        drop(store);
        let before = stage_upgrade(&path, &copy, key, 1).unwrap();
        let mut db = exclusive(&copy).unwrap();
        db.execute_batch("CREATE TABLE synthetic_full(data BLOB); CREATE TRIGGER exhaust AFTER INSERT ON version_files BEGIN INSERT INTO synthetic_full VALUES(zeroblob(2097152)); END; PRAGMA max_page_count=1;").unwrap();
        assert_eq!(backfill_batch(&mut db, key, 1), Err("full"));
        db.execute_batch("DROP TRIGGER exhaust; DROP TABLE synthetic_full;")
            .unwrap();
        drop(db);
        assert_eq!(upgrade_status(&copy, key).unwrap(), before);
        assert!(resume_upgrade(&copy, key, 1).unwrap().complete);
        assert_eq!(
            read_rows(&copy, key).unwrap(),
            read_rows(&path, key).unwrap()
        );
    }
}
