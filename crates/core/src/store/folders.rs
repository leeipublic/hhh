//! One subordinate directory move is one atomic range in the v1 location
//! journal. File contents, immutable snapshots and creation counts stay put.
use super::*;
use crate::scope::{Scope, eligible};
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

#[cfg(any(windows, target_os = "macos"))]
mod pending;
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use pending::PendingFolder;

pub(super) fn has_pending(db: &Connection) -> Result<bool> {
    Ok(db
        .table_exists(None, "live_pending_folder")
        .map_err(storage)?
        && db
            .prepare("SELECT 1 FROM live_pending_folder LIMIT 1")
            .map_err(storage)?
            .exists([])
            .map_err(storage)?)
}

const LIMIT: usize = crate::scope::MAX_FOLDER_FILES;

// The first location sequence doubles as the monotonically increasing
// subtree revision. Both endpoints are part of the authenticated proof.
const DDL: &str = "
CREATE TABLE IF NOT EXISTS live_folder_moves(
    subtree_revision INTEGER PRIMARY KEY REFERENCES locations(seq) CHECK(subtree_revision>0 AND subtree_revision%2=1),
    last_seq INTEGER NOT NULL REFERENCES locations(seq) CHECK(last_seq%2=0 AND last_seq>subtree_revision),
    epoch INTEGER NOT NULL CHECK(epoch>0),
    payload BLOB NOT NULL
) STRICT;";

/// Append the same source-vacated / destination-bound pair for single-file
/// moves and folder members. The caller already holds the project writer.
pub(super) fn relocate(
    tx: &Connection,
    cipher: &Aes256Gcm,
    from: (&[u8; 32], &str),
    to: (&[u8; 32], &str),
    id: i64,
) -> Result<i64> {
    let (first, watermark): (i64, i64) = tx
        .query_row(
            "SELECT coalesce(max(seq),0)+1,
         (SELECT coalesce(max(id),0) FROM versions) FROM locations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    if first % 2 != 1 {
        return Err("integrity");
    }
    let second = first.checked_add(1).ok_or("storage")?;
    for (seq, (key, name), head) in [(first, from, None), (second, to, Some(id))] {
        let payload = seal(
            cipher,
            &location_aad(seq, watermark, head, key),
            name.as_bytes(),
        )?;
        tx.execute(
            "INSERT INTO locations(seq,path_key,watermark,head,payload) VALUES(?,?,?,?,?)",
            params![seq, key, watermark, head, payload],
        )
        .map_err(storage)?;
    }
    Ok(first)
}

fn batch_aad(db: &Connection, first: i64, last: i64, epoch: u64) -> Result<[u8; 32]> {
    use sha2::Digest;
    if first <= 0
        || first % 2 != 1
        || last <= first
        || last % 2 != 0
        || last - first >= 2 * LIMIT as i64
        || epoch == 0
    {
        return Err("integrity");
    }
    let mut digest = Sha256::new();
    digest.update(b"live-folder:1");
    digest.update(first.to_be_bytes());
    digest.update(last.to_be_bytes());
    digest.update(epoch.to_be_bytes());
    let mut stmt = db
        .prepare_cached("SELECT seq,payload FROM locations WHERE seq BETWEEN ? AND ? ORDER BY seq")
        .map_err(storage)?;
    let mut rows = stmt.query([first, last]).map_err(storage)?;
    for expected in first..=last {
        let row = rows.next().map_err(storage)?.ok_or("integrity")?;
        if row.get::<_, i64>(0).map_err(storage)? != expected {
            return Err("integrity");
        }
        // Each location ciphertext already authenticates its path key,
        // sequence, version watermark and head.
        let data: Vec<u8> = row.get(1).map_err(storage)?;
        digest.update((data.len() as u64).to_be_bytes());
        digest.update(data);
    }
    Ok(digest.finalize().into())
}

pub(super) fn validate(db: &Connection, cipher: &Aes256Gcm) -> Result<()> {
    if !db
        .table_exists(None, "live_folder_moves")
        .map_err(storage)?
    {
        return Ok(());
    }
    let mut stmt = db
        .prepare(
            "SELECT subtree_revision,last_seq,epoch,payload
         FROM live_folder_moves ORDER BY subtree_revision",
        )
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    let mut prior = 0;
    while let Some(row) = rows.next().map_err(storage)? {
        let first = row.get(0).map_err(storage)?;
        let last = row.get(1).map_err(storage)?;
        let epoch: i64 = row.get(2).map_err(storage)?;
        let data: Vec<u8> = row.get(3).map_err(storage)?;
        if first <= prior || epoch <= 0 {
            return Err("integrity");
        }
        let aad = batch_aad(db, first, last, epoch as u64)?;
        let plain = unseal(cipher, &aad, &data)?;
        serde_json::from_slice::<[String; 2]>(&plain).map_err(|_| "integrity")?;
        prior = last;
    }
    Ok(())
}

fn checked<'a>(scope: &Scope, name: &'a str) -> Result<&'a Path> {
    let p = Path::new(name);
    if name.is_empty()
        || name.len() > 16384
        || name.contains('\0')
        || p.components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || p.components().collect::<PathBuf>().as_os_str() != p.as_os_str()
        || scope.approved(&scope.root().join(p)).is_err()
    {
        return Err("outside_scope");
    }
    Ok(p)
}

// Reject uncertain aliases; folded names must never establish identity.
fn folded(name: &str) -> PathBuf {
    PathBuf::from(name.to_lowercase().nfc().collect::<String>())
}

impl Store {
    /// The observer supplies one proven directory pair and the complete set
    /// of tracked children. Revalidate the physical tree just before commit.
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn finish_folder(
        &mut self,
        epoch: u64,
        pending: &PendingFolder,
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<usize> {
        let claim = &pending.claim;
        self.apply_folder(
            epoch,
            &claim.from,
            &claim.to,
            &claim.members,
            Some(pending),
            validate,
        )
    }

    #[cfg(test)]
    fn move_folder(
        &mut self,
        epoch: u64,
        from: &str,
        to: &str,
        moves: &[(String, String, String)],
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<usize> {
        self.apply_folder(
            epoch,
            from,
            to,
            moves,
            #[cfg(any(windows, target_os = "macos"))]
            None,
            validate,
        )
    }

    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    fn apply_folder(
        &mut self,
        epoch: u64,
        from: &str,
        to: &str,
        moves: &[(String, String, String)],
        #[cfg(any(windows, target_os = "macos"))] pending: Option<&PendingFolder>,
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<usize> {
        if moves.is_empty() || moves.len() > LIMIT {
            return Err("limited");
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if epoch == 0 || current_epoch(&tx)? != epoch {
            return Err("stale");
        }
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(ticket) = pending {
            ticket.verify(&tx, &self.cipher, &self.path_mac)?;
            // A failed validation or crash rolls this deletion back with every location.
            ticket.consume(&tx)?;
        }
        let grant = read_grant(&tx, &self.cipher)?;
        let scope = Scope::new(&grant.path, &grant.exclusions)?;
        if grant.identity != Some(scope.root_identity()?) {
            return Err("root_changed");
        }
        let (src, dst) = (checked(&scope, from)?, checked(&scope, to)?);
        // A Windows ticket carries an exact, freshly enumerated tree. A
        // case-only rename has the same folded root, yet changes every path.
        #[cfg(windows)]
        let native = pending.is_some();
        #[cfg(not(windows))]
        let native = false;
        let spelling =
            native && src != dst && src.parent() == dst.parent() && folded(from) == folded(to);
        if !spelling
            && (folded(from).starts_with(folded(to)) || folded(to).starts_with(folded(from)))
        {
            return Err("stale");
        }
        let unique_path = |name: &str| {
            if native {
                PathBuf::from(name)
            } else {
                folded(name)
            }
        };
        let source = scope.root().join(src);
        let parent = scope.parent_identity(&source)?;
        let has_queue = tx.table_exists(None, "live_intents").map_err(storage)?;
        tx.execute_batch(DDL).map_err(storage)?;
        let mut paths = HashSet::new();
        let mut objects = HashSet::new();
        let mut start = None;
        let key = |name: &str| -> [u8; 32] {
            let mut h = self.path_mac.clone();
            h.update(name.as_bytes());
            h.finalize().into_bytes().into()
        };
        for (old, new, identity) in moves {
            let previous = checked(&scope, old)?;
            let target = checked(&scope, new)?;
            let suffix = previous.strip_prefix(src).map_err(|_| "outside_scope")?;
            // On Windows a folder inside can have been renamed before the
            // notice of this move was read. The identity below proves the file.
            let inner = cfg!(windows)
                && target.starts_with(dst)
                && target.file_name() == previous.file_name();
            if suffix.as_os_str().is_empty()
                || dst.join(suffix) != target && !inner
                || !eligible(previous)
                || !eligible(target)
            {
                return Err("outside_scope");
            }
            if !paths.insert(unique_path(old))
                || !paths.insert(unique_path(new))
                || !objects.insert(identity)
            {
                return Err("stale");
            }
            let (a, b) = (key(old), key(new));
            if has_queue
                && tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM live_intents WHERE path_key IN (?,?))",
                        params![a, b],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(storage)?
            {
                return Err("stale");
            }
            if current(&tx, &self.cipher, &b)?.is_some() {
                return Err("stale");
            }
            let prior = current(&tx, &self.cipher, &a)?.ok_or("stale")?;
            let (id, v) = &prior;
            let bound = revisions::binding(&tx, &self.cipher, *id, &v.identity)?;
            if v.relative != *old
                || bound != *identity
                || scope.open(&scope.root().join(target))?.identity != bound
            {
                return Err("stale");
            }
            let rev = revisions::lookup(&tx, &self.cipher, *id, &a, &bound)?;
            let next = revisions::next(&tx, &self.cipher, &a, Some(&prior), rev, true)?;
            let seq = relocate(&tx, &self.cipher, (&a, old), (&b, new), *id)?;
            start.get_or_insert(seq);
            next.append(&tx, &self.cipher, *id, &b, &bound)?;
        }
        let first = start.ok_or("stale")?;
        let last = first
            .checked_add((2 * moves.len() - 1) as i64)
            .ok_or("storage")?;
        let aad = batch_aad(&tx, first, last, epoch)?;
        let names = serde_json::to_vec(&[from, to]).map_err(|_| "path")?;
        let data = seal(&self.cipher, &aad, &names)?;
        tx.execute(
            "INSERT INTO live_folder_moves(subtree_revision,last_seq,epoch,payload)
             VALUES(?,?,?,?)",
            params![first, last, epoch as i64, data],
        )
        .map_err(storage)?;
        let vacated = if native {
            scope.moved_away(&source, &parent, &scope.root().join(dst), true)?
        } else {
            scope.confirmed_absent(&source, &parent)?
        };
        if !vacated {
            return Err("stale");
        }
        validate()?;
        tx.commit().map_err(storage)?;
        Ok(moves.len())
    }
}

#[cfg(test)]
mod tests;
