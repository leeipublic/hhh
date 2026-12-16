//! Stream legacy records one at a time. Only authenticated heads and opaque
//! keys are held across rows when a move journal needs to be replayed.
use super::*;
use rusqlite::types::ValueRef;

pub(super) const TABLES: &[&str] = &[
    "roots",
    "versions",
    "bindings",
    "comparison_cache",
    "local_edits",
    "live_corrections",
    "locations",
    "live_folder_moves",
    "live_pending_folder",
    "live_intents",
    "live_file_revisions",
    "live_job_state",
    "live_scan_state",
    "live_scan_checkpoint",
    "import_run",
    "import_progress",
    "import_result",
];

pub(super) fn populated(db: &Connection, table: &str) -> Result<bool> {
    Ok(db.table_exists(None, table).map_err(storage)?
        && db
            .prepare(&format!("SELECT 1 FROM {table} LIMIT 1"))
            .map_err(storage)?
            .exists([])
            .map_err(storage)?)
}

pub(super) fn fingerprint(db: &Connection) -> Result<[u8; 32]> {
    use sha2::Digest;
    let mut hash = Sha256::new();
    for &table in TABLES {
        if !db.table_exists(None, table).map_err(storage)? {
            continue;
        }
        hash.update([0xff]);
        hash.update(table.as_bytes());
        let mut stmt = db
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .map_err(storage)?;
        let cols = stmt.column_count();
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            hash.update([0xfe]);
            for i in 0..cols {
                match row.get_ref(i).map_err(storage)? {
                    ValueRef::Null => hash.update([0]),
                    ValueRef::Integer(n) => {
                        hash.update([1]);
                        hash.update(n.to_be_bytes());
                    }
                    ValueRef::Blob(blob) => {
                        hash.update([2]);
                        hash.update((blob.len() as u64).to_be_bytes());
                        hash.update(blob);
                    }
                    _ => return Err("integrity"),
                }
            }
        }
    }
    Ok(hash.finalize().into())
}

fn origin_aad(db: &Connection) -> Result<Vec<u8>> {
    let (project, cursor, next): ([u8; 16], i64, i64) = db
        .query_row(
            "SELECT project_id,backfill_cursor,next_version FROM tracking_meta WHERE root=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(storage)?;
    Ok([
        b"migration-origin:1".as_slice(),
        &project,
        &cursor.to_be_bytes(),
        &next.to_be_bytes(),
    ]
    .concat())
}

pub(super) fn checkpoint(db: &Connection, cipher: &Aes256Gcm, digest: &[u8; 32]) -> Result<()> {
    let proof = seal(cipher, &origin_aad(db)?, digest)?;
    db.execute("INSERT INTO migration_origin(root,proof) VALUES(1,?) ON CONFLICT(root) DO UPDATE SET proof=excluded.proof",[proof]).map_err(storage)?;
    Ok(())
}
pub(super) fn origin(db: &Connection, cipher: &Aes256Gcm) -> Result<([u8; 32], bool)> {
    let (proof, forward): (Vec<u8>, bool) = db
        .query_row(
            "SELECT proof,forward_only FROM migration_origin WHERE root=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    let decoded = unseal(cipher, &origin_aad(db)?, &proof)?;
    // Legacy v2 copies may predate the independent first-write marker.
    let mut forward = forward || populated(db, "migration_writes")?;
    if !forward {
        for table in [
            "tracking_events",
            "analyses",
            "asset_refs",
            "activity_spans",
            "work_sessions",
            "lineage_edges",
            "path_history",
            "scan_checkpoints",
            "analysis_jobs",
            "session_members",
        ] {
            if populated(db, table)? {
                forward = true;
                break;
            }
        }
    }
    Ok((decoded.try_into().map_err(|_| "integrity")?, forward))
}

// Replay each authenticated old-vacancy/new-binding pair at the exact v1
// version watermark. A bare cross-path previous is never sufficient.
pub(super) fn moves(db: &Connection, cipher: &Aes256Gcm, path_key: &[u8; 32]) -> Result<()> {
    if !populated(db, "locations")? {
        return Ok(());
    }
    let mut versions = db
        .prepare("SELECT id,path_key,previous FROM versions ORDER BY id")
        .map_err(storage)?;
    let mut events = db
        .prepare("SELECT seq,watermark,head,path_key,payload FROM locations ORDER BY seq")
        .map_err(|_| "incompatible_history")?;
    let mut rows = versions.query([]).map_err(storage)?;
    let mut stream = events.query([]).map_err(storage)?;
    let mut heads = std::collections::BTreeMap::new();
    let mut next = stream.next().map_err(storage)?;
    let mut seq = 0i64;
    let mut watermark = 0i64;
    loop {
        while let Some(r) = next {
            let mark: i64 = r.get(1).map_err(storage)?;
            if mark > watermark {
                break;
            }
            seq += 1;
            let id: i64 = r.get(0).map_err(storage)?;
            let head: Option<i64> = r.get(2).map_err(storage)?;
            let tag: [u8; 32] = r.get(3).map_err(storage)?;
            let blob: Vec<u8> = r.get(4).map_err(storage)?;
            let name = unseal(cipher, &location_aad(id, mark, head, &tag), &blob)?;
            if mac(path_key, &name) != tag || id != seq || mark != watermark {
                return Err("integrity");
            }
            if seq % 2 == 1 {
                if head.is_some() {
                    return Err("lineage");
                }
                let prior = heads.remove(&tag).ok_or("lineage")?;
                let to = stream.next().map_err(storage)?.ok_or("lineage")?;
                if to.get::<_, Option<i64>>(2).map_err(storage)? != Some(prior)
                    || to.get::<_, [u8; 32]>(3).map_err(storage)? == tag
                {
                    return Err("lineage");
                }
                next = Some(to);
            } else {
                if heads.insert(tag, head.ok_or("lineage")?).is_some() {
                    return Err("lineage");
                }
                next = stream.next().map_err(storage)?;
            }
        }
        let Some(row) = rows.next().map_err(storage)? else {
            break;
        };
        watermark = row.get(0).map_err(storage)?;
        let tag: [u8; 32] = row.get(1).map_err(storage)?;
        let prev: Option<i64> = row.get(2).map_err(storage)?;
        if prev.is_some() && heads.get(&tag).copied() != prev {
            return Err("lineage");
        }
        heads.insert(tag, watermark);
    }
    if next.is_some() || seq % 2 != 0 {
        return Err("lineage");
    }
    Ok(())
}

pub(super) fn rows(db: &Connection, cipher: &Aes256Gcm, path_key: &[u8; 32]) -> Result<()> {
    moves(db, cipher, path_key)?;
    folders::validate(db, cipher)?;
    revisions::validate(db, cipher)?;
    let mut stmt = db
        .prepare("SELECT id,previous,payload,path_key FROM versions ORDER BY id")
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let (id, v) = version(cipher, row)?;
        if id <= 0
            || row.get::<_, [u8; 32]>(3).map_err(storage)? != mac(path_key, v.relative.as_bytes())
        {
            return Err("integrity");
        }
        revisions::verify_origin(db, id, v.origin)?;
        lineage::row(db, cipher, id, v)?;
        lineage::cached(db, cipher, id)?;
    }
    if populated(db, "bindings")? {
        let mut stmt = db
            .prepare("SELECT version,identity FROM bindings")
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let id: i64 = row.get(0).map_err(storage)?;
            let blob: Vec<u8> = row.get(1).map_err(storage)?;
            String::from_utf8(unseal(cipher, format!("binding:{id}").as_bytes(), &blob)?)
                .map_err(|_| "decrypt")?;
        }
    }
    Ok(())
}

// Keep user evidence separate from observed previous edges. Negative keys
// distinguish the one legacy import overlay from positive live edit sequences.
pub(super) fn evidence(
    db: &Connection,
    cipher: &Aes256Gcm,
    project: &[u8; 16],
    id: i64,
    v: &Version,
    write: bool,
) -> Result<(i64, i64)> {
    let mut counts = (0, 0);
    let mut save = |seq: i64, prior: Option<i64>, data: &[u8]| -> Result<()> {
        let aad = [
            b"legacy-evidence:1".as_slice(),
            project,
            &id.to_be_bytes(),
            &seq.to_be_bytes(),
            &prior.unwrap_or(0).to_be_bytes(),
        ]
        .concat();
        if seq == 0 {
            counts.0 += 1;
        } else {
            counts.1 += 1;
        }
        if write {
            let payload = seal(cipher, &aad, data)?;
            if seq == 0 {
                db.execute(
                    "INSERT INTO history_evidence(version,payload) VALUES(?,?)",
                    params![id, payload],
                )
                .map_err(storage)?;
            } else {
                db.execute(
                    "INSERT INTO corrections(id,version,prior,payload) VALUES(?,?,?,?)",
                    params![seq, id, prior, payload],
                )
                .map_err(storage)?;
            }
        } else {
            let payload: Vec<u8> = if seq == 0 {
                db.query_row(
                    "SELECT payload FROM history_evidence WHERE version=?",
                    [id],
                    |r| r.get(0),
                )
            } else {
                db.query_row(
                    "SELECT payload FROM corrections WHERE id=? AND version=? AND prior IS ?",
                    params![seq, id, prior],
                    |r| r.get(0),
                )
            }
            .map_err(|_| "integrity")?;
            if unseal(cipher, &aad, &payload)? != data {
                return Err("integrity");
            }
        }
        Ok(())
    };
    if let Some(info) = &v.evidence {
        save(0, None, &serde_json::to_vec(info).map_err(|_| "invalid")?)?;
    }
    if db.table_exists(None, "local_edits").map_err(storage)?
        && let Some(blob) = db
            .query_row(
                "SELECT payload FROM local_edits WHERE version=?",
                [id],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .optional()
            .map_err(storage)?
    {
        if v.evidence.is_none() {
            return Err("integrity");
        }
        let data = unseal(cipher, format!("local-edit:{id}").as_bytes(), &blob)?;
        save(-id, None, &data)?;
    }
    if db.table_exists(None, "live_corrections").map_err(storage)? {
        let mut stmt = db
            .prepare("SELECT seq,payload FROM live_corrections WHERE version=? ORDER BY seq")
            .map_err(storage)?;
        let mut edits = stmt.query([id]).map_err(storage)?;
        let mut prior = None;
        while let Some(row) = edits.next().map_err(storage)? {
            let seq: i64 = row.get(0).map_err(storage)?;
            let blob: Vec<u8> = row.get(1).map_err(storage)?;
            let data = unseal(
                cipher,
                format!("live-correction:1:{seq}:{id}").as_bytes(),
                &blob,
            )?;
            let action: Correction = serde_json::from_slice(&data).map_err(|_| "decrypt")?;
            if seq <= 0
                || v.epoch.is_none()
                || matches!(action,Correction::Link(parent) if parent<=0 || parent>=id)
            {
                return Err("integrity");
            }
            save(seq, prior, &data)?;
            prior = Some(seq);
        }
    }
    Ok(counts)
}

pub(super) fn mappings(db: &Connection, cipher: &Aes256Gcm) -> Result<()> {
    let project: [u8; 16] = db
        .query_row(
            "SELECT project_id FROM tracking_meta WHERE root=1",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let mut stmt=db.prepare("SELECT v.id,v.previous,v.payload,l.logical_file_id,l.payload,l.state FROM versions v JOIN version_files f ON f.version=v.id JOIN logical_files l USING(logical_file_id)").map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    let mut counts = (0, 0);
    while let Some(row) = rows.next().map_err(storage)? {
        let (id, v) = version(cipher, row)?;
        if row.get::<_, Option<i64>>(1).map_err(storage)?.is_none() {
            let file: [u8; 16] = row.get(3).map_err(storage)?;
            let payload: Vec<u8> = row.get(4).map_err(storage)?;
            let aad = [b"logical-file:1:".as_slice(), &project, &file].concat();
            if row.get::<_, String>(5).map_err(storage)? != "legacy"
                || unseal(cipher, &aad, &payload)? != id.to_be_bytes()
            {
                return Err("integrity");
            }
        }
        let extra = evidence(db, cipher, &project, id, &v, false)?;
        counts.0 += extra.0;
        counts.1 += extra.1;
    }
    let actual: (i64, i64) = db
        .query_row(
            "SELECT (SELECT count(*) FROM history_evidence),(SELECT count(*) FROM corrections)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    if actual != counts {
        return Err("integrity");
    }
    Ok(())
}
