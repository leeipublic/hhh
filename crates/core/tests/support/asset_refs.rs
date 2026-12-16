//! Isolated Godot fixture grammar. Only the approved in-memory index can
//! supply a target ID. No filesystem or network access; no stored paths in edges.
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub struct Index<'a> {
    approved: HashMap<u64, &'a str>,
    unique: HashMap<String, Option<u64>>,
    grant: Arc<()>,
}

pub struct References {
    source: u64,
    pub source_version: u64,
    targets: Vec<u64>,
    pub unresolved: usize,
    pub partial: bool,
    grant: Arc<()>,
}
impl References {
    pub fn targets(&self, current: &Index) -> Option<&[u64]> {
        Arc::ptr_eq(&self.grant, &current.grant).then_some(&self.targets)
    }
}

fn key(path: &str) -> Option<String> {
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

impl<'a> Index<'a> {
    // Provided exclusively by the synthetic scope owner; no declaration can grant access.
    pub fn allow(&mut self, path: &'a str, id: u64) {
        let folded = key(path).unwrap();
        assert!(self.approved.insert(id, path).is_none());
        self.unique
            .entry(folded)
            .and_modify(|id| *id = None)
            .or_insert(Some(id));
        self.grant = Arc::new(());
    }

    pub fn revoke(&mut self, id: u64) {
        if let Some(path) = self.approved.remove(&id) {
            // Keep ambiguous names unresolved until the next full enumeration.
            self.unique.insert(key(path).unwrap(), None);
            self.grant = Arc::new(());
        }
    }
    pub fn resolve(&self, source: u64, source_version: u64, text: &str) -> Option<References> {
        self.approved.get(&source)?;
        if text.len() > 1024 * 1024 {
            return None;
        }
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with(';'));
        if lines.next()? != "[gd_scene format=3]" {
            return None;
        }
        let mut result = References {
            source,
            source_version,
            targets: Vec::new(),
            unresolved: 0,
            partial: false,
            grant: self.grant.clone(),
        };
        let mut ids = HashSet::new();
        let mut seen = HashSet::new();
        for line in lines {
            if line.len() > 65536 {
                return None;
            }
            // Scan only the declaration preamble. Ignore property strings,
            // subtrees and scripts entirely.
            if line.starts_with("[node ") && line.ends_with(']') {
                return Some(result);
            }
            if ids.len() == 256 {
                result.partial = true;
                return Some(result);
            }
            let mut input = line
                .strip_prefix("[ext_resource ")?
                .strip_suffix(']')?
                .trim();
            let mut path = None;
            let mut id = None;
            let mut kind = None;
            while !input.is_empty() {
                let (field, rest) = input.split_once("=\"")?;
                let (value, tail) = rest.split_once('"')?;
                if value.is_empty()
                    || value.contains('\\')
                    || (!tail.is_empty() && !tail.starts_with(char::is_whitespace))
                {
                    return None;
                }
                match field {
                    "path" if path.is_none() => path = Some(value),
                    "id" if id.is_none() => id = Some(value),
                    "type" if kind.is_none() => kind = Some(value),
                    _ => return None,
                }
                input = tail.trim_start();
            }
            if !ids.insert(id?) || kind? != "PackedScene" {
                return None;
            }
            let target = path?.strip_prefix("res://").and_then(|relative| {
                let id = (*self.unique.get(&key(relative)?)?)?;
                (self.approved.get(&id) == Some(&relative)).then_some(id)
            });
            match target {
                Some(id) if seen.insert(id) => result.targets.push(id),
                Some(_) => (),
                None => result.unresolved += 1,
            }
        }
        None
    }
}

// Count only other logical IDs; never infer which historical version was read.
pub fn reachable(index: &Index, start: u64, graph: &[References]) -> Option<usize> {
    index.approved.get(&start)?;
    let mut links = HashMap::new();
    let mut budget = 4096usize;
    for item in graph {
        let targets = item.targets(index)?;
        budget = budget.checked_sub(1 + targets.len())?;
        if item.partial || links.insert(item.source, targets).is_some() {
            return None;
        }
    }
    let mut seen = HashSet::new();
    let mut stack = vec![(start, 0)];
    while let Some((id, depth)) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if depth > 32 {
            return None;
        }
        if let Some(targets) = links.get(&id) {
            stack.extend(targets.iter().map(|&target| (target, depth + 1)));
        }
    }
    Some(seen.len() - 1)
}
