//! One in-flight directory claim per observer. This is not a location:
//! until the location transaction commits, all original heads stay visible.
use super::*;
use sha2::{Digest, Sha256};

const DDL: &str = "
CREATE TABLE IF NOT EXISTS live_pending_folder(
 generation INTEGER PRIMARY KEY AUTOINCREMENT,
 root INTEGER NOT NULL UNIQUE CHECK(root=1),
 epoch INTEGER NOT NULL CHECK(epoch>0),
 payload BLOB NOT NULL CHECK(length(payload) BETWEEN 28 AND 4194332)
) STRICT;";
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct FolderClaim {
    pub from: String,
    pub to: String,
    pub members: Vec<(String, String, String)>,
    pub tree: [u8; 32],
    basis: [u8; 32],
    scan: [u8; 32],
}

pub(crate) struct PendingFolder {
    pub claim: FolderClaim,
    generation: i64,
    epoch: i64,
    // Bind the exact authenticated row read before the location transaction.
    sealed: Vec<u8>,
}

fn aad(generation: i64, epoch: i64) -> Vec<u8> {
    [
        b"live-pending-folder:1".as_slice(),
        &generation.to_be_bytes(),
        &epoch.to_be_bytes(),
    ]
    .concat()
}

fn basis(
    db: &Connection,
    cipher: &Aes256Gcm,
    mac: &Hmac<Sha256>,
    members: &[(String, String, String)],
) -> Result<[u8; 32]> {
    let mut digest = Sha256::new();
    let grant = read_grant(db, cipher)?;
    digest.update(serde_json::to_vec(&grant).map_err(|_| "path")?);
    for (old, new, identity) in members {
        let key = |name: &str| -> [u8; 32] {
            let mut h = mac.clone();
            Mac::update(&mut h, name.as_bytes());
            h.finalize().into_bytes().into()
        };
        let tag = key(old);
        if current(db, cipher, &key(new))?.is_some() {
            return Err("stale");
        }
        let (id, v) = current(db, cipher, &tag)?.ok_or("stale")?;
        let bound = revisions::binding(db, cipher, id, &v.identity)?;
        if bound != *identity || v.relative != *old {
            return Err("stale");
        }
        let revision = revisions::lookup(db, cipher, id, &tag, &bound)?;
        digest.update(serde_json::to_vec(&(id, revision)).map_err(|_| "integrity")?);
    }
    Ok(digest.finalize().into())
}

// A discard rewrites the encrypted scan marker even within the same epoch.
// Bind this exact marker so restoring a discarded row cannot authorize a move.
fn scan_id(db: &Connection, cipher: &Aes256Gcm, epoch: i64) -> Result<[u8; 32]> {
    let flag = db
        .query_row(
            "SELECT payload FROM live_scan_state WHERE root=1 AND epoch=?",
            [epoch],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .optional()
        .map_err(storage)?
        .ok_or("stale")?;
    if unseal(cipher, &queue::scan_aad(epoch), &flag)? != [1] {
        return Err("stale");
    }
    Ok(Sha256::digest(&flag).into())
}

impl PendingFolder {
    pub(super) fn verify(
        &self,
        db: &Connection,
        cipher: &Aes256Gcm,
        mac: &Hmac<Sha256>,
    ) -> Result<()> {
        if scan_id(db, cipher, self.epoch)? != self.claim.scan {
            return Err("stale");
        }
        if basis(db, cipher, mac, &self.claim.members)? != self.claim.basis {
            return Err("stale");
        }
        Ok(())
    }

    pub(super) fn consume(&self, db: &Connection) -> Result<()> {
        if db
            .execute(
                "DELETE FROM live_pending_folder
             WHERE root=1 AND generation=? AND epoch=? AND payload=?",
                params![self.generation, self.epoch, self.sealed],
            )
            .map_err(storage)?
            != 1
        {
            return Err("stale");
        }
        Ok(())
    }
}

impl Store {
    pub(crate) fn prepare_folder(
        &mut self,
        epoch: u64,
        from: &str,
        to: &str,
        members: &[(String, String, String)],
        tree: [u8; 32],
    ) -> Result<PendingFolder> {
        if members.is_empty()
            || members.len() > LIMIT
            || members
                .iter()
                .map(|(a, b, c)| a.len() + b.len() + c.len())
                .sum::<usize>()
                > MAX_BYTES
        {
            return Err("limited");
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if epoch == 0 || current_epoch(&tx)? != epoch {
            return Err("stale");
        }
        let epoch = epoch as i64;
        queue::mark_scan(&tx, &self.cipher, epoch, true)?;
        let claim = FolderClaim {
            scan: scan_id(&tx, &self.cipher, epoch)?,
            from: from.to_owned(),
            to: to.to_owned(),
            members: members.to_vec(),
            tree,
            basis: basis(&tx, &self.cipher, &self.path_mac, members)?,
        };
        let bytes = serde_json::to_vec(&claim).map_err(|_| "path")?;
        if bytes.len() > MAX_BYTES {
            return Err("limited");
        }
        tx.execute_batch(DDL).map_err(storage)?;
        let generation = tx
            .query_row(
                "INSERT INTO live_pending_folder(root,epoch,payload)
             VALUES(1,?,zeroblob(28)) RETURNING generation",
                [epoch],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let sealed = seal(&self.cipher, &aad(generation, epoch), &bytes)?;
        tx.execute(
            "UPDATE live_pending_folder SET payload=? WHERE generation=?",
            params![sealed, generation],
        )
        .map_err(storage)?;
        // No individual path is retired before the complete claim is durable.
        for (old, new, _) in members {
            for name in [old, new] {
                let mut h = self.path_mac.clone();
                Mac::update(&mut h, name.as_bytes());
                let tag: [u8; 32] = h.finalize().into_bytes().into();
                tx.execute(
                    "DELETE FROM live_intents WHERE epoch=? AND path_key=?",
                    params![epoch, tag],
                )
                .map_err(storage)?;
            }
        }
        tx.commit().map_err(storage)?;
        Ok(PendingFolder {
            claim,
            generation,
            epoch,
            sealed,
        })
    }

    pub(crate) fn pending_folder(&self) -> Result<Option<PendingFolder>> {
        if !super::has_pending(&self.db)? {
            return Ok(None);
        }
        let (generation, epoch, sealed): (i64, i64, Vec<u8>) = self
            .db
            .query_row(
                "SELECT generation,epoch,payload FROM live_pending_folder
             WHERE root=1 AND length(payload) BETWEEN 28 AND 4194332
             AND generation=(SELECT seq FROM sqlite_sequence WHERE name='live_pending_folder')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(storage)?
            .ok_or("integrity")?;
        let bytes = unseal(&self.cipher, &aad(generation, epoch), &sealed)?;
        let claim: FolderClaim = serde_json::from_slice(&bytes).map_err(|_| "integrity")?;
        if claim.members.is_empty() || claim.members.len() > LIMIT {
            return Err("integrity");
        }
        Ok(Some(PendingFolder {
            claim,
            generation,
            epoch,
            sealed,
        }))
    }

    pub(crate) fn discard_folder(&mut self, epoch: u64, pending: &PendingFolder) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if current_epoch(&tx)? != epoch {
            return Err("stale");
        }
        pending.consume(&tx)?;
        queue::mark_scan(&tx, &self.cipher, epoch as i64, true)?;
        tx.commit().map_err(storage)
    }
}
