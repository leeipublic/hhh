//! The v1 writer uses encrypted live intents. The independent v2 Queue
//! remains a rehearsal on a copy, with no live version writes.
use super::*;
use crate::scope::{Opened, Scope, Stamp};

#[path = "intent.rs"]
mod intent;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use intent::mark_scan;
pub use intent::{QueueStatus, finish_intent};
pub(crate) use intent::{clean_scan, finish_claimed, scan_aad};

#[path = "identity.rs"]
mod identity;
pub use identity::{Before, Decision, MoveBefore};

#[path = "reconcile.rs"]
mod reconcile;
pub use reconcile::Scan;

const MAX_PENDING: i64 = 4096;
pub struct Queue {
    db: Connection,
    cipher: Aes256Gcm,
    path_key: [u8; 32],
    scope: Scope,
    project: [u8; 16],
    session: [u8; 16],
    epoch: i64,
}

pub struct Ticket {
    session: [u8; 16],
    seq: i64,
    attempts: i64,
    path: PathBuf,
    observed: Stamp,
    relative: String,
    arrival_matches: bool,
}

impl Ticket {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn aad(
    project: &[u8; 16],
    purpose: &[u8],
    seq: i64,
    epoch: i64,
    generation: i64,
    path: &[u8; 32],
    head: Option<i64>,
) -> Vec<u8> {
    [
        purpose,
        project,
        &seq.to_be_bytes(),
        &epoch.to_be_bytes(),
        &generation.to_be_bytes(),
        path,
        &head.unwrap_or(0).to_be_bytes(),
    ]
    .concat()
}

fn bump(tx: &Connection) -> Result<()> {
    tx.execute(
        "UPDATE tracking_meta SET revision=revision+1 WHERE root=1",
        [],
    )
    .map_err(storage)?;
    Ok(())
}

fn dirty(tx: &Connection, epoch: i64) -> Result<()> {
    // No valid contiguous watermark: restart requires a full rescan.
    tx.execute("DELETE FROM scan_checkpoints WHERE epoch=?", [epoch])
        .map_err(storage)?;
    Ok(())
}

impl Queue {
    pub fn resume(copy: &Path, root: &Path, key: [u8; 32]) -> Result<Self> {
        let mut db = migration::exclusive(copy)?;
        if migration::schema(&db)? != 2 {
            return Err("schema");
        }
        let cipher = cipher(&key);
        let grant = read_grant(&db, &cipher)?;
        migration::queue_ready(&db, &cipher)?;
        if grant.path != root {
            return Err("root_mismatch");
        }
        let scope = Scope::new(root, &grant.exclusions)?;
        if grant.identity != Some(scope.root_identity()?) {
            return Err("root_changed");
        }
        let (project, epoch): ([u8; 16], i64) = db
            .query_row(
                "SELECT project_id,epoch FROM tracking_meta JOIN roots ON roots.id=root
             WHERE epoch>0 AND backfill_cursor=next_version-1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage)?;
        let mut session = [0; 16];
        getrandom::fill(&mut session).map_err(|_| "random")?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.execute("DELETE FROM analysis_jobs WHERE epoch<>?", [epoch])
            .map_err(storage)?;
        tx.execute("UPDATE analysis_jobs SET state='dirty',due_ms=0", [])
            .map_err(storage)?;
        dirty(&tx, epoch)?;
        bump(&tx)?;
        tx.commit().map_err(storage)?;
        Ok(Self {
            db,
            cipher,
            path_key: mac(&key, b"hhh:local:path:1"),
            scope,
            project,
            session,
            epoch,
        })
    }

    /// Only approved, registered inputs may create a durable intent.
    pub fn admit(&mut self, path: &Path, due_ms: i64) -> Result<i64> {
        let opened = self.scope.open(path)?;
        let relative = opened.relative;
        let tag = mac(&self.path_key, relative.as_bytes());
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let epoch = self.epoch;
        if current_epoch(&tx)? != epoch as u64 {
            return Err("stale");
        }
        tx.execute(
            "DELETE FROM analysis_jobs WHERE epoch=? AND path_key=?",
            params![epoch, tag],
        )
        .map_err(storage)?;
        let pending: i64 = tx
            .query_row("SELECT count(*) FROM analysis_jobs", [], |r| r.get(0))
            .map_err(storage)?;
        if pending >= MAX_PENDING {
            dirty(&tx, epoch)?;
            bump(&tx)?;
            tx.commit().map_err(storage)?;
            return Err("rescan");
        }
        let seq: i64 = tx
            .query_row(
                "UPDATE tracking_meta SET next_seq=next_seq+1,revision=revision+1
            WHERE root=1 RETURNING next_seq-1",
                [],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let generation: i64 = tx
            .query_row(
                "SELECT coalesce(max(generation),0)+1 FROM tracking_events
            WHERE path_key=? AND epoch=?",
                params![tag, epoch],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let head = latest(&tx, &self.cipher, &tag)?.map(|(id, _)| id);
        let event = seal(
            &self.cipher,
            &aad(
                &self.project,
                b"event:1",
                seq,
                epoch,
                generation,
                &tag,
                None,
            ),
            b"recheck",
        )?;
        let job = seal(
            &self.cipher,
            &aad(&self.project, b"job:2", seq, epoch, generation, &tag, head),
            &serde_json::to_vec(&(&relative, &opened.identity)).map_err(|_| "invalid")?,
        )?;
        tx.execute(
            "INSERT INTO tracking_events(seq,epoch,path_key,generation,kind,payload)
            VALUES(?,?,?,?,'recheck',?)",
            params![seq, epoch, tag, generation, event],
        )
        .map_err(storage)?;
        tx.execute(
            "INSERT INTO analysis_jobs(seq,epoch,path_key,generation,expected_head,
                                       state,due_ms,attempts,payload)
            VALUES(?,?,?,?,?,'dirty',?,0,?)",
            params![seq, epoch, tag, generation, head, due_ms, job],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(seq)
    }

    pub fn claim(&mut self, now_ms: i64) -> Result<Option<Ticket>> {
        let epoch = self.epoch;
        let next = self
            .db
            .query_row(
                "SELECT seq,generation,path_key,expected_head,payload,attempts FROM analysis_jobs
             WHERE state='dirty' AND due_ms<=? AND epoch=? ORDER BY due_ms,seq LIMIT 1",
                params![now_ms, epoch],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, [u8; 32]>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Vec<u8>>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(storage)?;
        let Some((seq, generation, tag, head, payload, attempts)) = next else {
            return Ok(None);
        };
        let (relative, arrival): (String, String) = match unseal(
            &self.cipher,
            &aad(&self.project, b"job:2", seq, epoch, generation, &tag, head),
            &payload,
        ) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "decrypt")?,
            Err(_) => {
                // The original rehearsal stored only a relative path. These
                // rechecks have no evidence to support an automatic link.
                let bytes = unseal(
                    &self.cipher,
                    &aad(&self.project, b"job:1", seq, epoch, generation, &tag, head),
                    &payload,
                )?;
                (
                    String::from_utf8(bytes).map_err(|_| "decrypt")?,
                    String::new(),
                )
            }
        };
        if mac(&self.path_key, relative.as_bytes()) != tag {
            return Err("decrypt");
        }
        let path = self.scope.root().join(relative);
        let observed = self.scope.open(&path);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let changed = tx.execute(
            "UPDATE analysis_jobs SET state='checking'
            WHERE seq=? AND state='dirty' AND epoch=(SELECT epoch FROM roots WHERE id=1)
            AND generation=(SELECT max(generation) FROM tracking_events WHERE path_key=? AND epoch=?)
            AND expected_head IS (SELECT max(id) FROM versions WHERE path_key=?)",
            params![seq,tag,epoch,tag],
        ).map_err(storage)?;
        if changed != 1 || observed.is_err() {
            tx.execute("DELETE FROM analysis_jobs WHERE seq=?", [seq])
                .map_err(storage)?;
            dirty(&tx, epoch)?;
            bump(&tx)?;
            tx.commit().map_err(storage)?;
            return Err("rescan");
        }
        bump(&tx)?;
        tx.commit().map_err(storage)?;
        Ok(Some(Ticket {
            session: self.session,
            seq,
            attempts,
            path,
            arrival_matches: observed
                .as_ref()
                .is_ok_and(|opened| opened.identity == arrival),
            // A claimed job can outlive the queue. Retain exactly the fields
            // checked at completion, without pinning a child file on Windows.
            relative: observed.as_ref().map_err(|_| "rescan")?.relative.clone(),
            observed: observed?.into_stamp(),
        }))
    }

    pub fn retry(&mut self, ticket: &Ticket, due_ms: i64) -> Result<()> {
        self.complete(ticket, Some(due_ms))
    }
    pub fn finish(&mut self, ticket: &Ticket) -> Result<()> {
        self.complete(ticket, None)
    }

    fn complete(&mut self, ticket: &Ticket, retry: Option<i64>) -> Result<()> {
        if ticket.session != self.session {
            return Err("stale");
        }
        let stable = retry.is_some()
            || self
                .scope
                .open(&ticket.path)
                .is_ok_and(|now| ticket.observed.matches(&now));
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let tag = mac(&self.path_key, ticket.relative.as_bytes());
        if !current_ticket(&tx, ticket, &tag, self.epoch)? {
            return Err("stale");
        }
        if let Some(due) = retry
            && ticket.attempts < 5
        {
            tx.execute(
                "UPDATE analysis_jobs SET state='dirty',attempts=attempts+1,due_ms=? WHERE seq=?",
                params![due, ticket.seq],
            )
            .map_err(storage)?;
        } else {
            tx.execute("DELETE FROM analysis_jobs WHERE seq=?", [ticket.seq])
                .map_err(storage)?;
            if retry.is_some() || !stable {
                dirty(&tx, self.epoch)?;
            }
        }
        bump(&tx)?;
        tx.commit().map_err(storage)?;
        if !stable {
            return Err("rescan");
        }
        Ok(())
    }
}

fn current_ticket(db: &Connection, ticket: &Ticket, tag: &[u8; 32], epoch: i64) -> Result<bool> {
    db.query_row(
            "SELECT EXISTS(SELECT 1 FROM analysis_jobs
            WHERE seq=? AND state='checking' AND attempts=? AND path_key=? AND epoch=?
            AND epoch=(SELECT epoch FROM roots WHERE id=1)
            AND generation=(SELECT max(generation) FROM tracking_events WHERE path_key=? AND epoch=?)
            AND expected_head IS (SELECT max(id) FROM versions WHERE path_key=?))",
            params![ticket.seq,ticket.attempts,tag,epoch,tag,epoch,tag],
            |r|r.get(0),
        ).map_err(storage)
}
