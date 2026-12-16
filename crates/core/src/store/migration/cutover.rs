//! Explicit read cutover on isolated copies only. Keep both v1 snapshots
//! untouched. Never redirect the registered project's writer or its key.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyState {
    Staged,
    Selected,
    Reverted,
    Stale,
    ForwardOnly,
}

const DDL: &str = "CREATE TABLE IF NOT EXISTS migration_selection(
    generation INTEGER PRIMARY KEY AUTOINCREMENT,
    root INTEGER UNIQUE NOT NULL CHECK(root=1),
    proof BLOB NOT NULL
) STRICT;";

fn aad(db: &Connection, digest: &[u8; 32], generation: i64) -> Result<Vec<u8>> {
    let project: [u8; 16] = db
        .query_row(
            "SELECT project_id FROM tracking_meta WHERE root=1",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    Ok([
        b"migration-selection:1".as_slice(),
        &project,
        digest,
        &generation.to_be_bytes(),
    ]
    .concat())
}

fn selection(db: &Connection, cipher: &Aes256Gcm, digest: &[u8; 32]) -> Result<CopyState> {
    if !db
        .table_exists(None, "migration_selection")
        .map_err(storage)?
    {
        return Ok(CopyState::Staged);
    }
    let (generation, proof): (i64, Vec<u8>) = db
        .query_row(
            "SELECT generation,proof FROM migration_selection WHERE root=1
         AND generation=(SELECT seq FROM sqlite_sequence WHERE name='migration_selection')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(storage)?
        .ok_or("integrity")?;
    match unseal(cipher, &aad(db, digest, generation)?, &proof)?.as_slice() {
        [1] => Ok(CopyState::Selected),
        [0] => Ok(CopyState::Reverted),
        _ => Err("integrity"),
    }
}

/// A progress read is advisory. The switch takes fresh exclusive leases and
/// repeats every check, including the independent recovery backup.
pub fn staged_status(
    source: &Path,
    copy: &Path,
    key: [u8; 32],
) -> Result<(ReadStatus, ReadStatus, CopyState)> {
    let src = reader(source)?;
    let dst = reader(copy)?;
    let cipher = cipher(&key);
    let current = status(&src, &cipher)?;
    let staged = status(&dst, &cipher)?;
    if current.schema != 1 || staged.schema != 2 {
        return Err("schema");
    }
    let (digest, forward) = audit::origin(&dst, &cipher)?;
    let state = if forward {
        CopyState::ForwardOnly
    } else if audit::fingerprint(&src)? != digest {
        CopyState::Stale
    } else {
        selection(&dst, &cipher, &digest)?
    };
    Ok((current, staged, state))
}

fn snapshot(path: &Path, cipher: &Aes256Gcm) -> Result<Connection> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if path.symlink_metadata().map_err(|_| "path")?.nlink() != 1 {
            return Err("path");
        }
    }
    let db = exclusive(path)?;
    db.execute_batch("PRAGMA query_only=ON; BEGIN;")
        .map_err(storage)?;
    if schema(&db)? != 1
        || db.table_exists(None, "tracking_meta").map_err(storage)?
        || db
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .map_err(storage)?
            != "wal"
    {
        return Err("schema");
    }
    verify(&db)?;
    read_grant(&db, cipher)?;
    Ok(db)
}

fn check_root(src: &Connection, cipher: &Aes256Gcm) -> Result<()> {
    let grant = read_grant(src, cipher)?;
    if let Some(identity) = grant.identity {
        let scope = crate::scope::Scope::new(&grant.path, &grant.exclusions)?;
        if scope.verified_selection()?.0 != identity {
            return Err("root_changed");
        }
    }
    Ok(())
}

struct Checked {
    source: Connection,
    _backup: Connection,
    copy: Connection,
    cipher: Aes256Gcm,
    digest: [u8; 32],
    state: CopyState,
}

impl Checked {
    fn open(source: &Path, copy: &Path, backup: &Path, key: [u8; 32]) -> Result<Self> {
        let cipher = cipher(&key);
        let source = snapshot(source, &cipher)?;
        let backup = snapshot(backup, &cipher)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if copy.symlink_metadata().map_err(|_| "path")?.nlink() != 1 {
                return Err("path");
            }
        }
        let copy = exclusive(copy)?;
        copy.execute_batch("BEGIN EXCLUSIVE;").map_err(storage)?;
        if schema(&copy)? != 2 {
            return Err("schema");
        }
        let (digest, forward) = audit::origin(&copy, &cipher)?;
        if forward {
            return Err("forward_only");
        }
        if !inspect(&copy, &cipher)?.complete {
            return Err("incomplete");
        }
        if audit::fingerprint(&source)? != digest {
            return Err("stale");
        }
        if audit::fingerprint(&backup)? != digest {
            return Err("wrong_backup");
        }
        ready_for_upgrade(&source, &cipher)?;
        // The three fingerprints cover the same encrypted rows and counters.
        // Authenticate each record, binding, correction and cache once.
        audit::rows(&source, &cipher, &mac(&key, b"hhh:local:path:1"))?;
        check_root(&source, &cipher)?;
        let state = selection(&copy, &cipher, &digest)?;
        Ok(Self {
            source,
            _backup: backup,
            copy,
            cipher,
            digest,
            state,
        })
    }

    fn switch(self, selected: bool) -> Result<()> {
        match (self.state, selected) {
            (CopyState::Selected, true) | (CopyState::Reverted, false) => return Ok(()),
            (CopyState::Staged, false) => return Err("not_selected"),
            _ => {}
        }
        self.copy.execute_batch(DDL).map_err(storage)?;
        let generation = self
            .copy
            .query_row(
                "INSERT OR REPLACE INTO migration_selection(root,proof) VALUES(1,zeroblob(29))
             RETURNING generation",
                [],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let proof = seal(
            &self.cipher,
            &aad(&self.copy, &self.digest, generation)?,
            &[selected as u8],
        )?;
        self.copy
            .execute(
                "UPDATE migration_selection SET proof=? WHERE generation=?",
                params![proof, generation],
            )
            .map_err(storage)?;
        let expected = if selected {
            CopyState::Selected
        } else {
            CopyState::Reverted
        };
        if selection(&self.copy, &self.cipher, &self.digest)? != expected {
            return Err("integrity");
        }
        check_root(&self.source, &self.cipher)?;
        #[cfg(all(test, target_os = "macos"))]
        tests::checkpoint("before");
        self.copy.execute_batch("COMMIT").map_err(storage)?;
        #[cfg(all(test, target_os = "macos"))]
        tests::checkpoint("after");
        Ok(())
    }
}

/// Select the verified v2 compatibility reader. The selection is local to
/// the clone. Repeating the request after a lost response is safe.
pub fn activate_copy(source: &Path, copy: &Path, backup: &Path, key: [u8; 32]) -> Result<()> {
    Checked::open(source, copy, backup, key)?.switch(true)
}

/// Return to the unchanged v1 reader before the first independent v2 write.
pub fn rollback_copy(source: &Path, copy: &Path, backup: &Path, key: [u8; 32]) -> Result<()> {
    Checked::open(source, copy, backup, key)?.switch(false)
}

/// Reopen the committed selection and read under the same leases. A stale
/// selection must never silently fall back to an unrelated vault.
pub fn read_selected_rows(
    source: &Path,
    copy: &Path,
    backup: &Path,
    key: [u8; 32],
) -> Result<Vec<Value>> {
    let checked = Checked::open(source, copy, backup, key)?;
    let db = match checked.state {
        CopyState::Selected => &checked.copy,
        CopyState::Reverted => &checked.source,
        _ => return Err("not_selected"),
    };
    super::super::read_rows(db, &checked.cipher)
}

#[cfg(test)]
#[path = "cutover_tests.rs"]
mod tests;
