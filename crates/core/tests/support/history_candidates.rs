//! Isolated evidence experiment for manually grouped synthetic documents.
//! No names, paths, clocks or DB handles reach this index.
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;
type Features = HashSet<[u8; 32]>;

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub struct Group {
    pub owner: u32,
    pub grant: u32,
    pub epoch: u32,
    pub work: u32,
    pub format: &'static str,
}

#[derive(Clone)]
pub struct Version {
    pub group: Group,
    pub id: u64,
    pub ordinal: u32,
    pub day: u32,
    pub features: Features,
}

pub fn features(project_key: &[u8; 32], body: &str) -> Option<Features> {
    if body.len() > 65536 {
        return None;
    }
    let mut tokens = HashSet::new();
    let mut base = Hmac::<Sha256>::new_from_slice(project_key).ok()?;
    base.update(b"hhh/qa/words/v1");
    for (i, word) in body.unicode_words().enumerate() {
        if i >= 1024 {
            return None;
        }
        let mut mac = base.clone();
        mac.update(word.nfc().collect::<String>().as_bytes());
        tokens.insert(mac.finalize().into_bytes().into());
    }
    Some(tokens)
}

// Retain at most one item per declared version. A collision invalidates
// the slot, independent of enumeration order. No pairwise search.
pub struct Index<'a>(HashMap<(Group, u32), Option<&'a Version>>);
impl<'a> Index<'a> {
    pub fn new(rows: &'a [Version]) -> Self {
        let mut index = HashMap::new();
        for row in rows {
            index
                .entry((row.group, row.ordinal))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(row));
        }
        Self(index)
    }
    pub fn suggest(&self, current: &Version) -> Option<u64> {
        let get = |n| self.0.get(&(current.group, n)).copied().flatten();
        if current.ordinal < 2 || !std::ptr::eq(get(current.ordinal)?, current) {
            return None;
        }
        let earlier = get(current.ordinal - 1)?;
        if earlier.id == current.id || earlier.day == 0 || earlier.day >= current.day {
            return None;
        }
        // A contradicted date on the predecessor also disqualifies it.
        if get(current.ordinal - 2).is_some_and(|v| v.day >= earlier.day) {
            return None;
        }
        let overlap = earlier.features.intersection(&current.features).count();
        let union = earlier.features.len() + current.features.len() - overlap;
        // Synthetic threshold only. Exact repeated templates are uninformative.
        (overlap >= 4 && overlap < union && overlap * 10 >= union * 7).then_some(earlier.id)
    }
}
