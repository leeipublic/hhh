//! Explicit inspection and private, opted-in comparisons. No public observation.
use super::{
    BAD, BTreeMap, Component, File, LIMIT, Path, Result, Scope, Tag, Value, fingerprint, json, tag,
};
mod aseprite;
mod drawings;
mod godot;
mod hwp;
mod pages;
pub(super) fn format(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    [
        "cmc", "ase", "aseprite", "sketch", "ora", "hwp", "gd", "tres",
    ]
    .into_iter()
    .find(|candidate| ext.eq_ignore_ascii_case(candidate))
}
#[derive(Default, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sample {
    #[serde(deserialize_with = "measurements")]
    counts: BTreeMap<&'static str, u64>,
    paragraphs: Option<super::paragraphs::Paragraphs>,
    drawing: Option<drawings::Drawing>,
    source: Option<godot::Source>,
    pages: Option<Vec<(i64, Tag)>>,
}
fn read(file: &File, ext: &str, key: &Tag) -> Result<Sample> {
    let mut sample = Sample::default();
    match ext {
        "ase" | "aseprite" => aseprite::read(file, &mut sample)?,
        "ora" | "sketch" => drawings::read(file, ext, key, &mut sample)?,
        "hwp" => hwp::read(file, key, &mut sample)?,
        "gd" | "tres" => godot::read(file, ext, key, &mut sample)?,
        "cmc" => pages::read(file, key, &mut sample)?,
        _ => return Err("unsupported"),
    }
    Ok(sample)
}
pub(super) fn inspect(
    scope: &Scope,
    ext: &str,
    current: &Path,
    previous: Option<&Path>,
) -> Result<Value> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "unavailable")?;
    let open = |p: &Path| {
        if p.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err("outside_scope");
        }
        if matches!(ext, "gd" | "tres")
            && p.components().any(|c| {
                [".godot", "addons", ".import"]
                    .iter()
                    .any(|v| c.as_os_str().eq_ignore_ascii_case(v))
            })
        {
            return Err("outside_scope");
        }
        if format(p) != Some(ext) {
            return Err("different_format");
        }
        scope.open_other(&scope.root().join(p))
    };
    let load = |p: &Path| -> Result<_> {
        let input = open(p)?;
        let stamp = fingerprint(&input.file)?;
        let sample = read(&input.file, ext, &key)?;
        Ok((input, stamp, sample))
    };
    let (handle, digest, now) = load(current)?;
    let mut report = json!({"format":ext,"experimental":true,"bytes":digest.1,"metrics":now.counts,"limits":["native_validation_pending"]});
    if ext == "hwp" {
        report["notice"] = json!(hwp::NOTICE);
    }
    if let Some(p) = previous {
        let (before, old, then) = load(p)?;
        let changes = then.compare(&now, ext);
        report["changes"] = json!(changes);
        report["bytes_changed"] = json!(old != digest);
        if old != fingerprint(&before.file)? || !before.unchanged(&open(p)?) {
            return Err("unstable");
        }
    }
    if digest != fingerprint(&handle.file)? || !handle.unchanged(&open(current)?) {
        return Err("unstable");
    }
    Ok(report)
}

// Map keys are binary tags. Do not convert them into names or paths.
mod pairs {
    use super::{BTreeMap, Tag};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<T: Serialize, S: Serializer>(
        m: &BTreeMap<Tag, T>,
        s: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        m.iter().collect::<Vec<_>>().serialize(s)
    }
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<BTreeMap<Tag, T>, D::Error> {
        let entries = Vec::<(Tag, T)>::deserialize(d)?;
        let n = entries.len();
        let map: BTreeMap<_, _> = entries.into_iter().collect();
        if map.len() != n {
            return Err(serde::de::Error::custom("duplicate key"));
        }
        Ok(map)
    }
}

fn measurements<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<&'static str, u64>, D::Error> {
    use serde::Deserialize;
    const NAMES: &[&str] = &[
        "frames",
        "playback_ms",
        "layers",
        "image_cels",
        "linked_cels",
        "tags",
        "palette_entries",
        "groups",
        "objects",
        "pages",
        "characters",
        "sections",
        "functions",
        "resources",
        "properties",
        "page_links",
    ];
    BTreeMap::<String, u64>::deserialize(d)?
        .into_iter()
        .map(|(k, v)| {
            NAMES
                .iter()
                .copied()
                .find(|n| *n == k && v <= i64::MAX as u64)
                .map(|n| (n, v))
                .ok_or_else(|| serde::de::Error::custom("invalid metric"))
        })
        .collect()
}

impl Sample {
    pub(crate) fn protect(&mut self, key: &Tag) {
        use hmac::{Hmac, KeyInit, Mac};
        let mut prefix = Hmac::<sha2::Sha256>::new_from_slice(key).expect("fixed key");
        prefix.update(b"hhh:optional:1");
        let protect = |raw: Tag| -> Tag {
            let mut mac = prefix.clone();
            mac.update(&raw);
            mac.finalize().into_bytes().into()
        };
        if let Some(a) = &mut self.drawing {
            a.protect(protect)
        }
        if let Some(a) = &mut self.source {
            a.protect(protect)
        }
        if let Some(a) = &mut self.paragraphs {
            for (id, tags) in &mut a.0 {
                *id = protect(*id);
                for t in tags {
                    *t = protect(*t)
                }
            }
        }
        if let Some(a) = &mut self.pages {
            for (id, t) in a {
                let mut raw = [0; 32];
                raw[..8].copy_from_slice(&id.to_le_bytes());
                *id = i64::from_le_bytes(protect(raw)[..8].try_into().unwrap());
                *t = protect(*t)
            }
        }
    }
    pub(crate) fn metrics(&self) -> Value {
        json!(self.counts)
    }
    pub(crate) fn compare(&self, new: &Self, ext: &str) -> BTreeMap<&'static str, i64> {
        let mut changes = BTreeMap::new();
        for (&field, &n) in &new.counts {
            if let Some(&m) = self.counts.get(field) {
                changes.insert(field, n as i64 - m as i64);
            }
        }
        if let (Some(a), Some(b)) = (&self.source, &new.source) {
            a.compare(b, ext, &mut changes);
        }
        if let (Some(a), Some(b)) = (&self.pages, &new.pages)
            && a.iter().copied().collect::<BTreeMap<_, _>>()
                == b.iter().copied().collect::<BTreeMap<_, _>>()
        {
            changes.insert("page_moves", super::alignment(a, b).moves as i64);
        }
        if let (Some(a), Some(b)) = (&self.drawing, &new.drawing) {
            a.compare(b, &mut changes);
        }
        if let (Some(a), Some(b)) = (&self.paragraphs, &new.paragraphs)
            && let Some(delta) = super::paragraphs::align(a, b)
        {
            changes.insert("paragraph_moves", delta.moves as i64);
            changes.insert("paragraph_edits", delta.edits as i64);
        }

        changes
    }
}

pub(crate) fn capture(file: &File, ext: &str) -> Result<Sample> {
    if file.metadata().map_err(|_| BAD)?.len() > super::MAX_INPUT {
        return Err(LIMIT);
    }
    read(file, ext, &[0; 32])
}
