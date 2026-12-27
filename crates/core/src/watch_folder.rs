//! The saved claim only authorizes rechecking a previously observed
//! native directory pair. Never infer a pair from file names or matching bytes.
use super::*;
use crate::store::PendingFolder;
use sha2::{Digest, Sha256};

// Include untracked siblings too. An edited file may retain its identity;
// its bytes will be measured independently during the mandatory rescan.
pub(super) fn signature(
    scope: &Scope,
    from: &Path,
    to: &Path,
    children: &[PathBuf],
) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    let before = scope.parent_identity(from)?;
    if !scope.moved_away(from, &before, to, true)? {
        return Err("unstable");
    }
    let after = scope.parent_identity(to)?;
    let directory = scope.folder_id(to)?;
    hash.update(serde_json::to_vec(&(&before, &after, &directory)).map_err(|_| "path")?);
    for child in children {
        let opened = scope.open(child)?;
        hash.update(
            serde_json::to_vec(&(
                opened.relative,
                opened.identity,
                scope.parent_identity(child)?,
            ))
            .map_err(|_| "path")?,
        );
    }
    if scope.parent_identity(to)? != after
        || scope.folder_id(to)? != directory
        || !scope.moved_away(from, &before, to, true)?
    {
        return Err("unstable");
    }
    Ok(hash.finalize().into())
}

impl Tracker {
    pub(super) fn apply_pending_folder(&mut self, pending: &PendingFolder) -> Result<bool> {
        let scope = &self.scope;
        let claim = &pending.claim;
        let from = scope.root().join(&claim.from);
        let to = scope.root().join(&claim.to);
        let result = self.store.finish_folder(self.epoch, pending, || {
            let children = scope.moved_children(&from, &to)?;
            if signature(scope, &from, &to, &children)? != claim.tree
                || self.lost.load(Ordering::Acquire)
            {
                return Err("unstable");
            }
            #[cfg(test)]
            folder_resume_tests::checkpoint();
            Ok(())
        });
        match result {
            Ok(_) => Ok(true),
            // Windows: another program can hold a file open for a moment.
            Err("stale" | "unstable" | "outside_scope" | "unavailable" | "limited" | "locked")
                if self.store.owns_epoch(self.epoch)? =>
            {
                self.store.discard_folder(self.epoch, pending)?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}
