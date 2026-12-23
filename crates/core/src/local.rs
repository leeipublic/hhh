//! Local-only detail for opted-in "other" formats (.txt, .md, .png, .svg).
//! A basis holds counts and keyed, truncated digests: no text, pixels, names
//! or paths. Results never enter a 1.0 record, an export or a publication.
use crate::reader::details::experimental::Sample;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub(crate) type Result<T> = std::result::Result<T, &'static str>;
/// Input cap for every local format. Larger files keep their fingerprint only.
pub(crate) const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Local detail is best effort. A slow comparison reports a limit instead.
pub(crate) const LIMIT: Duration = Duration::from_secs(5);

/// One analysed version. `lists` hold keyed 64-bit digests and offsets.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Basis {
    pub sample: Option<Box<Sample>>,
    pub format: String,
    /// SHA-256 of the exact bytes, to pair a basis with a catalog entry.
    pub content: [u8; 32],
    pub values: BTreeMap<&'static str, i64>,
    pub lists: BTreeMap<&'static str, Vec<u64>>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample: Option<Box<Sample>>,
    format: String,
    content: [u8; 32],
    values: BTreeMap<String, i64>,
    lists: Vec<(String, u32)>,
}

/// Keys known to this build. Stored names outside this list are dropped,
/// so an older basis decodes into the same static names.
const NAMES: &[&str] = &[
    "characters",
    "lines",
    "paragraphs",
    "paragraph_unit",
    "endings",
    "bom",
    "headings",
    "sections",
    "code_blocks",
    "links",
    "dialect",
    "width",
    "height",
    "bit_depth",
    "color_type",
    "interlaced",
    "elements",
    "tokens",
    "starts",
    "ends",
    "paragraph",
    "section_head",
    "section_body",
    "rendered",
    "targets",
    "pixels",
    "color",
    "tiles",
    "kinds",
    "items",
    "external",
    "hidden",
    "geometry",
    "style",
    "transform",
    "svg",
    "g",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "text",
    "use",
    "defs",
    "image",
];
fn known(name: &str) -> Option<&'static str> {
    NAMES.iter().find(|n| **n == name).copied()
}

impl Basis {
    pub(crate) fn new(format: &str) -> Self {
        Self {
            format: format.into(),
            ..Default::default()
        }
    }
    pub(crate) fn set(&mut self, name: &'static str, value: impl TryInto<i64>) {
        debug_assert!(known(name).is_some());
        self.values
            .insert(name, value.try_into().unwrap_or(i64::MAX));
    }
    pub(crate) fn value(&self, name: &str) -> Option<i64> {
        self.values.get(name).copied()
    }
    pub(crate) fn list(&self, name: &str) -> &[u64] {
        self.lists.get(name).map_or(&[], Vec::as_slice)
    }
    /// JSON header followed by little-endian lists. Compact enough for one
    /// token per grapheme without a text encoding of every digest.
    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        let header = Header {
            sample: self.sample.clone(),
            format: self.format.clone(),
            content: self.content,
            values: self.values.iter().map(|(k, v)| ((*k).into(), *v)).collect(),
            lists: self
                .lists
                .iter()
                .map(|(k, v)| Ok(((*k).into(), u32::try_from(v.len()).map_err(|_| "limited")?)))
                .collect::<Result<_>>()?,
        };
        let head = serde_json::to_vec(&header).map_err(|_| "encode")?;
        let mut out = Vec::with_capacity(
            4 + head.len() + self.lists.values().map(|v| v.len() * 8).sum::<usize>(),
        );
        out.extend_from_slice(
            &u32::try_from(head.len())
                .map_err(|_| "limited")?
                .to_le_bytes(),
        );
        out.extend_from_slice(&head);
        for list in self.lists.values() {
            for v in list {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        Ok(out)
    }
    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        let (size, rest) = bytes.split_first_chunk::<4>()?;
        let (head, mut rest) = rest.split_at_checked(u32::from_le_bytes(*size) as usize)?;
        let header: Header = serde_json::from_slice(head).ok()?;
        let mut basis = Self {
            sample: header.sample,
            format: header.format,
            content: header.content,
            values: header
                .values
                .into_iter()
                .filter_map(|(k, v)| Some((known(&k)?, v)))
                .collect(),
            lists: BTreeMap::new(),
        };
        for (name, len) in header.lists {
            let (data, next) = rest.split_at_checked(len as usize * 8)?;
            rest = next;
            if let Some(name) = known(&name) {
                let values = data
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|b| u64::from_le_bytes(*b))
                    .collect();
                basis.lists.insert(name, values);
            }
        }
        rest.is_empty().then_some(basis)
    }
    /// Counts shown for a baseline. Never digests.
    pub(crate) fn metrics(&self) -> Value {
        self.sample
            .as_ref()
            .map_or_else(|| json!(self.values), |s| s.metrics())
    }
}

/// HMAC-SHA-256 under a per-project key, truncated to 64 bits. Each use
/// takes its own domain so equal bytes in different roles never match.
#[derive(Clone)]
pub(crate) struct Keyed(Hmac<Sha256>);
impl Keyed {
    pub(crate) fn new(key: &[u8; 32], domain: &[u8]) -> Self {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("fixed key");
        mac.update(b"hhh:local:format:1:");
        mac.update(domain);
        Self(mac)
    }
    pub(crate) fn digest(&self, parts: &[&[u8]]) -> u64 {
        let mut mac = self.0.clone();
        for part in parts {
            mac.update(&(part.len() as u64).to_le_bytes());
            mac.update(part);
        }
        let out = mac.finalize().into_bytes();
        u64::from_le_bytes(out[..8].try_into().expect("eight bytes"))
    }
    pub(crate) fn numbers(&self, values: &[u64]) -> u64 {
        let mut mac = self.0.clone();
        for v in values {
            mac.update(&v.to_le_bytes());
        }
        let out = mac.finalize().into_bytes();
        u64::from_le_bytes(out[..8].try_into().expect("eight bytes"))
    }
}

/// Analyse exact bytes already authorized and fingerprinted by the caller.
pub(crate) fn analyze(format: &str, bytes: &[u8], key: &[u8; 32]) -> Result<Basis> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err("limited");
    }
    let deadline = Instant::now() + LIMIT;
    let mut basis = match format {
        "txt" => crate::plain::read(bytes, false, key, deadline),
        "md" => crate::plain::read(bytes, true, key, deadline),
        "png" => crate::raster::png(bytes, key, deadline),
        "svg" => crate::svg::read(bytes, key, deadline),
        _ => Err("unsupported"),
    }?;
    basis.format = format.into();
    basis.content = Sha256::digest(bytes).into();
    Ok(basis)
}

/// Changes from `old` to `new`. Formats must match; the caller has already
/// paired `old` with the previous version of the same path.
pub(crate) fn compare(old: &Basis, new: &Basis) -> Value {
    if let (Some(a), Some(b)) = (&old.sample, &new.sample)
        && old.format == new.format
    {
        return json!(a.compare(b, &new.format));
    }
    let deadline = Instant::now() + LIMIT;
    let mut changes = match new.format.as_str() {
        _ if old.format != new.format => return json!({}),
        "txt" | "md" => crate::plain::compare(old, new, deadline),
        "png" => crate::raster::compare(old, new),
        "svg" => crate::svg::compare(old, new),
        _ => serde_json::Map::new(),
    };
    if old.content == new.content {
        changes.insert("identical".into(), json!(true));
    }
    Value::Object(changes)
}

/// Explicit diagnostic on two byte strings under a fresh random key. Nothing
/// is stored. Returns the same shape as a tracked comparison.
pub fn compare_bytes(format: &str, before: &[u8], after: &[u8]) -> Result<Value> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "unavailable")?;
    let old = analyze(format, before, &key)?;
    let new = analyze(format, after, &key)?;
    Ok(json!({"format":format,"metrics":new.metrics(),"changes":compare(&old, &new)}))
}

/// Counts for one file under a fresh random key. Nothing is stored.
pub fn inspect_bytes(format: &str, bytes: &[u8]) -> Result<Value> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "unavailable")?;
    let basis = analyze(format, bytes, &key)?;
    Ok(json!({"format":format,"metrics":basis.metrics()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_round_trips_and_rejects_trailing_or_short_data() {
        let mut b = Basis::new("txt");
        b.set("characters", 3);
        b.lists.insert("tokens", vec![1, 2, u64::MAX]);
        b.lists.insert("paragraph", vec![]);
        let bytes = b.encode().unwrap();
        assert_eq!(Basis::decode(&bytes), Some(b));
        assert!(Basis::decode(&bytes[..bytes.len() - 1]).is_none());
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(Basis::decode(&longer).is_none());
        assert!(Basis::decode(&[]).is_none());
    }

    #[test]
    fn keyed_digests_depend_on_key_domain_and_boundaries() {
        let a = Keyed::new(&[1; 32], b"p");
        assert_eq!(a.digest(&[b"ab"]), a.digest(&[b"ab"]));
        assert_ne!(a.digest(&[b"ab"]), a.digest(&[b"a", b"b"]));
        assert_ne!(
            a.digest(&[b"ab"]),
            Keyed::new(&[2; 32], b"p").digest(&[b"ab"])
        );
        assert_ne!(
            a.digest(&[b"ab"]),
            Keyed::new(&[1; 32], b"q").digest(&[b"ab"])
        );
    }
}
