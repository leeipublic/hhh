//! Direct declarations only. Never use strings from an untrusted scene for I/O.
//! Match exact names against a separate grant snapshot. No recursive traversal.
use super::{Result, Value, json};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs::File};
use unicode_normalization::UnicodeNormalization;

type Token = [u8; 32];
fn token(salt: &Token, name: &str) -> Token {
    Sha256::new()
        .chain_update(salt)
        .chain_update(name.as_bytes())
        .finalize()
        .into()
}

pub(crate) fn folded(path: &str) -> Option<String> {
    if path.is_empty()
        || path.contains(['\\', ':', '%', '#', '?', '"'])
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|p| p.is_empty() || p.ends_with(['.', ' ']))
    {
        return None;
    }
    Some(path.to_lowercase().nfc().collect())
}

#[derive(PartialEq, Eq)]
pub(crate) struct Index(std::collections::HashMap<String, u64>, u64);

impl Index {
    #[cfg(target_os = "macos")]
    pub(crate) fn new(
        names: impl Iterator<Item = (String, u64)>,
        source: &str,
        marker: u64,
    ) -> Option<Self> {
        let mut unique = std::collections::HashMap::new();
        for (name, ino) in names {
            if let Some(k) = folded(&name) {
                unique
                    .entry(k)
                    .and_modify(|n| *n = None)
                    .or_insert(Some((name, ino)));
            }
        }
        let mut names: std::collections::HashMap<_, _> = unique.into_values().flatten().collect();
        names.remove(source).map(|_| Self(names, marker))
    }

    pub(super) fn counts(&self, data: Declarations, total: u64) -> Result<Value> {
        if total > 10_000 || data.targets.len() as u64 != total.min(256) {
            return Err("invalid");
        }
        let allowed: HashSet<_> = self.0.keys().map(|name| token(&data.salt, name)).collect();
        let checked = data.targets.len();
        let resolved = data
            .targets
            .iter()
            .flatten()
            .filter(|t| allowed.contains(*t))
            .count();
        Ok(json!({"resolved":resolved,"unresolved":checked-resolved,"partial":total>256}))
    }
}

// Only sent over the private child pipe. The salt changes per request. No
// declaration, ID, token or target name may enter a UI report or the database.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Declarations {
    salt: Token,
    targets: Vec<Option<Token>>,
}

pub(super) fn declarations(file: &File) -> Result<Declarations> {
    let (_, paths) = crate::tscn::paths(file)?;
    let mut salt = [0; 32];
    getrandom::fill(&mut salt).map_err(|_| "unavailable")?;
    let mut ids = HashSet::new();
    let mut targets = Vec::new();
    for (id, path) in paths {
        if !ids.insert(id) {
            return Err("damaged");
        }
        targets.push(
            path.filter(|s| folded(s).is_some())
                .map(|s| token(&salt, &s)),
        );
    }
    Ok(Declarations { salt, targets })
}
