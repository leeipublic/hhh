//! A bounded full-scan fallback on a rehearsal copy. A clean checkpoint
//! requires two matching inventories and no outstanding or newer jobs.
//! Only changed or newly visible files need a reader. No intermediate
//! states, deletions or timestamps are inferred from a gap.
use super::*;
use crate::export::digest;

#[derive(PartialEq)]
struct Inventory {
    // Same ordering as Scope::complete_files. No paths in the checkpoint.
    fingerprints: Vec<[u8; 32]>,
    rechecks: Vec<PathBuf>,
}

pub struct Scan {
    session: [u8; 16],
    revision: i64,
    seq: i64,
    inventory: Inventory,
}

fn watermark(db: &Connection, epoch: i64) -> Result<(i64, i64)> {
    db.query_row(
        "SELECT revision,next_seq-1 FROM tracking_meta
                  WHERE root=1 AND (SELECT epoch FROM roots WHERE id=1)=?
                  AND NOT EXISTS(SELECT 1 FROM analysis_jobs)",
        [epoch],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(storage)?
    .ok_or("stale")
}

fn checkpoint_aad(
    session: &[u8; 16],
    project: &[u8; 16],
    epoch: i64,
    revision: i64,
    seq: i64,
) -> Vec<u8> {
    [
        b"scan:1".as_slice(),
        project,
        session,
        &epoch.to_be_bytes(),
        &revision.to_be_bytes(),
        &seq.to_be_bytes(),
    ]
    .concat()
}

impl Queue {
    pub fn needs_scan(&self) -> Result<bool> {
        if self.scope.verified_selection().is_err() {
            return Ok(true);
        }
        let (revision, seq) = match watermark(&self.db, self.epoch) {
            Ok(mark) => mark,
            Err("stale") => return Ok(true),
            Err(e) => return Err(e),
        };
        let blob: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT payload FROM scan_checkpoints WHERE epoch=? AND committed_seq=?",
                params![self.epoch, seq],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?;
        let Some(blob) = blob else { return Ok(true) };
        let aad = checkpoint_aad(&self.session, &self.project, self.epoch, revision, seq);
        Ok(!unseal(&self.cipher, &aad, &blob).is_ok_and(|bytes| bytes.len() == 32))
    }

    fn inventory(&self) -> Result<Inventory> {
        let mut rechecks = vec![];
        let mut fingerprints = vec![];
        let mut known = 0i64;
        for path in self.scope.complete_files(MAX_PENDING as usize)? {
            let opened = self.scope.open(&path)?;
            let tag = mac(&self.path_key, opened.relative.as_bytes());
            let hash = digest(&opened.file)?;
            if !opened.unchanged(&self.scope.open(&path)?) {
                return Err("unstable");
            }
            let matching = if let Some((head, v)) = latest(&self.db, &self.cipher, &tag)? {
                if v.relative != opened.relative {
                    return Err("decrypt");
                }
                known += 1;
                v.hash == hash && self.binding(head, v.identity)? == opened.identity.as_bytes()
            } else {
                false
            };
            if !matching {
                rechecks.push(path);
            }
            let proof = [
                b"scan-file:1".as_slice(),
                &tag,
                hash.as_bytes(),
                opened.identity.as_bytes(),
            ]
            .concat();
            fingerprints.push(mac(&self.path_key, &proof));
        }
        let paths: i64 = self
            .db
            .query_row("SELECT count(DISTINCT path_key) FROM versions", [], |r| {
                r.get(0)
            })
            .map_err(storage)?;
        if known != paths {
            return Err("incomplete");
        }
        self.scope.verified_selection()?;
        Ok(Inventory {
            fingerprints,
            rechecks,
        })
    }

    pub fn start_scan(&mut self) -> Result<Scan> {
        // Invalidate the prior mark even when enumeration fails or the
        // process exits before the second pass.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        dirty(&tx, self.epoch)?;
        bump(&tx)?;
        tx.commit().map_err(storage)?;
        let (revision, seq) = watermark(&self.db, self.epoch)?;
        Ok(Scan {
            session: self.session,
            revision,
            seq,
            inventory: self.inventory()?,
        })
    }

    /// A nonzero return means durable rechecks were admitted. Keep the
    /// checkpoint dirty until an actual writer has reconciled those states.
    pub fn finish_scan(&mut self, scan: Scan) -> Result<usize> {
        let expected = (scan.revision, scan.seq);
        if scan.session != self.session || watermark(&self.db, self.epoch)? != expected {
            return Err("stale");
        }
        if self.inventory()? != scan.inventory {
            return Err("unstable");
        }
        if !scan.inventory.rechecks.is_empty() {
            let count = scan.inventory.rechecks.len();
            for path in scan.inventory.rechecks {
                self.admit(&path, 0)?;
            }
            return Ok(count);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if watermark(&tx, self.epoch)? != expected {
            return Err("stale");
        }
        bump(&tx)?;
        let (revision, seq) = watermark(&tx, self.epoch)?;
        let aad = checkpoint_aad(&self.session, &self.project, self.epoch, revision, seq);
        let digest = mac(&self.path_key, scan.inventory.fingerprints.as_flattened());
        let payload = seal(&self.cipher, &aad, &digest)?;
        tx.execute(
            "INSERT INTO scan_checkpoints(epoch,committed_seq,payload) VALUES(?,?,?)",
            params![self.epoch, seq, payload],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(0)
    }
}
