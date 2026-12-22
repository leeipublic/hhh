//! Parent-owned split state is sealed with the existing grant. Older readers
//! still see the union and cannot silently resume tracking a delegated path.
use super::*;
use crate::scope::{Scope, relative_key};
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Delegation {
    pub child_id: String,
    pub relative: PathBuf,
    pub identity: String,
    pub revision: u64,
}
pub(super) fn manual(g: &Grant) -> Vec<PathBuf> {
    let mut paths = g.manual.clone().unwrap_or_else(|| g.exclusions.clone());
    for p in &g.exclusions {
        if !g.children.iter().any(|d| &d.relative == p) && !paths.contains(p) {
            paths.push(p.clone())
        }
    }
    paths
}
fn effective_exclusions(manual: &[PathBuf], children: &[Delegation]) -> Vec<PathBuf> {
    let mut paths = manual.to_vec();
    for d in children {
        if !paths.contains(&d.relative) {
            paths.push(d.relative.clone())
        }
    }
    paths
}
fn validate(g: &Grant, d: &Delegation) -> Result<()> {
    if d.child_id.len() != 64
        || !d.child_id.bytes().all(|c| c.is_ascii_hexdigit())
        || d.relative.as_os_str().is_empty()
        || d.relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err("scope");
    }
    let rel = relative_key(&d.relative)?;
    for other in &g.exclusions {
        let p = relative_key(other)?;
        if rel.starts_with(&p) || p.starts_with(&rel) {
            return Err("nested_root");
        }
    }
    if Some(Scope::new(&g.path, &[])?.root_identity()?) != g.identity
        || Scope::new(&g.path.join(&d.relative), &[])?.root_identity()? != d.identity
    {
        return Err("root_changed");
    }
    Ok(())
}
impl Store {
    fn edit_split(&mut self, change: impl FnOnce(&mut Grant) -> Result<()>) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut grant = read_grant(&tx, &self.cipher)?;
        let previous = grant.exclusions.clone();
        grant.manual = Some(manual(&grant));
        change(&mut grant)?;
        grant.exclusions =
            effective_exclusions(grant.manual.as_deref().ok_or("integrity")?, &grant.children);
        let bytes = serde_json::to_vec(&grant).map_err(|_| "path")?;
        tx.execute(
            "UPDATE roots SET path=? WHERE id=1",
            [seal(&self.cipher, b"root", &bytes)?],
        )
        .map_err(storage)?;
        if grant.exclusions != previous {
            detail::invalidate(&tx, &self.cipher)?;
        }
        tx.commit().map_err(storage)
    }
    pub fn delegations(&self) -> Result<Vec<Delegation>> {
        let g = read_grant(&self.db, &self.cipher)?;
        if g.children
            .iter()
            .any(|d| !g.exclusions.contains(&d.relative))
        {
            return Err("integrity");
        }
        Ok(g.children)
    }
    pub fn prepare_split(&mut self, d: &Delegation) -> Result<()> {
        self.edit_split(|g| {
            validate(g, d)?;
            g.preparing = Some(d.clone());
            Ok(())
        })
    }
    pub fn abort_split(&mut self, d: &Delegation) -> Result<()> {
        self.edit_split(|g| {
            if g.preparing.as_ref() != Some(d) {
                return Err("stale");
            }
            g.preparing = None;
            Ok(())
        })
    }
    pub fn confirm_split(&mut self, d: &Delegation) -> Result<()> {
        self.edit_split(|g| {
            if g.preparing.as_ref() != Some(d) {
                return Err("stale");
            }
            validate(g, d)?;
            g.children.push(d.clone());
            g.preparing = None;
            Ok(())
        })
    }
    pub fn retire_split(&mut self, d: &Delegation, reinclude: bool) -> Result<()> {
        self.edit_split(|g| {
            if !g.children.contains(d) {
                return Err("stale");
            }
            if reinclude {
                if Scope::new(&g.path.join(&d.relative), &[])?.root_identity()? != d.identity {
                    return Err("root_changed");
                }
            } else {
                g.manual
                    .as_mut()
                    .ok_or("integrity")?
                    .push(d.relative.clone())
            }
            g.children.retain(|child| child != d);
            Ok(())
        })
    }
}
