//! Checkpoints never supply file paths. Resume only after enumerating the
//! approved folder again and authenticating the ordered selection.
use super::*;
use crate::{
    import::{Batch, Completed, ImportReport, Saved},
    scope::Scope,
};

// Reserved outside the file ordinal space. Keep v1's two disposable tables
// and backup/rollback rules. Older readers discard an out-of-range cursor.
const HEADER: i64 = i64::MAX;

#[derive(serde::Serialize, serde::Deserialize)]
struct Manifest {
    total: usize,
    epoch: u64,
    generation: [u8; 32],
    digest: [u8; 32],
}

impl Manifest {
    // Each randomized ciphertext authenticates its unique ordinal. Maintain
    // the set digest in constant work per change, then verify on restart.
    fn toggle(&mut self, payload: &[u8]) {
        // Keep the per-run key inside the encrypted header so a database
        // reader cannot choose a subset with a cancelling accumulator.
        for (byte, hash) in self.digest.iter_mut().zip(mac(&self.generation, payload)) {
            *byte ^= hash;
        }
    }
}

fn result_aad(grant: &Grant) -> Result<Vec<u8>> {
    let mut aad = b"history:result:1".to_vec();
    aad.extend(serde_json::to_vec(grant).map_err(|_| "path")?);
    Ok(aad)
}

fn header_aad(grant: &Grant, manifest: &[u8; 32], owner: &[u8; 16]) -> Result<Vec<u8>> {
    let mut aad = b"history:header:2".to_vec();
    aad.extend(manifest);
    aad.extend(owner);
    aad.extend(serde_json::to_vec(grant).map_err(|_| "path")?);
    Ok(aad)
}

fn header(db: &Connection, cipher: &Aes256Gcm, aad: &[u8]) -> Result<Option<Manifest>> {
    let payload: Option<Vec<u8>> = db
        .query_row(
            "SELECT payload FROM import_progress WHERE ordinal=?",
            [HEADER],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    Ok(payload
        .and_then(|data| unseal(cipher, aad, &data).ok())
        .and_then(|plain| serde_json::from_slice(&plain).ok()))
}

fn write_header(db: &Connection, cipher: &Aes256Gcm, aad: &[u8], header: &Manifest) -> Result<()> {
    let payload = seal(
        cipher,
        aad,
        &serde_json::to_vec(header).map_err(|_| "invalid")?,
    )?;
    db.execute(
        "INSERT OR REPLACE INTO import_progress(ordinal,payload) VALUES(?,?)",
        params![HEADER, payload],
    )
    .map_err(storage)?;
    Ok(())
}

impl Batch {
    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        let active: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM import_run WHERE id=1 AND manifest=? AND owner=?)",
                params![self.manifest, self.owner],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !active || current_epoch(db)? != self.epoch {
            return Err("stale");
        }
        Ok(())
    }

    fn aad(&self, index: usize) -> Vec<u8> {
        let mut bytes = b"history:item:2".to_vec();
        bytes.extend(self.manifest);
        bytes.extend(self.generation);
        bytes.extend((index as u64).to_le_bytes());
        bytes
    }

    pub(super) fn save(
        &self,
        db: &Connection,
        cipher: &Aes256Gcm,
        index: usize,
        item: &Completed,
    ) -> Result<()> {
        self.update(db, cipher, index, Some(Saved::Accepted(item.clone())))
    }
    fn update(
        &self,
        db: &Connection,
        cipher: &Aes256Gcm,
        index: usize,
        item: Option<Saved>,
    ) -> Result<()> {
        self.check(db)?;
        let aad = header_aad(&read_grant(db, cipher)?, &self.manifest, &self.owner)?;
        let mut manifest = header(db, cipher, &aad)?.ok_or("stale")?;
        if self.epoch != manifest.epoch
            || self.generation != manifest.generation
            || index >= manifest.total
        {
            return Err("stale");
        }
        let old: Option<Vec<u8>> = db
            .query_row(
                "SELECT payload FROM import_progress WHERE ordinal=?",
                [index as i64],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?;
        if let Some(old) = old {
            manifest.toggle(&old);
        }
        if let Some(item) = item {
            let data = seal(
                cipher,
                &self.aad(index),
                &serde_json::to_vec(&item).map_err(|_| "invalid")?,
            )?;
            manifest.toggle(&data);
            db.execute(
                "INSERT OR REPLACE INTO import_progress(ordinal,payload) VALUES(?,?)",
                params![index as i64, data],
            )
            .map_err(storage)?;
        } else {
            db.execute(
                "DELETE FROM import_progress WHERE ordinal=?",
                [index as i64],
            )
            .map_err(storage)?;
        }
        write_header(db, cipher, &aad, &manifest)
    }
}

struct Resume {
    batch: Batch,
    manifest: Manifest,
    items: Vec<(usize, Saved)>,
}

fn load(db: &Connection, cipher: &Aes256Gcm, grant: &Grant) -> Result<Option<Resume>> {
    let Some((manifest, owner)) = db
        .query_row(
            "SELECT manifest,owner FROM import_run WHERE id=1",
            [],
            |r| Ok((r.get::<_, [u8; 32]>(0)?, r.get::<_, [u8; 16]>(1)?)),
        )
        .optional()
        .map_err(storage)?
    else {
        return Ok(None);
    };
    let aad = header_aad(grant, &manifest, &owner)?;
    let Some(mut meta) = header(db, cipher, &aad)? else {
        return Ok(None);
    };
    // A new watcher lease invalidates the old writer, not a completed
    // historical observation. The scope and ordered selection must still match.
    if meta.epoch > current_epoch(db)? {
        return Ok(None);
    }
    let batch = Batch {
        manifest,
        owner,
        epoch: meta.epoch,
        generation: meta.generation,
    };
    let mut stmt = db
        .prepare("SELECT ordinal,payload FROM import_progress WHERE ordinal<>? ORDER BY ordinal")
        .map_err(storage)?;
    let mut rows = stmt.query([HEADER]).map_err(storage)?;
    let mut items = Vec::new();
    let expected = meta.digest;
    while let Some(row) = rows.next().map_err(storage)? {
        let Ok(index) = usize::try_from(row.get::<_, i64>(0).map_err(storage)?) else {
            return Ok(None);
        };
        if index >= meta.total {
            return Ok(None);
        }
        let payload: Vec<u8> = row.get(1).map_err(storage)?;
        meta.toggle(&payload);
        let Ok(bytes) = unseal(cipher, &batch.aad(index), &payload) else {
            return Ok(None);
        };
        let Ok(item) = serde_json::from_slice::<Saved>(&bytes) else {
            return Ok(None);
        };
        if let Saved::Accepted(done) = &item {
            match original(db, cipher, done.version) {
                Ok(v) if v.hash == done.hash => (),
                Ok(_) | Err("unknown_record") => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        items.push((index, item));
    }
    if meta.digest != [0; 32] {
        return Ok(None);
    }
    meta.digest = expected;
    Ok(Some(Resume {
        batch,
        manifest: meta,
        items,
    }))
}

impl Store {
    /// Authenticated counters for a suspended import, without taking ownership,
    /// starting a reader or opening any remembered child path. All saved work
    /// will be reverified after an explicit resume.
    pub fn import_progress(&self) -> Result<Option<ImportReport>> {
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        for table in ["import_run", "import_progress"] {
            if !tx.table_exists(None, table).map_err(storage)? {
                return Ok(None);
            }
        }
        let grant = read_grant(&tx, &self.cipher)?;
        let scope = Scope::new(&grant.path, &grant.exclusions)?;
        if grant.identity != Some(scope.root_identity()?) {
            return Err("root_changed");
        }
        let Some(resume) = load(&tx, &self.cipher, &grant)? else {
            return Ok(None);
        };
        if resume.manifest.total == 0 {
            return Ok(None);
        }
        Ok(Some(ImportReport::restored(
            resume.manifest.total,
            resume.items.into_iter().map(|(_, item)| item),
        )))
    }

    pub(crate) fn begin_import(
        &mut self,
        epoch: u64,
        selected: &str,
        exclusions: &[PathBuf],
        files: &[PathBuf],
    ) -> Result<(Batch, Vec<Option<Saved>>)> {
        let mut signer = self.path_mac.clone();
        signer.update(b"history:manifest:2");
        signer.update(&serde_json::to_vec(&(selected, exclusions)).map_err(|_| "path")?);
        for file in files {
            let path = file.as_os_str().as_encoded_bytes();
            signer.update(&(path.len() as u64).to_le_bytes());
            signer.update(path);
        }
        let mut batch = Batch {
            manifest: signer.finalize().into_bytes().into(),
            owner: [0; 16],
            epoch,
            generation: [0; 32],
        };
        getrandom::fill(&mut batch.owner).map_err(|_| "random")?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let grant = read_grant(&tx, &self.cipher)?;
        if current_epoch(&tx)? != epoch
            || grant.identity.as_deref() != Some(selected)
            || grant.exclusions != exclusions
        {
            return Err("stale");
        }
        tx.execute_batch(include_str!("../../migrations/001_import_progress.sql"))
            .map_err(storage)?;
        let mut completed = vec![None; files.len()];
        let mut digest = [0; 32];
        if let Some(resume) = load(&tx, &self.cipher, &grant)?
            && resume.batch.manifest == batch.manifest
            && resume.manifest.total == files.len()
        {
            batch.generation = resume.batch.generation;
            digest = resume.manifest.digest;
            for (index, item) in resume.items {
                completed[index] = Some(item);
            }
        } else {
            // A missing, legacy or damaged checkpoint is disposable. No
            // observation, local choice or publication is rewritten.
            tx.execute("DELETE FROM import_progress", [])
                .map_err(storage)?;
            getrandom::fill(&mut batch.generation).map_err(|_| "random")?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO import_run(id,manifest,owner) VALUES(1,?,?)",
            params![batch.manifest, batch.owner],
        )
        .map_err(storage)?;
        let aad = header_aad(&grant, &batch.manifest, &batch.owner)?;
        write_header(
            &tx,
            &self.cipher,
            &aad,
            &Manifest {
                total: files.len(),
                epoch,
                generation: batch.generation,
                digest,
            },
        )?;
        tx.commit().map_err(storage)?;
        Ok((batch, completed))
    }

    pub(crate) fn update_import(
        &mut self,
        batch: &Batch,
        index: usize,
        reason: Option<&str>,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        batch.update(
            &tx,
            &self.cipher,
            index,
            reason.map(|r| Saved::Failed(r.to_owned())),
        )?;
        tx.commit().map_err(storage)
    }

    /// A completed folder result is separate from resumable work. It cannot
    /// authorize a read or be used to skip a file. Changing the grant invalidates it.
    pub fn last_folder_import(&self) -> Result<Option<ImportReport>> {
        if !self
            .db
            .table_exists(None, "import_result")
            .map_err(storage)?
        {
            return Ok(None);
        }
        let grant = read_grant(&self.db, &self.cipher)?;
        let data: Option<Vec<u8>> = self
            .db
            .query_row("SELECT payload FROM import_result WHERE id=1", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(storage)?;
        Ok(data
            .and_then(|data| unseal(&self.cipher, &result_aad(&grant).ok()?, &data).ok())
            .and_then(|plain| serde_json::from_slice(&plain).ok()))
    }

    pub(crate) fn finish_import(&mut self, batch: &Batch, report: &ImportReport) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        batch.check(&tx)?;
        let grant = read_grant(&tx, &self.cipher)?;
        let aad = header_aad(&grant, &batch.manifest, &batch.owner)?;
        if !header(&tx, &self.cipher, &aad)?
            .is_some_and(|h| h.generation == batch.generation && h.epoch == batch.epoch)
        {
            return Err("stale");
        }
        let payload = seal(
            &self.cipher,
            &result_aad(&grant)?,
            &serde_json::to_vec(report).map_err(|_| "storage")?,
        )?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS import_result(id INTEGER PRIMARY KEY CHECK(id=1), payload BLOB NOT NULL) STRICT;").map_err(storage)?;
        tx.execute(
            "INSERT OR REPLACE INTO import_result(id,payload) VALUES(1,?)",
            [payload],
        )
        .map_err(storage)?;
        tx.execute_batch("DELETE FROM import_progress; DELETE FROM import_run;")
            .map_err(storage)?;
        tx.commit().map_err(storage)
    }
}
