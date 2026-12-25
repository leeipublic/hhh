//! Explicit inspection and private, opted-in comparisons. No public observation.
use super::{
    BAD, BTreeMap, Component, File, LIMIT, Path, Result, Scope, Tag, Value, fingerprint, json, tag,
};
mod aseprite;
mod drawings;
mod godot;
mod hwp;
pub(super) mod pages;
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
    pub(super) counts: BTreeMap<&'static str, u64>,
    paragraphs: Option<super::paragraphs::Paragraphs>,
    drawing: Option<drawings::Drawing>,
    source: Option<godot::Source>,
    pages: Option<Vec<(i64, Tag)>>,
    #[serde(default)]
    placement: Option<super::music::Placement>,
    #[serde(default)]
    parts: Vec<Tag>,
    #[serde(default, skip_serializing_if = "super::work::Work::is_empty")]
    work: super::work::Work,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    points: Vec<super::work::blender::Points>,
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
pub(super) mod pairs {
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
        "declared_tracks",
        "declared_items",
        "vertices",
        "edges",
        "faces",
        "mesh_blocks",
        "object_blocks",
        "cad_texts",
        "cad_inserts",
        "cad_arcs",
        "cad_circles",
        "cad_lines",
        "cad_points",
        "cad_mtexts",
        "cad_polylines",
        "nonempty_sections",
        "layer_rows",
        "external_chunks",
        "ai_layers",
        "ai_subpaths",
        "painted_paths",
        "line_segments",
        "curve_segments",
        "text_runs",
        "fills",
        "strokes",
        "pdf_streams",
        "sequence_elements",
        "video_elements",
        "audio_elements",
        "video_duration_ms",
        "audio_duration_ms",
        "timeline_video",
        "timeline_audio",
        "timeline_video_tracks",
        "timeline_audio_tracks",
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
    pub(super) fn has_work(&self) -> bool {
        self.counts.keys().any(|name| {
            matches!(
                *name,
                "layers"
                    | "timeline_video"
                    | "vertices"
                    | "cad_lines"
                    | "painted_paths"
                    | "ai_layers"
            )
        })
    }
    pub(crate) fn protect(&mut self, key: &Tag) {
        use hmac::{Hmac, KeyInit, Mac};
        let mut prefix = Hmac::<sha2::Sha256>::new_from_slice(key).expect("fixed key");
        prefix.update(b"hhh:optional:1");
        let protect = |raw: Tag| -> Tag {
            let mut mac = prefix.clone();
            mac.update(&raw);
            mac.finalize().into_bytes().into()
        };
        self.work.protect(protect);
        for p in &mut self.points {
            p.protect(protect);
        }
        for part in &mut self.parts {
            *part = protect(*part)
        }
        if let Some(layout) = &mut self.placement {
            layout.protect(protect)
        }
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
    pub(crate) fn totals(&self) -> impl Iterator<Item = (&'static str, i64)> + '_ {
        self.counts.iter().map(|(&k, &n)| (k, n as i64))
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
        if let (Some(a), Some(b)) = (&self.placement, &new.placement) {
            a.compare(b, &mut changes);
        }
        self.work.compare(&new.work, &mut changes);
        super::work::blender::compare(&self.points, &new.points, &mut changes);
        if !self.parts.is_empty() && !new.parts.is_empty() {
            let changed = i64::from(self.parts != new.parts);
            match ext {
                "ase" | "aseprite" => {
                    changes.insert("cel_pixels_changed", changed);
                }
                "dwg" => {
                    changes.insert(
                        "sections_changed",
                        self.parts
                            .iter()
                            .zip(&new.parts)
                            .filter(|(a, b)| a != b)
                            .count() as i64,
                    );
                }
                "clip" => {
                    changes.insert("external_data_changed", changed);
                }
                "blend" => {
                    changes.insert("block_data_changed", changed);
                }
                "ai" => {
                    changes.insert("stream_data_changed", changed);
                }
                "prproj" => {
                    changes.insert("project_xml_changed", changed);
                }
                _ => (),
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
    sample(file, ext, true)
}
pub(super) fn sample(file: &File, ext: &str, comparing: bool) -> Result<Sample> {
    if file.metadata().map_err(|_| BAD)?.len() > super::input_limit(ext) {
        return Err(LIMIT);
    }
    if !crate::registry::version_only(ext) {
        return read(file, ext, &[0; 32]);
    }
    let mut s = Sample::default();
    match ext {
        "rpp" => {
            let (tracks, items, layout) = super::music::read(file, &[0; 32])?;
            s.counts.insert("declared_tracks", tracks.into());
            s.counts.insert("declared_items", items.into());
            s.placement = layout;
        }
        "dwg" if super::work::cad::modern(file).ok_or(BAD)? => {
            super::work::cad::read_modern(file)
                .ok_or("unsupported")?
                .apply(&mut s.counts, &mut s.work);
        }
        "dwg" => {
            let mut snap = super::Snapshot::default();
            super::geometry::observe(file, &mut snap, &mut s.parts).ok_or("unsupported")?;
            s.counts = snap.metrics;
            if let Some(measurements) = super::work::cad::read(file) {
                measurements.apply(&mut s.counts, &mut s.work);
            }
        }
        "blend" => {
            super::work::blender::read(file, &mut s.parts, comparing.then_some(&mut s.points))
                .ok_or("unsupported")?
                .apply(&mut s.counts, &mut s.work)
        }
        _ => super::creative::observe(
            file,
            ext,
            &mut s.counts,
            &mut s.parts,
            &mut s.work,
            comparing,
        )
        .ok_or("unsupported")?,
    }
    Ok(s)
}

#[test]
fn legacy_sample_round_trips_without_project_fields() {
    let previous = json!({
        "counts": {"frames": 2}, "paragraphs": null, "drawing": null, "source": null,
        "pages": null, "placement": null, "parts": []
    });
    let sample: Sample = serde_json::from_value(previous.clone()).unwrap();
    assert_eq!(json!(sample), previous);
}
