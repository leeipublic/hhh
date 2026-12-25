//! Explicit file inspection. This is a local diagnostic, never a publication,
//! approved record or automatic lineage decision. No hints can grant access.
use crate::{
    probe::{Probe, probe},
    registry::format,
    scope::{Opened, Scope},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek},
    path::{Component, Path},
};

mod candidates;
mod creative;
pub(crate) mod experimental;
mod work;
pub use candidates::suggest;
mod geometry;
pub(crate) mod layers;
pub(crate) mod paragraphs;
pub(crate) mod sheets;
pub(crate) mod tiles;
pub(crate) use paragraphs::{Layout, alignment};
type Tag = [u8; 32];
fn tag(key: &Tag, domain: u8, value: &str) -> Tag {
    use hmac::{Hmac, KeyInit, Mac};
    use unicode_normalization::UnicodeNormalization;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("fixed key");
    mac.update(&[domain]);
    mac.update(value.nfc().collect::<String>().as_bytes());
    mac.finalize().into_bytes().into()
}
type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const MAX_INPUT: u64 = 128 * 1024 * 1024;

const BLEND_LIMIT: u64 = 2 << 30;
// Raw input is separate from decoded and retained data. The DWG library
// needs one contiguous slice, so give drawings a smaller ceiling.
pub(crate) fn input_limit(ext: &str) -> u64 {
    match ext {
        "blend" => BLEND_LIMIT,
        "clip" | "ai" => 2 << 30,
        "dwg" => 256 << 20,
        "prproj" => 512 << 20,
        _ => MAX_INPUT,
    }
}

#[derive(Default)]
struct Snapshot {
    project: Option<experimental::Sample>,
    scene: Option<crate::tscn::Declarations>,
    bold_runs: Option<u32>,
    layers: Option<Vec<layers::Item>>,
    placement: Option<music::Placement>,
    office: Option<sheets::Contents>,
    samples: Option<tiles::TileSet>,
    composite: Option<Composite>,
    paragraphs: Option<paragraphs::Paragraphs>,
    body_tokens: Option<crate::text::Tokens>,
    metrics: BTreeMap<&'static str, u64>,
    limits: BTreeSet<&'static str>,
}
impl Snapshot {
    fn count(&mut self, key: &'static str, value: u32) {
        self.metrics.insert(key, value.into());
    }
    fn limit(&mut self, reason: &'static str) {
        self.limits.insert(reason);
    }
}

pub(crate) fn fingerprint(file: &File) -> Result<([u8; 32], u64)> {
    fingerprint_bounded(file, MAX_INPUT)
}
fn fingerprint_bounded(mut file: &File, limit: u64) -> Result<(Tag, u64)> {
    if file.metadata().map_err(|_| BAD)?.len() > limit {
        return Err(LIMIT);
    }
    file.rewind().map_err(|_| BAD)?;
    let mut hash = Sha256::new();
    let mut input = file.take(limit + 1);
    let mut buf = [0; 65536];
    let mut n = 0;
    loop {
        let len = input.read(&mut buf).map_err(|_| BAD)?;
        if len == 0 {
            break;
        }
        hash.update(&buf[..len]);
        n += len as u64;
    }
    if n > limit {
        return Err(LIMIT);
    }
    Ok((hash.finalize().into(), n))
}

struct Input {
    handle: Opened,
    digest: ([u8; 32], u64),
    limit: u64,
}
impl Input {
    fn open(scope: &Scope, relative: &Path) -> Result<Self> {
        if relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("outside_scope");
        }
        let handle = scope.open(&scope.root().join(relative))?;
        let limit = input_limit(format(relative).ok_or("unsupported")?);
        let digest = fingerprint_bounded(&handle.file, limit)?;
        Ok(Self {
            handle,
            digest,
            limit,
        })
    }
    fn verify(&self, scope: &Scope) -> Result<()> {
        if fingerprint_bounded(&self.handle.file, self.limit)? != self.digest
            || !self
                .handle
                .unchanged(&scope.open(&scope.root().join(&self.handle.relative))?)
        {
            return Err("unstable");
        }
        Ok(())
    }
}

/// Paths are relative to the same explicit grant. The optional previous input
/// is chosen by the caller. This function does not infer chronological order.
/// Run in an isolated process with a deadline (as in the CLI).
pub fn inspect(scope: &Scope, current: &Path, previous: Option<&Path>) -> Result<Value> {
    if let Some(ext) = experimental::format(current) {
        return experimental::inspect(scope, ext, current, previous);
    }
    let ext = format(current).ok_or("unsupported")?;
    if previous.is_some_and(|p| format(p) != Some(ext)) {
        return Err("different_format");
    }
    if previous.is_none() {
        if current
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("outside_scope");
        }
        let path = scope.root().join(current);
        let opened = scope.open(&path)?;
        let report = inspect_file(&opened.file, ext)?;
        if !opened.unchanged(&scope.open(&path)?) {
            return Err("unstable");
        }
        return Ok(report);
    }
    let after = Input::open(scope, current)?;
    let before = previous.map(|p| Input::open(scope, p)).transpose()?;
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "unavailable")?;
    let mut now = read(&after.handle.file, ext, &key, before.is_some())?;
    let mut changes = BTreeMap::new();
    if let Some(old) = &before {
        let then = read(&old.handle.file, ext, &key, true)?;
        for (&field, &n) in &now.metrics {
            if field == "editor_seconds" {
                continue;
            }
            if let Some(&m) = then.metrics.get(field) {
                changes.insert(field, n as i64 - m as i64);
            }
        }
        if let (Some(a), Some(b)) = (&then.project, &now.project) {
            changes.extend(a.compare(b, ext));
        }
        if let (Some(a), Some(b)) = (&then.paragraphs, &now.paragraphs) {
            if let Some(found) = paragraphs::align(a, b) {
                if let Some((plus, minus)) = found.edit_counts(
                    a,
                    b,
                    then.body_tokens.as_deref(),
                    now.body_tokens.as_deref(),
                ) {
                    changes.insert("edit_characters_added", plus);
                    changes.insert("edit_characters_removed", minus);
                }
                changes.insert("paragraph_edits", found.edits as i64);
                changes.insert("paragraph_moves", found.moves as i64);
                changes.insert("paragraphs_added", found.added as i64);
                changes.insert("paragraphs_removed", found.removed as i64);
            } else {
                now.limit("paragraph_alignment_unavailable");
            }
        }
        if let (Some(a), Some(b)) = (then.bold_runs, now.bold_runs)
            && a != b
        {
            changes.insert("bold_runs_delta", i64::from(b) - i64::from(a));
        }
        if let (Some(a), Some(b)) = (&then.layers, &now.layers) {
            let mut facts = BTreeMap::new();
            layers::compare(a, b, &mut facts);
            if let Some(&n) = facts.get("layers_renamed") {
                changes.insert("layers_renamed", n);
            }
        }
        if let (Some(a), Some(b)) = (&then.samples, &now.samples) {
            if let (Some(x), Some(y)) = (&then.composite, &now.composite)
                && x.profile != y.profile
            {
                now.limit("sample_profile_changed");
            } else if let Some((area, _)) = tiles::upper_bound(a, b) {
                if let (Some(x), Some(y)) = (&then.composite, &now.composite)
                    && let Some((n, total)) = pixel_diff(x, y)
                {
                    changes.insert("changed_pixels", n as i64);
                    changes.insert("total_pixels", total as i64);
                }
                changes.insert("changed_sample_area_upper_bound", area as i64);
            } else {
                now.limit("sample_geometry_changed");
            }
        }
        if let (Some(a), Some(b)) = (&then.scene, &now.scene) {
            a.compare(b, &mut changes);
        }
        if let (Some(a), Some(b)) = (&then.placement, &now.placement) {
            a.compare(b, &mut changes);
        }
        if let (Some(a), Some(b)) = (&then.office, &now.office)
            && !sheets::compare(a, b, &mut changes)
        {
            now.limit("part_alignment_unavailable");
        }
        if !then.limits.is_empty() {
            now.limit("previous_limited");
        }
        old.verify(scope)?;
    }
    after.verify(scope)?;
    let mut report =
        json!({"format":ext,"bytes":after.digest.1,"metrics":now.metrics,"limits":now.limits});
    if let Some(old) = before {
        report["bytes_changed"] = json!(old.digest != after.digest);
        report["changes"] = json!(changes);
    }
    Ok(report)
}

fn read(file: &File, ext: &str, key: &[u8; 32], comparing: bool) -> Result<Snapshot> {
    let mut result = Snapshot::default();
    match probe(file, ext) {
        Probe::Damaged => return Err(BAD),
        Probe::Mismatch => return Err("mismatch"),
        Probe::Limited => return Err(LIMIT),
        Probe::Unconfirmed => result.limit("format_unconfirmed"),
        Probe::Matched => (),
    }
    match ext {
        "docx" | "hwpx" => paragraphs::read(file, ext, key, &mut result, comparing)?,
        "kra" | "psd" => {
            if ext == "kra" {
                let data = crate::kra::read_kra(file)?;
                result.layers = data.attributes;
                result.samples = data.tiles;
                if let Some(time) = data.editor_seconds {
                    result.count("editor_seconds", time);
                }
            } else {
                let data = crate::psd::read_psd(file)?;
                result.count("layers", data.layers);
                result.composite = composite(file);
                result.samples = result.composite.as_ref().and_then(Composite::tiles);
            }
            if let Some(samples) = &result.samples {
                let (width, height) = samples.dimensions();
                result.count("width", width);
                result.count("height", height);
                result.limit("encoded_samples_only");
            } else {
                result.limit("sample_comparison_unavailable");
            }
        }
        "ai" | "clip" | "prproj" | "blend" | "dwg" => {
            let directory = matches!(ext, "blend" | "dwg");
            match experimental::sample(file, ext, comparing) {
                Ok(mut data) if data.has_work() => {
                    data.protect(key);
                    result.metrics.clone_from(&data.counts);
                    result.project = Some(data);
                }
                Ok(data) if directory => result.metrics = data.counts,
                _ if directory => result.limit("directory_unavailable"),
                _ => {
                    result.limit(creative::container(file, ext).unwrap_or("container_unavailable"))
                }
            }
        }
        "pptx" | "xlsx" => sheets::read(file, ext, key, &mut result)?,
        "tscn" => {
            let counts = crate::tscn::diagnostic(file)?;
            result.count("nodes", counts.nodes);
            result.count("instances", counts.instances);
            result.count("external_declarations", counts.external);
            result.count("labels", counts.labels);
            result.count("nodes_2d", counts.nodes_2d);
            result.scene = Some(counts);
        }
        "rpp" => match music::read(file, key) {
            Ok((tracks, items, placement)) => {
                result.placement = placement;
                result.count("declared_tracks", tracks);
                result.count("declared_items", items);
            }
            Err(reason) => result.limit(reason),
        },
        _ => result.limit("version_only"),
    }
    Ok(result)
}
mod music;
mod shapes;

// Adobe PSD v1, three or four RGB planes of 8 or 16 bits. Row lengths include PackBits controls.
// Decode once, sharing row validation between tracking, inspection and scenes.
struct Composite {
    stride: usize,
    four_planes: bool,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    digest: Tag,
    profile: Tag,
}
impl Composite {
    fn tiles(&self) -> Option<tiles::TileSet> {
        if self.stride == 8 {
            return tiles::tiles16(
                self.width,
                self.height,
                if self.four_planes {
                    tiles::PSD_PLANES16
                } else {
                    4
                },
                self.pixels.chunks_exact(self.width * 8),
                super::cancelled,
            );
        }
        tiles::tiles(
            self.width,
            self.height,
            if self.four_planes {
                tiles::PSD_PLANES8
            } else {
                2
            },
            self.pixels.chunks_exact(self.width * 4),
            super::cancelled,
        )
    }
}
fn composite(mut file: &File) -> Option<Composite> {
    let end = file.metadata().ok()?.len();
    if end > MAX_INPUT {
        return None;
    }
    file.rewind().ok()?;
    let mut header = [0; 26];
    file.read_exact(&mut header).ok()?;
    let channels = usize::from(header[13]);
    if &header[..13] != b"8BPS\0\x01\0\0\0\0\0\0\0"
        || !matches!(channels, 3 | 4)
        || !matches!(header[22..], [0, 8 | 16, 0, 3])
    {
        return None;
    }
    let height = u32::from_be_bytes(header[14..18].try_into().ok()?) as usize;
    let width = u32::from_be_bytes(header[18..22].try_into().ok()?) as usize;
    let count = width.checked_mul(height)?;
    if count == 0 || count > 16 * 1024 * 1024 || width > 16384 || height > 16384 {
        return None;
    }
    let bytes = usize::from(header[23] / 8);
    if count * bytes > 16 * 1024 * 1024 {
        return None;
    }
    let stride = 4 * bytes;
    let mut profile = crate::psd::composite_profile(file)?;
    // Keep the old RGB8 cache comparable, but never compare a spot/alpha
    // plane or a changed precision to a differently encoded composite.
    if channels != 3 || bytes != 1 {
        profile = Sha256::new()
            .chain_update(profile)
            .chain_update([header[13], header[23]])
            .finalize()
            .into();
    }
    let mut method = [0; 2];
    file.read_exact(&mut method).ok()?;
    let rows = height * channels;
    let sizes = match u16::from_be_bytes(method) {
        0 => vec![width * bytes; rows],
        1 => {
            let mut table = vec![0; rows * 2];
            file.read_exact(&mut table).ok()?;
            table
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&len| usize::from(u16::from_be_bytes(len)))
                .collect()
        }
        _ => return None,
    };
    if sizes.contains(&0)
        || file.stream_position().ok()? + sizes.iter().sum::<usize>() as u64 != end
    {
        return None;
    }
    let mut reader = std::io::BufReader::new(file);
    let mut encoded = vec![0; *sizes.iter().max()?];
    let mut row = vec![0; width * bytes];
    let mut pixels = vec![255; count * stride];
    let mut hash = Sha256::new();
    for (index, n) in sizes.into_iter().enumerate() {
        if super::cancelled() {
            return None;
        }
        let chunk = &mut encoded[..n];
        reader.read_exact(chunk).ok()?;
        let data = if method[1] == 1 {
            crate::psd::unpack(chunk, &mut row)?;
            &row[..]
        } else {
            &chunk[..]
        };
        hash.update(data);
        let start = (index % height) * width * stride;
        let ch = (index / height) * bytes;
        for (p, sample) in pixels[start..start + width * stride]
            .chunks_exact_mut(stride)
            .zip(data.chunks_exact(bytes))
        {
            p[ch..ch + bytes].copy_from_slice(sample);
        }
    }
    Some(Composite {
        stride,
        four_planes: channels == 4,
        width,
        height,
        pixels,
        digest: hash.finalize().into(),
        profile,
    })
}
pub(super) fn track_rgb(file: &File, data: &mut crate::psd::Snapshot) {
    if let Some(image) = composite(file) {
        data.rgb = Some((image.width as u32, image.height as u32, image.digest));
        data.profile = Some(image.profile);
        data.tiles = image.tiles();
    }
}
pub(crate) fn rgb_pixels(file: &File) -> Option<(usize, usize, Vec<u8>)> {
    let image = composite(file)?;
    let mut pixels = if image.stride == 8 {
        image.pixels.into_iter().step_by(2).collect()
    } else {
        image.pixels
    };
    if image.four_planes && !crate::psd::read_psd(file).ok()?.merged_alpha {
        for p in pixels.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    }
    Some((image.width, image.height, pixels))
}
fn pixel_diff(a: &Composite, b: &Composite) -> Option<(usize, usize)> {
    if (a.width, a.height, a.profile) != (b.width, b.height, b.profile) {
        return None;
    }
    let mut changed = 0;
    for (p, q) in a
        .pixels
        .chunks_exact(a.width * a.stride)
        .zip(b.pixels.chunks_exact(b.width * b.stride))
    {
        if super::cancelled() {
            return None;
        }
        changed += p
            .chunks_exact(a.stride)
            .zip(q.chunks_exact(b.stride))
            .filter(|(x, y)| x != y)
            .count();
    }
    Some((changed, b.width * b.height))
}

/// The parent process must authorize the handle and recheck the path's identity.
/// A child can independently verify only the contents of its inherited handle.
pub(super) fn inspect_file(file: &File, ext: &str) -> Result<Value> {
    let initial = fingerprint_bounded(file, input_limit(ext))?;
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "unavailable")?;
    let now = read(file, ext, &key, false)?;
    if fingerprint_bounded(file, input_limit(ext))? != initial {
        return Err("unstable");
    }
    Ok(json!({"format":ext,"bytes":initial.1,"metrics":now.metrics,"limits":now.limits}))
}

/// Opt-in: the grant root must be the Godot project root. Enumerate approved
/// entries independently before reading the source. Never open a declared
/// target on the strength of a reference. No recursion or persisted edges.
pub fn references(scope: &Scope, current: &Path) -> Result<Value> {
    use super::asset_refs::folded;
    use std::collections::{HashMap, HashSet};
    if format(current) != Some("tscn") {
        return Err("unsupported");
    }
    let approved = scope.complete_files(10000)?;
    let mut index = HashMap::new();
    for path in &approved {
        if format(path) != Some("tscn") {
            continue;
        }
        let name = path
            .strip_prefix(scope.root())
            .map_err(|_| BAD)?
            .to_str()
            .ok_or(BAD)?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if let Some(k) = folded(&name) {
            index
                .entry(k)
                .and_modify(|x| *x = None)
                .or_insert(Some(name));
        }
    }
    let src = Input::open(scope, current)?;
    let (total, paths) = crate::tscn::paths(&src.handle.file)?;
    let mut ids = HashSet::new();
    let mut matched = 0u32;
    for (id, relative) in paths {
        if !ids.insert(id) {
            return Err(BAD);
        }
        if let Some(path) = relative
            && let Some(k) = folded(&path)
            && index
                .get(&k)
                .is_some_and(|name| name.as_ref() == Some(&path))
        {
            matched += 1;
        }
    }
    src.verify(scope)?;
    if approved != scope.complete_files(10000)? {
        return Err("unstable");
    }
    Ok(
        json!({"format":"tscn","matched_declarations":matched,"unresolved":total-matched,"partial":total>256}),
    )
}
