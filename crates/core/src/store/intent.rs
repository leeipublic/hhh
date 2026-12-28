//! Live, encrypted recheck requests for the compatible v1 writer. No file
//! contents or inferred save times are retained here. Directory proofs are separate.
use super::super::current;
use super::*;
use rusqlite::Transaction;

#[cfg(windows)]
impl Writer<'_> {
    pub(crate) fn admit(self, epoch: u64, names: &[(&str, bool)]) -> Result<Vec<i64>> {
        let tags = names
            .iter()
            .map(|(name, _)| self.store.path_key(name))
            .collect();
        Store::admit_batch(&self.store.cipher, self.tx, epoch, names, tags)
    }
}

const DDL: &str = include_str!("../../migrations/001_live_intents.sql");

fn check_owner(db: &Connection, epoch: u64) -> Result<i64> {
    if epoch == 0 || current_epoch(db)? != epoch {
        return Err("stale");
    }
    i64::try_from(epoch).map_err(|_| "stale")
}

fn approved_scope(db: &Connection, cipher: &Aes256Gcm) -> Result<Scope> {
    let grant = read_grant(db, cipher)?;
    let scope = Scope::new(&grant.path, &grant.exclusions)?;
    if grant.identity != Some(scope.root_identity()?) {
        return Err("root_changed");
    }
    Ok(scope)
}

fn allowed(scope: &Scope, name: &str) -> bool {
    let relative = Path::new(name);
    !name.is_empty()
        && name.len() <= 16384
        && !name.contains('\0')
        && relative
            .components()
            .all(|p| matches!(p, std::path::Component::Normal(_)))
        && relative.components().collect::<PathBuf>().as_os_str() == relative.as_os_str()
        && crate::scope::eligible(relative)
        && scope.approved(&scope.root().join(relative)).is_ok()
}

fn proof(seq: i64, epoch: i64, tag: &[u8; 32], basis: Option<i64>) -> Vec<u8> {
    [
        b"live-intent:1".as_slice(),
        &seq.to_be_bytes(),
        &epoch.to_be_bytes(),
        tag,
        &basis.unwrap_or(0).to_be_bytes(),
    ]
    .concat()
}

const MAX_RETRIES: u8 = 5;
const SELECT_JOB: &str = "SELECT i.seq,i.epoch,i.path_key,i.expected_head,i.payload,s.payload
    FROM live_intents i LEFT JOIN live_job_state s USING(seq)";

pub struct QueueStatus {
    pub pending: u64,
    pub dirty: bool,
}

struct Job {
    seq: i64,
    epoch: i64,
    tag: [u8; 32],
    basis: Option<i64>,
    name: String,
    // Older v1 writers have no authenticated claim state.
    state: Option<(u8, bool)>,
}

fn state_aad(aad: &[u8]) -> Vec<u8> {
    [b"job-state:1".as_slice(), aad].concat()
}

impl Job {
    fn read(row: &rusqlite::Row<'_>, cipher: &Aes256Gcm) -> Result<Self> {
        let seq = row.get(0).map_err(storage)?;
        let epoch = row.get(1).map_err(storage)?;
        let tag = row.get(2).map_err(storage)?;
        let basis = row.get(3).map_err(storage)?;
        let data: Vec<u8> = row.get(4).map_err(storage)?;
        let aad = proof(seq, epoch, &tag, basis);
        let name = String::from_utf8(unseal(cipher, &aad, &data)?).map_err(|_| "decrypt")?;
        let state = match row.get::<_, Option<Vec<u8>>>(5).map_err(storage)? {
            None => None,
            Some(payload) => match unseal(cipher, &state_aad(&aad), &payload)?.as_slice() {
                &[attempts @ 0..=MAX_RETRIES, claimed @ 0..=1] => Some((attempts, claimed == 1)),
                _ => return Err("decrypt"),
            },
        };
        Ok(Self {
            seq,
            epoch,
            tag,
            basis,
            name,
            state,
        })
    }

    fn load(tx: &Transaction<'_>, cipher: &Aes256Gcm, epoch: i64, seq: i64) -> Result<Self> {
        let mut stmt = tx
            .prepare_cached(&format!("{SELECT_JOB} WHERE i.epoch=? AND i.seq=?"))
            .map_err(storage)?;
        let mut rows = stmt.query(params![epoch, seq]).map_err(storage)?;
        Self::read(rows.next().map_err(storage)?.ok_or("stale")?, cipher)
    }

    fn attempts(&self, claimed: bool) -> Result<u8> {
        self.state
            .filter(|state| state.1 == claimed)
            .map(|state| state.0)
            .ok_or("stale")
    }
}

fn save_state(
    tx: &Transaction<'_>,
    cipher: &Aes256Gcm,
    seq: i64,
    aad: &[u8],
    attempts: u8,
    claimed: bool,
) -> Result<()> {
    let data = seal(cipher, &state_aad(aad), &[attempts, claimed as u8])?;
    tx.execute("INSERT INTO live_job_state(seq,payload) VALUES(?,?) ON CONFLICT(seq) DO UPDATE SET payload=excluded.payload",params![seq,data]).map_err(storage)?;
    Ok(())
}

pub(crate) fn scan_aad(epoch: i64) -> Vec<u8> {
    [b"live-scan:1".as_slice(), &epoch.to_be_bytes()].concat()
}

// Maxima are indexed. Completed and cancelled intents may already have
// disappeared, so only sqlite_sequence carries their actual high-water mark.
fn watermarks(db: &Connection) -> Result<[i64; 3]> {
    db.query_row(
        "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='live_intents'),0),
                coalesce((SELECT max(id) FROM versions),0),
                coalesce((SELECT max(seq) FROM locations),0)",
        [],
        |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?]),
    )
    .map_err(storage)
}

// The original encrypted flag remains readable by v1. Bind its exact nonce
// and ciphertext to this completion, not just its decrypted boolean.
fn completion_aad(epoch: i64, generation: i64, marks: [i64; 3], flag: &[u8]) -> Vec<u8> {
    let mut aad = b"live-inventory:1".to_vec();
    for value in [epoch, generation, marks[0], marks[1], marks[2]] {
        aad.extend_from_slice(&value.to_be_bytes());
    }
    aad.extend_from_slice(flag);
    aad
}

pub(crate) fn mark_scan(
    tx: &Transaction<'_>,
    cipher: &Aes256Gcm,
    epoch: i64,
    dirty: bool,
) -> Result<()> {
    let data = seal(cipher, &scan_aad(epoch), &[dirty as u8])?;
    tx.execute(
        "INSERT INTO live_scan_state(root,epoch,payload) VALUES(1,?,?)
         ON CONFLICT(root) DO UPDATE SET epoch=excluded.epoch,payload=excluded.payload",
        params![epoch, data],
    )
    .map_err(storage)?;
    if !dirty {
        let marks = watermarks(tx)?;
        let generation = tx
            .query_row(
                "INSERT OR REPLACE INTO live_scan_checkpoint
                (root,epoch,intent_seq,version_id,location_seq,proof)
             VALUES(1,?,?,?,?,zeroblob(28)) RETURNING generation",
                params![epoch, marks[0], marks[1], marks[2]],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let proof = seal(
            cipher,
            &completion_aad(epoch, generation, marks, &data),
            &[],
        )?;
        if tx
            .execute(
                "UPDATE live_scan_checkpoint SET proof=? WHERE generation=?",
                params![proof, generation],
            )
            .map_err(storage)?
            != 1
        {
            return Err("storage");
        }
    }
    Ok(())
}

pub(crate) fn clean_scan(db: &Connection, cipher: &Aes256Gcm, epoch: i64) -> Result<bool> {
    if crate::store::folders::has_pending(db)?
        || !db.table_exists(None, "live_scan_state").map_err(storage)?
        || !db
            .table_exists(None, "live_scan_checkpoint")
            .map_err(storage)?
    {
        return Ok(false);
    }
    let row = db
        .query_row(
            "SELECT s.payload,c.generation,c.intent_seq,c.version_id,c.location_seq,c.proof
           FROM live_scan_checkpoint c JOIN live_scan_state s USING(root,epoch)
          WHERE c.root=1 AND c.epoch=? AND c.generation>0 AND c.generation=
          (SELECT seq FROM sqlite_sequence WHERE name='live_scan_checkpoint')",
            [epoch],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get(1)?,
                    [r.get(2)?, r.get(3)?, r.get(4)?],
                    r.get::<_, Vec<u8>>(5)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    let Some((flag, generation, marks, proof)) = row else {
        return Ok(false);
    };
    let aad = completion_aad(epoch, generation, marks, &flag);
    if unseal(cipher, &scan_aad(epoch), &flag).as_deref() != Ok(&[0][..])
        || unseal(cipher, &aad, &proof).as_deref() != Ok(&[][..])
    {
        return Ok(false);
    }
    // A later live save is legitimate. Rolling a counter back behind the
    // last authenticated inventory is not evidence of complete coverage.
    Ok(marks
        .into_iter()
        .zip(watermarks(db)?)
        .all(|(then, now)| then >= 0 && now >= then))
}

fn collapse(tx: &Transaction<'_>, cipher: &Aes256Gcm, epoch: i64) -> Result<()> {
    tx.execute("DELETE FROM live_intents", [])
        .map_err(storage)?;
    mark_scan(tx, cipher, epoch, true)
}

fn enqueue(
    tx: &Transaction<'_>,
    cipher: &Aes256Gcm,
    epoch: i64,
    tag: &[u8; 32],
    name: &str,
    attempts: u8,
) -> Result<i64> {
    let basis = current(tx, cipher, tag)?.map(|(id, _)| id);
    tx.execute("DELETE FROM live_intents WHERE path_key=?", [tag])
        .map_err(storage)?;
    let size: i64 = tx
        .query_row("SELECT count(*) FROM live_intents", [], |r| r.get(0))
        .map_err(storage)?;
    if size >= MAX_PENDING {
        return Err("rescan");
    }
    // Obtain a never-reused ID first so the ciphertext authenticates its
    // generation. A failed seal or write rolls back the prior row as well.
    let seq = tx
        .query_row(
            "INSERT INTO live_intents(epoch,path_key,expected_head,payload)
        VALUES(?,?,?,x'') RETURNING seq",
            params![epoch, tag, basis],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let payload = seal(cipher, &proof(seq, epoch, tag, basis), name.as_bytes())?;
    tx.execute(
        "UPDATE live_intents SET payload=? WHERE seq=?",
        params![payload, seq],
    )
    .map_err(storage)?;
    save_state(
        tx,
        cipher,
        seq,
        &proof(seq, epoch, tag, basis),
        attempts,
        false,
    )?;
    Ok(seq)
}

/// One ticket's transition inside the caller's transaction.
fn advance(
    tx: &Transaction<'_>,
    cipher: &Aes256Gcm,
    path_mac: &Hmac<Sha256>,
    scope: &Scope,
    epoch: i64,
    seq: i64,
    claim: Option<&str>,
) -> Result<u8> {
    let job = Job::load(tx, cipher, epoch, seq)?;
    let mut attempts = job.attempts(claim.is_none())?;
    let mut h = path_mac.clone();
    h.update(job.name.as_bytes());
    h.verify_slice(&job.tag).map_err(|_| "decrypt")?;
    if claim.is_some_and(|name| name != job.name)
        || !allowed(scope, &job.name)
        || current(tx, cipher, &job.tag)?.map(|x| x.0) != job.basis
    {
        return Err("stale");
    }
    if claim.is_none() {
        if attempts >= MAX_RETRIES {
            tx.execute("DELETE FROM live_intents WHERE seq=?", [seq])
                .map_err(storage)?;
            mark_scan(tx, cipher, epoch, true)?;
            return Err("rescan");
        }
        attempts += 1;
    }
    save_state(
        tx,
        cipher,
        seq,
        &proof(seq, epoch, &job.tag, job.basis),
        attempts,
        claim.is_some(),
    )?;
    Ok(attempts)
}

impl Store {
    /// Call after binding the approved root and starting a new observation
    /// epoch. Always scan the root as well: a crash before admission or queue
    /// saturation can lose hints. Recovered paths are relative rescan work.
    pub fn recover_intents(&mut self, epoch: u64) -> Result<Vec<(PathBuf, i64)>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let epoch = check_owner(&tx, epoch)?;
        let scope = approved_scope(&tx, &self.cipher)?;
        tx.execute_batch(DDL).map_err(storage)?;
        let mut pending = vec![];
        {
            let mut stmt = tx
                .prepare(&format!("{SELECT_JOB} ORDER BY i.seq LIMIT ?"))
                .map_err(storage)?;
            let mut rows = stmt.query([MAX_PENDING + 1]).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                let job = Job::read(row, &self.cipher)?;
                let mut h = self.path_mac.clone();
                h.update(job.name.as_bytes());
                h.verify_slice(&job.tag).map_err(|_| "decrypt")?;
                pending.push(job);
            }
        }
        if pending.len() > MAX_PENDING as usize {
            collapse(&tx, &self.cipher, epoch)?;
            tx.commit().map_err(storage)?;
            return Ok(vec![]);
        }
        let mut recovered = vec![];
        for job in pending {
            if !allowed(&scope, &job.name) {
                tx.execute("DELETE FROM live_intents WHERE seq=?", [job.seq])
                    .map_err(storage)?;
                continue;
            }
            let changed = current(&tx, &self.cipher, &job.tag)?.map(|x| x.0) != job.basis;
            let seq = if job.epoch == epoch && !changed && job.attempts(false).is_ok() {
                job.seq
            } else {
                // Invalidate any late completion, including a same-epoch worker.
                let attempts = if changed {
                    0
                } else {
                    job.state.map_or(0, |s| s.0)
                };
                enqueue(&tx, &self.cipher, epoch, &job.tag, &job.name, attempts)?
            };
            recovered.push((PathBuf::from(job.name), seq));
        }
        tx.commit().map_err(storage)?;
        Ok(recovered)
    }

    /// A new hint supersedes only the matching path. On saturation the
    /// observer must request a full rescan rather than dropping a ticket.
    pub fn admit_intent(&mut self, epoch: u64, relative: &str) -> Result<i64> {
        self.admit_notices(epoch, &[(relative, true)])?
            .pop()
            .ok_or("storage")
    }

    // Sync one bounded group of adjacent callbacks. Every hint still gets
    // its own authenticated sequence, even a rewrite of the very same path.
    // Nothing can be scheduled until the FULL transaction is durable. A name
    // that comes with `false` was removed: its ticket ends instead.
    pub(crate) fn admit_notices(&mut self, epoch: u64, names: &[(&str, bool)]) -> Result<Vec<i64>> {
        let tags: Vec<_> = names.iter().map(|(name, _)| self.path_key(name)).collect();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        Self::admit_batch(&self.cipher, tx, epoch, names, tags)
    }
    fn admit_batch(
        cipher: &Aes256Gcm,
        tx: Transaction<'_>,
        epoch: u64,
        names: &[(&str, bool)],
        tags: Vec<[u8; 32]>,
    ) -> Result<Vec<i64>> {
        let epoch = check_owner(&tx, epoch)?;
        let scope = approved_scope(&tx, cipher)?;
        let mut ids = Vec::with_capacity(names.len());
        for ((name, wanted), tag) in names.iter().zip(tags) {
            if !allowed(&scope, name) {
                return Err("outside_scope");
            }
            if !wanted {
                tx.execute("DELETE FROM live_intents WHERE path_key=?", [tag])
                    .map_err(storage)?;
                continue;
            }
            let seq = match enqueue(&tx, cipher, epoch, &tag, name, 0) {
                Err("rescan") => {
                    collapse(&tx, cipher, epoch)?;
                    tx.commit().map_err(storage)?;
                    return Err("rescan");
                }
                other => other?,
            };
            ids.push(seq);
        }
        tx.commit().map_err(storage)?;
        Ok(ids)
    }

    pub fn owns_epoch(&self, epoch: u64) -> Result<bool> {
        Ok(epoch != 0 && current_epoch(&self.db)? == epoch)
    }

    /// Rotate an existing watcher after a gap without displacing a newer owner.
    pub fn renew_epoch(&mut self, epoch: u64) -> Result<u64> {
        let expected = i64::try_from(epoch).map_err(|_| "stale")?;
        self.db
            .query_row(
                "UPDATE roots SET epoch=epoch+1 WHERE id=1 AND epoch=? AND epoch>0 RETURNING epoch",
                [expected],
                |r| r.get::<_, i64>(0),
            )
            .optional()
            .map_err(storage)?
            .map(|next| next as u64)
            .ok_or("stale")
    }

    pub fn queue_status(&self) -> Result<QueueStatus> {
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        let epoch = current_epoch(&tx)? as i64;
        let pending = if tx.table_exists(None, "live_intents").map_err(storage)? {
            tx.query_row("SELECT count(*) FROM live_intents", [], |r| {
                r.get::<_, i64>(0)
            })
            .map_err(storage)?
        } else {
            0
        };
        let dirty = !clean_scan(&tx, &self.cipher, epoch)?;
        tx.commit().map_err(storage)?;
        Ok(QueueStatus {
            pending: pending as u64,
            dirty,
        })
    }

    pub fn set_scan_dirty(&mut self, epoch: u64, dirty: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let epoch = check_owner(&tx, epoch)?;
        // SQLite asks for schema write permission even for an existing
        // CREATE IF NOT EXISTS. A waiting Windows observer may update
        // its verified scan state but must never be able to alter schema.
        if !cfg!(windows)
            || !tx
                .query_row(
                    "SELECT count(*)=5 FROM main.sqlite_schema WHERE
                   (type='table' AND name IN ('live_intents','live_job_state',
                     'live_scan_state','live_scan_checkpoint')) OR
                   (type='trigger' AND name='clean_live_job' AND tbl_name='live_intents')",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(storage)?
        {
            tx.execute_batch(DDL).map_err(storage)?;
        }
        if !dirty && crate::store::folders::has_pending(&tx)? {
            return Err("pending");
        }
        if !dirty
            && tx
                .prepare("SELECT 1 FROM live_intents LIMIT 1")
                .map_err(storage)?
                .exists([])
                .map_err(storage)?
        {
            return Err("pending");
        }
        mark_scan(&tx, &self.cipher, epoch, dirty)?;
        tx.commit().map_err(storage)
    }

    pub fn claim_intent(&mut self, epoch: u64, seq: i64, relative: &str) -> Result<u8> {
        self.transition(epoch, seq, Some(relative))
    }

    /// Claim adjacent tickets with one sync. All are claimed, or none is.
    pub(crate) fn claim_intents(
        &mut self,
        epoch: u64,
        claims: &[(i64, String)],
    ) -> Result<Vec<u8>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let epoch = check_owner(&tx, epoch)?;
        let scope = approved_scope(&tx, &self.cipher)?;
        let attempts = claims
            .iter()
            .map(|(seq, name)| {
                advance(
                    &tx,
                    &self.cipher,
                    &self.path_mac,
                    &scope,
                    epoch,
                    *seq,
                    Some(name),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        tx.commit().map_err(storage)?;
        Ok(attempts)
    }

    pub fn retry_intent(&mut self, epoch: u64, seq: i64) -> Result<()> {
        self.transition(epoch, seq, None).map(|_| ())
    }

    // A claim presents the path, a retry releases a previously claimed generation.
    fn transition(&mut self, epoch: u64, seq: i64, claim: Option<&str>) -> Result<u8> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let epoch = check_owner(&tx, epoch)?;
        let scope = approved_scope(&tx, &self.cipher)?;
        let result = advance(&tx, &self.cipher, &self.path_mac, &scope, epoch, seq, claim);
        // An exhausted ticket is retired for good before a full rescan.
        if matches!(result, Ok(_) | Err("rescan")) {
            tx.commit().map_err(storage)?;
        }
        result
    }

    /// A late cancellation must never clear a newer ticket.
    pub fn abandon_intent(&mut self, epoch: u64, seq: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let epoch = check_owner(&tx, epoch)?;
        tx.execute(
            "DELETE FROM live_intents WHERE epoch=? AND seq=?",
            params![epoch, seq],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)
    }
}

/// Authenticate the claim again inside the version writer's transaction.
pub(crate) fn finish_claimed(
    tx: &Transaction<'_>,
    cipher: &Aes256Gcm,
    epoch: u64,
    seq: i64,
    tag: &[u8; 32],
    relative: &str,
    expected_head: Option<i64>,
) -> Result<()> {
    let job = Job::load(tx, cipher, check_owner(tx, epoch)?, seq)?;
    job.attempts(true)?;
    if job.name != relative || !allowed(&approved_scope(tx, cipher)?, relative) {
        return Err("stale");
    }
    finish_intent(tx, epoch, seq, tag, expected_head)
}

/// Conditional ticket removal only. Version writes require finish_claimed.
pub fn finish_intent(
    tx: &Transaction<'_>,
    epoch: u64,
    seq: i64,
    tag: &[u8; 32],
    expected_head: Option<i64>,
) -> Result<()> {
    let epoch = check_owner(tx, epoch)?;
    let removed = tx
        .execute(
            "DELETE FROM live_intents
          WHERE seq=? AND epoch=? AND path_key=? AND expected_head IS ?",
            params![seq, epoch, tag, expected_head],
        )
        .map_err(storage)?;
    if removed != 1 {
        return Err("stale");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::Tracker;

    fn fixture() -> (tempfile::TempDir, Store, u64) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("input");
        std::fs::create_dir(&root).unwrap();
        let file = dir.path().join("db");
        drop(Tracker::with_key(&root, &file, &[], [42; 32]).unwrap());
        let mut store = Store::open(&file, &root, [42; 32]).unwrap();
        let epoch = store.begin_epoch().unwrap();
        store.recover_intents(epoch).unwrap();
        (dir, store, epoch)
    }

    #[test]
    fn writer_consumes_exactly_one_authenticated_claim_with_the_version() {
        let (_dir, mut store, epoch) = fixture();
        let name = "draft.tscn";
        let write = |store: &mut Store, seq| {
            store.commit_observed(
                Commit {
                    epoch,
                    relative: name,
                    identity: "file",
                    hash: "digest",
                    previous: None,
                    record: &Value::Null,
                    tokens: None,
                },
                None,
                Some(seq),
                None,
                None,
            )
        };
        let seq = store.admit_intent(epoch, name).unwrap();
        assert_eq!(write(&mut store, seq), Err("stale"));
        assert_eq!(store.claim_intent(epoch, seq, name), Ok(0));
        store
            .db
            .execute_batch("UPDATE live_job_state SET payload=zeroblob(30)")
            .unwrap();
        assert_eq!(write(&mut store, seq), Err("decrypt"));
        assert!(store.rows().unwrap().is_empty());
        let next = store.admit_intent(epoch, name).unwrap();
        store.claim_intent(epoch, next, name).unwrap();
        assert_eq!(write(&mut store, seq), Err("stale"));
        store.db.execute_batch("CREATE TRIGGER fail_write BEFORE INSERT ON versions BEGIN SELECT RAISE(ABORT,'injected'); END").unwrap();
        assert_eq!(write(&mut store, next), Err("storage"));
        assert_eq!(store.queue_status().unwrap().pending, 1);
        store.db.execute_batch("DROP TRIGGER fail_write").unwrap();
        assert!(write(&mut store, next).unwrap().is_some());
        assert_eq!(write(&mut store, next), Err("stale"));
        assert_eq!(store.rows().unwrap().len(), 1);
        assert_eq!(store.queue_status().unwrap().pending, 0);
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM live_job_state", [], |r| r
                    .get::<_, i64>(0)),
            Ok(0)
        );
    }

    #[test]
    fn sqlite_contention_and_disk_full_roll_back_replacement() {
        let (dir, mut store, epoch) = fixture();
        let name = "draft.tscn";
        let seq = store.admit_intent(epoch, name).unwrap();
        store.db.busy_timeout(std::time::Duration::ZERO).unwrap();
        let blocker = Connection::open(dir.path().join("db")).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(store.admit_intent(epoch, name), Err("storage"));
        assert_eq!(store.claim_intent(epoch, seq, name), Err("storage"));
        blocker.execute_batch("ROLLBACK").unwrap();
        // Bound SQLite page allocation on this disposable connection only.
        store.db.execute_batch("CREATE TABLE pressure(content BLOB);
            CREATE TRIGGER fill AFTER INSERT ON live_job_state BEGIN INSERT INTO pressure VALUES(zeroblob(2097152)); END;
            PRAGMA max_page_count=1;").unwrap();
        assert_eq!(store.admit_intent(epoch, name), Err("full"));
        store
            .db
            .execute_batch("PRAGMA max_page_count=100000; DROP TRIGGER fill;")
            .unwrap();
        assert_eq!(
            store.recover_intents(epoch),
            Ok(vec![(PathBuf::from(name), seq)])
        );
        assert_eq!(store.claim_intent(epoch, seq, name), Ok(0));
    }

    #[test]
    fn losing_a_location_pair_invalidates_the_last_inventory() {
        let (_dir, mut store, epoch) = fixture();
        let input = |relative, previous| Commit {
            epoch,
            relative,
            previous,
            identity: "physical",
            hash: "unchanged",
            record: &Value::Null,
            tokens: None,
        };
        let from = "before.tscn";
        let id = store.commit(input(from, None)).unwrap().unwrap();
        let expected = store.head(from).unwrap().unwrap().revision;
        store
            .commit_observed(
                input("after.tscn", Some(id)),
                Some(from),
                None,
                expected,
                None,
            )
            .unwrap();
        store.set_scan_dirty(epoch, false).unwrap();
        assert_eq!(watermarks(&store.db), Ok([0, id, 2]));
        assert!(!store.queue_status().unwrap().dirty);
        store.db.execute("DELETE FROM locations", []).unwrap();
        assert!(store.queue_status().unwrap().dirty);
    }

    #[cfg(windows)]
    #[test]
    fn reserved_writer_restores_timeout_and_cannot_split_an_admission() {
        use std::time::Duration;
        let (_dir, mut store, epoch) = fixture();
        let limit = Duration::from_millis(137);
        store.wait_for_locks(limit);
        let a = "a.tscn";
        let b = "b.tscn";
        let reserve = || {
            store
                .reserve_writer(Duration::ZERO, limit)
                .unwrap()
                .unwrap()
        };
        let before = watermarks(&store.db).unwrap();
        assert_eq!(
            reserve().admit(epoch, &[(a, true), ("../outside.tscn", true)]),
            Err("outside_scope")
        );
        assert_eq!(reserve().admit(epoch + 1, &[(a, true)]), Err("stale"));
        assert_eq!(store.writer_timeout().unwrap(), limit);
        assert_eq!(watermarks(&store.db).unwrap(), before);
        assert_eq!(store.queue_status().unwrap().pending, 0);
        let ids = reserve().admit(epoch, &[(a, true), (b, true)]).unwrap();
        assert_eq!(store.writer_timeout().unwrap(), limit);
        assert_eq!(store.queue_status().unwrap().pending, 2);
        assert!(ids[0] < ids[1]);
        assert_eq!(store.claim_intent(epoch, ids[0], a), Ok(0));
        assert_eq!(store.claim_intent(epoch, ids[1], b), Ok(0));
    }

    #[test]
    fn grouped_notices_keep_individual_claims_and_rollback_on_denial() {
        let (_dir, mut store, epoch) = fixture();
        let a = "a.tscn";
        let b = "b.tscn";
        let seq = store
            .admit_notices(epoch, &[(a, true), (b, true), (a, true)])
            .unwrap();
        assert!(seq[0] < seq[1] && seq[1] < seq[2]);
        assert_eq!(store.queue_status().unwrap().pending, 2);
        assert_eq!(store.claim_intent(epoch, seq[0], a), Err("stale"));
        let before = watermarks(&store.db).unwrap();
        assert_eq!(
            store.admit_notices(epoch, &[(a, true), ("../outside.tscn", true)]),
            Err("outside_scope")
        );
        assert_eq!(
            store.admit_notices(epoch + 1, &[(b, true), (a, true)]),
            Err("stale")
        );
        assert_eq!(watermarks(&store.db).unwrap(), before);
        assert_eq!(store.claim_intent(epoch, seq[1], b), Ok(0));
        assert_eq!(store.claim_intent(epoch, seq[2], a), Ok(0));
    }

    #[test]
    fn overflow_inside_a_group_collapses_even_the_successful_prefix() {
        let (_dir, mut store, epoch) = fixture();
        store.set_scan_dirty(epoch, false).unwrap();
        let tx = store.db.transaction().unwrap();
        for i in 1..MAX_PENDING {
            let name = format!("{i}.tscn");
            let mut h = store.path_mac.clone();
            h.update(name.as_bytes());
            enqueue(
                &tx,
                &store.cipher,
                epoch as i64,
                &h.finalize().into_bytes().into(),
                &name,
                0,
            )
            .unwrap();
        }
        tx.commit().unwrap();
        assert_eq!(
            store.admit_notices(epoch, &[("last.tscn", true), ("overflow.tscn", true)]),
            Err("rescan")
        );
        let status = store.queue_status().unwrap();
        assert!(status.dirty);
        assert_eq!(status.pending, 0);
        assert!(store.admit_intent(epoch, "next.tscn").unwrap() > MAX_PENDING);
    }

    #[test]
    fn overflow_invalidates_all_generations_and_requires_scan() {
        let (_dir, mut store, epoch) = fixture();
        store.set_scan_dirty(epoch, false).unwrap();
        let seq = store.admit_intent(epoch, "first.tscn").unwrap();
        store.claim_intent(epoch, seq, "first.tscn").unwrap();
        // Populate the remaining slots in a single transaction.
        let tx = store.db.transaction().unwrap();
        for i in 1..MAX_PENDING {
            let name = format!("{i}.tscn");
            let mut h = store.path_mac.clone();
            h.update(name.as_bytes());
            enqueue(
                &tx,
                &store.cipher,
                epoch as i64,
                &h.finalize().into_bytes().into(),
                &name,
                0,
            )
            .unwrap();
        }
        tx.commit().unwrap();
        assert_eq!(store.queue_status().unwrap().pending, 4096);
        assert_eq!(store.admit_intent(epoch, "overflow.tscn"), Err("rescan"));
        assert_eq!(store.retry_intent(epoch, seq), Err("stale"));
        let status = store.queue_status().unwrap();
        assert!(status.dirty);
        assert_eq!(status.pending, 0);
        assert!(store.admit_intent(epoch, "new.tscn").unwrap() > 4096);
    }
}
