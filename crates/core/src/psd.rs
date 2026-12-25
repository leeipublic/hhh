//! PSD v1 layer records and user masks, on an already authorized handle.
//! https://www.adobe.com/devnet-apps/photoshop/fileformatashtml/
//! No pixels, layer names or arbitrary history text are retained. A raw RGB
//! composite equality digest is optional for the local tracking reader.
use quick_xml::{
    NsReader,
    events::Event,
    name::{Namespace, ResolveResult::Bound},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const MAX_ENTRIES: usize = 10_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) attributes: Option<Vec<crate::reader::details::layers::Item>>,
    pub layers: u32,
    #[serde(skip)]
    pub(crate) merged_alpha: bool,
    /// In source order. Only recognized action kinds, for local display.
    pub history: Vec<String>,
    masks: BTreeMap<u32, Mask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) profile: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rgb: Option<(u32, u32, [u8; 32])>,
    /// Local-only 64x64 regions of an RGB composite. Older caches have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tiles: Option<crate::reader::details::tiles::TileSet>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Mask {
    Absent,
    Raster([u8; 32]),
    Unknown,
}

pub fn mask_changed(before: &Snapshot, after: &Snapshot) -> Option<bool> {
    let mut complete = before.layers == after.layers
        && before.masks.len() == before.layers as usize
        && after.masks.len() == after.layers as usize;
    for (id, old) in &before.masks {
        match (old, after.masks.get(id)) {
            (Mask::Unknown, _) | (_, None) | (_, Some(Mask::Unknown)) => complete = false,
            (_, Some(new)) if old != new => return Some(true),
            _ => {}
        }
    }
    complete.then_some(false)
}

fn read<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes).map_err(|_| BAD)?;
    Ok(bytes)
}
fn word(input: &mut impl Read) -> Result<u16> {
    Ok(u16::from_be_bytes(read(input)?))
}
fn length(input: &mut impl Read) -> Result<u32> {
    Ok(u32::from_be_bytes(read(input)?))
}
fn block<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let size = length(data)? as usize;
    data.split_off(..size).ok_or(BAD)
}
fn bounded(input: &mut impl Read, n: usize, budget: &mut usize) -> Result<Vec<u8>> {
    *budget = budget.checked_sub(n).ok_or(LIMIT)?;
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes).map_err(|_| BAD)?;
    Ok(bytes)
}

pub fn read_psd(mut file: &File) -> Result<Snapshot> {
    let initial = file.stream_position().map_err(|_| BAD)?;
    let result = inspect(file);
    file.seek(SeekFrom::Start(initial)).map_err(|_| BAD)?;
    result
}

fn inspect(mut file: &File) -> Result<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let end = file.metadata().map_err(|_| BAD)?.len();
    file.rewind().map_err(|_| BAD)?;
    let mut input = BufReader::new(file);
    if read::<12>(&mut input)? != *b"8BPS\0\x01\0\0\0\0\0\0" {
        return Err(BAD);
    }
    let channels = word(&mut input)?;
    let height = length(&mut input)?;
    let width = length(&mut input)?;
    if !(1..=56).contains(&channels)
        || !(1..=30_000).contains(&height)
        || !(1..=30_000).contains(&width)
    {
        return Err(BAD);
    }
    let depth = word(&mut input)?;
    let mode = word(&mut input)?;
    if !(depth == 8 && matches!(mode,1..=4|7..=9)
        || depth == 16 && mode == 3 && matches!(channels, 3 | 4))
    {
        return Err("unsupported");
    }
    let color = length(&mut input)?;
    input.seek_relative(color.into()).map_err(|_| BAD)?;
    let resources = length(&mut input)? as usize;
    let history = if resources <= 4 * 1024 * 1024 {
        resource_history(&bounded(&mut input, resources, &mut (4 * 1024 * 1024))?)
            .unwrap_or_default()
    } else {
        input.seek_relative(resources as i64).map_err(|_| BAD)?;
        Vec::new()
    };
    let bundle = length(&mut input)?;
    let bundle_end = input.stream_position().map_err(|_| BAD)? + u64::from(bundle);
    if bundle_end + 2 > end {
        return Err(BAD);
    }
    if depth == 16 {
        let start = input.stream_position().map_err(|_| BAD)?;
        input.seek(SeekFrom::Start(bundle_end)).map_err(|_| BAD)?;
        match word(&mut input)? {
            0 if bundle_end
                + 2
                + 2 * u64::from(width) * u64::from(height) * u64::from(channels)
                == end => {}
            1 if bundle_end + 2 + 2 * u64::from(height) * u64::from(channels) < end => (),
            _ => return Err("unsupported"),
        }
        input.seek(SeekFrom::Start(start)).map_err(|_| BAD)?;
    }
    let mut result = Snapshot {
        attributes: Some(Vec::new()),
        profile: None,
        rgb: None,
        tiles: None,
        layers: 0,
        merged_alpha: false,
        history,
        masks: BTreeMap::new(),
    };
    if bundle == 0 {
        return Ok(result);
    }
    let info = if depth == 16 {
        deep_layers(&mut input, bundle_end)?
    } else {
        length(&mut input)?
    };
    let info_end = input.stream_position().map_err(|_| BAD)? + u64::from(info);
    if info_end > bundle_end {
        return Err(BAD);
    }
    if info == 0 {
        return Ok(result);
    }
    let signed = i16::from_be_bytes(read(&mut input)?);
    result.merged_alpha = signed < 0;
    let n = signed.unsigned_abs() as usize;
    if n > MAX_ENTRIES {
        return Err(LIMIT);
    }
    let mut layers = Vec::with_capacity(n);
    let mut tags = MAX_ENTRIES;
    let mut extra_budget = 32 * 1024 * 1024;
    for _ in 0..n {
        if Instant::now() >= deadline {
            return Err(LIMIT);
        }
        layers.push(layer(&mut input, &mut extra_budget, &mut tags)?);
    }
    // Channels follow *all* records. Skip ordinary image planes by offset,
    // even if they span gigabytes. Only decode bounded user-mask channels.
    let mut pos = input.stream_position().map_err(|_| BAD)?;
    let mut pixels = 40_000_000usize;
    let mut encoded = 80 * 1024 * 1024;
    let mut divider_ids = std::collections::BTreeSet::new();
    for layer in layers {
        if Instant::now() >= deadline {
            return Err(LIMIT);
        }
        let start = pos;
        pos += layer.bytes;
        if pos > info_end {
            return Err(BAD);
        }
        if layer.divider {
            if let Some(id) = layer.id {
                divider_ids.insert(id);
            }
            continue;
        }
        result.layers += 1;
        let Some(id) = layer.id else {
            result.attributes = None;
            continue;
        };
        if let Some(items) = &mut result.attributes {
            items.push(crate::reader::details::layers::Item::new(
                &id.to_be_bytes(),
                Some(&layer.origin),
                layer.visible,
                layer.opacity,
            ));
        }
        if let Some(previous) = result.masks.get_mut(&id) {
            *previous = Mask::Unknown;
            continue;
        }
        let mask = match (layer.ambiguous, layer.channel, layer.settings) {
            (false, None, None) => Mask::Absent,
            (false, Some((offset, len)), Some(settings)) if depth == 8 && len <= encoded => {
                input
                    .seek(SeekFrom::Start(start + offset))
                    .map_err(|_| BAD)?;
                let data = bounded(&mut input, len, &mut encoded)?;
                fingerprint(settings, &data, &mut pixels).map_or(Mask::Unknown, Mask::Raster)
            }
            _ => Mask::Unknown,
        };
        result.masks.insert(id, mask);
    }
    for id in divider_ids {
        if let Some(mask) = result.masks.get_mut(&id) {
            result.attributes = None;
            *mask = Mask::Unknown
        }
    }
    if !(pos..=pos + 3).contains(&info_end) {
        return Err(BAD);
    }
    Ok(result)
}

// RGB16 uses an additional layer-info block, after the ordinary layer
// data and the global mask. Never search opaque pixel data for a signature.
fn deep_layers(input: &mut (impl Read + Seek), end: u64) -> Result<u32> {
    for _ in 0..2 {
        let size = length(input)?;
        if input.seek_relative(i64::from(size)).is_err()
            || input.stream_position().map_err(|_| BAD)? > end
        {
            return Err(BAD);
        }
    }
    let mut found = None;
    for _ in 0..MAX_ENTRIES {
        let pos = input.stream_position().map_err(|_| BAD)?;
        if pos == end {
            if let Some((offset, size)) = found {
                input.seek(SeekFrom::Start(offset)).map_err(|_| BAD)?;
                return Ok(size);
            }
            return Err("unsupported");
        }
        if pos + 12 > end || read::<4>(input)? != *b"8BIM" {
            return Err(BAD);
        }
        let key = read::<4>(input)?;
        let size = length(input)?;
        if key == *b"Lr16" && found.replace((pos + 12, size)).is_some() {
            return Err(BAD);
        }
        let next = pos + 12 + u64::from(size).next_multiple_of(4);
        if next > end {
            return Err(BAD);
        }
        input.seek(SeekFrom::Start(next)).map_err(|_| BAD)?;
    }
    Err(LIMIT)
}

#[derive(Default)]
struct Layer {
    origin: [u8; 8],
    opacity: u8,
    visible: bool,
    id: Option<u32>,
    divider: bool,
    bytes: u64,
    channel: Option<(u64, usize)>,
    settings: Option<[u8; 18]>,
    ambiguous: bool,
}
fn layer(input: &mut impl Read, budget: &mut usize, tags: &mut usize) -> Result<Layer> {
    let mut layer = Layer {
        origin: read(input)?,
        ..Default::default()
    };
    read::<8>(input)?;
    let count = word(input)?;
    if count > 59 {
        return Err(LIMIT);
    }
    for _ in 0..count {
        let channel = i16::from_be_bytes(read(input)?);
        let len = length(input)?;
        match channel {
            -2 if layer.channel.is_none() => layer.channel = Some((layer.bytes, len as usize)),
            ..=-2 => layer.ambiguous = true,
            _ => {}
        }
        layer.bytes += u64::from(len);
    }
    if &read::<4>(input)? != b"8BIM" {
        return Err(BAD);
    }
    let style = read::<8>(input)?;
    layer.opacity = style[4];
    layer.visible = style[6] & 2 == 0;
    let n = length(input)?;
    let extra = bounded(input, n as usize, budget)?;
    let mut data = extra.as_slice();
    let mask = block(&mut data)?;
    if !mask.is_empty() {
        // The simple raster record has 18 meaningful bytes plus two padding
        // bytes. Real/vector and variable parameter layouts remain unknown.
        if mask.len() == 20 && matches!(mask[16], 0 | 255) && mask[17] & !7 == 0 {
            layer.settings = Some(mask[..18].try_into().map_err(|_| BAD)?);
        } else {
            layer.ambiguous = true;
        }
    }
    block(&mut data)?; // blending ranges
    let name = usize::from(*data.first().ok_or(BAD)?) + 1;
    data = data.get(name.next_multiple_of(4)..).ok_or(BAD)?;
    let mut section = false;
    while !data.is_empty() {
        if data.len() <= 3 && data.iter().all(|&b| b == 0) {
            break;
        }
        if !matches!(&read::<4>(&mut data)?, b"8BIM" | b"8B64") {
            return Err(BAD);
        }
        *tags = tags.checked_sub(1).ok_or(LIMIT)?;
        let key = read::<4>(&mut data)?;
        let mut value = block(&mut data)?;
        if value.len() % 2 == 1 {
            read::<1>(&mut data)?;
        }
        match &key {
            b"lyid" => {
                if layer.id.is_some() || value.len() != 4 {
                    return Err(BAD);
                }
                layer.id = Some(length(&mut value)?);
            }
            b"lsct" | b"lsdk" => {
                if section {
                    return Err(BAD);
                }
                section = true;
                layer.divider = match length(&mut value)? {
                    0..=2 => false,
                    3 => true,
                    _ => return Err("unsupported"),
                };
            }
            b"vmsk" | b"vsms" => layer.ambiguous = true,
            _ => {}
        }
    }
    layer.id = layer.id.filter(|&v| v != 0);
    Ok(layer)
}

fn fingerprint(settings: [u8; 18], mut bytes: &[u8], budget: &mut usize) -> Option<[u8; 32]> {
    let coord =
        |i: usize| i32::from_be_bytes(settings[i..i + 4].try_into().expect("fixed rectangle"));
    let height = usize::try_from(coord(8).checked_sub(coord(0))?).ok()?;
    let width = usize::try_from(coord(12).checked_sub(coord(4))?).ok()?;
    if height == 0 || width == 0 || height > 30_000 || width > 30_000 {
        return None;
    }
    let size = width * height;
    *budget = budget.checked_sub(size)?;
    let mut hash = Sha256::new();
    hash.update(settings);
    match word(&mut bytes).ok()? {
        0 if bytes.len() == size => hash.update(bytes),
        1 => {
            let counts = bytes.split_off(..height * 2)?;
            let mut row = vec![0; width];
            for len in counts.as_chunks::<2>().0 {
                let size = u16::from_be_bytes(*len) as usize;
                unpack(bytes.split_off(..size)?, &mut row)?;
                hash.update(&row);
            }
            if !bytes.is_empty() {
                return None;
            }
        }
        _ => return None,
    }
    Some(hash.finalize().into())
}

/// PackBits restarts at each row. Never accept a run crossing its boundary.
pub(crate) fn unpack(mut bytes: &[u8], mut row: &mut [u8]) -> Option<()> {
    while let Some(control) = bytes.split_off_first() {
        match *control {
            128 => {}
            n @ 0..=127 => {
                let count = usize::from(n) + 1;
                row.split_off_mut(..count)?
                    .copy_from_slice(bytes.split_off(..count)?);
            }
            n => row
                .split_off_mut(..257 - usize::from(n))?
                .fill(*bytes.split_off_first()?),
        }
    }
    row.is_empty().then_some(())
}

// Image resource 1060 is XMP. Reject duplicate XMP packets, untrusted
// natural language history and embedded histories of other resources.
fn resource_history(bytes: &[u8]) -> Option<Vec<String>> {
    let mut xmp = None;
    resources(bytes, |kind, field| {
        if kind == 1060 && xmp.replace(field).is_some() {
            return None;
        }
        Some(())
    })?;
    history(xmp?)
}

// Called immediately after the validated RGB header. Ignore unrelated
// metadata and decline comparison when the merged image is a placeholder.
pub(crate) fn composite_profile(mut file: &File) -> Option<[u8; 32]> {
    if length(&mut file).ok()? != 0 {
        return None;
    }
    let n = length(&mut file).ok()? as usize;
    let bytes = bounded(&mut file, n, &mut (4 * 1024 * 1024)).ok()?;
    let mut profile = None;
    let mut untagged = None;
    let mut version = None;
    resources(&bytes, |kind, field| {
        match kind {
            1039 if field.is_empty() || profile.replace(field).is_some() => return None,
            1041 if !matches!(field, [0] | [1]) || untagged.replace(field[0]).is_some() => {
                return None;
            }
            1057 if field.get(4) != Some(&1) || version.replace(()).is_some() => return None,
            _ => (),
        }
        Some(())
    })?;
    let bundle = length(&mut file).ok()?;
    file.seek_relative(bundle.into()).ok()?;
    let mut h = Sha256::new();
    h.update([untagged.unwrap_or(0)]);
    h.update(profile.unwrap_or_default());
    Some(h.finalize().into())
}

fn resources<'a>(
    mut bytes: &'a [u8],
    mut visit: impl FnMut(u16, &'a [u8]) -> Option<()>,
) -> Option<()> {
    for _ in 0..MAX_ENTRIES {
        if bytes.is_empty() {
            return Some(());
        }
        if &read::<4>(&mut bytes).ok()? != b"8BIM" {
            return None;
        }
        let kind = word(&mut bytes).ok()?;
        let name = usize::from(*bytes.first()?) + 1;
        bytes = bytes.get(name.next_multiple_of(2)..)?;
        let field = block(&mut bytes).ok()?;
        if field.len() % 2 == 1 {
            bytes.split_off_first()?;
        }
        visit(kind, field)?;
    }
    None
}

// https://developer.adobe.com/xmp/docs/xmp-namespaces/xmp-data-types/resource-event/
fn history(data: &[u8]) -> Option<Vec<String>> {
    const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    const EVENT: &str = "http://ns.adobe.com/xap/1.0/sType/ResourceEvent#";
    const MM: &str = "http://ns.adobe.com/xap/1.0/mm/";
    let mut xml = NsReader::from_reader(data);
    xml.config_mut().expand_empty_elements = true;
    let mut stack = Vec::new();
    let mut events = Vec::new();
    let mut seen = false;
    for _ in 0..MAX_ENTRIES {
        match xml.read_event().ok()? {
            Event::Start(e) => {
                if stack.len() >= 64 || e.len() > 16 * 1024 {
                    return None;
                }
                let ns = xml.resolver();
                let (uri, local) = ns.resolve_element(e.name());
                let role = match (uri, local.as_ref()) {
                    (Bound(Namespace("adobe:ns:meta/")), "xmpmeta") => "xmp",
                    (Bound(Namespace(RDF)), "RDF") => "rdf",
                    (Bound(Namespace(RDF)), "Description") => "item",
                    (Bound(Namespace(MM)), "History") => "history",
                    (Bound(Namespace(RDF)), "Seq") => "seq",
                    (Bound(Namespace(RDF)), "li") => "event",
                    _ => "other",
                };
                stack.push(role);
                let path = stack.strip_prefix(&["xmp"]).unwrap_or(&stack);
                if path == ["rdf", "item", "history", "seq"] {
                    if seen {
                        return None;
                    }
                    seen = true;
                }
                if path != ["rdf", "item", "history", "seq", "event"] {
                    continue;
                }
                let mut action = None;
                let mut dated = false;
                for attr in e.attributes() {
                    let attr = attr.ok()?;
                    let (uri, key) = ns.resolve_attribute(attr.key);
                    if uri != Bound(Namespace(EVENT)) {
                        continue;
                    }
                    match key.as_ref() {
                        "action" => action = Some(attr.value.into_owned()),
                        "when" => dated = !attr.value.is_empty(),
                        _ => {}
                    }
                }
                if dated
                    && let Some(kind) = action
                    && matches!(
                        kind.as_str(),
                        "created"
                            | "saved"
                            | "edited"
                            | "converted"
                            | "copied"
                            | "cropped"
                            | "filtered"
                            | "formatted"
                            | "resized"
                    )
                {
                    events.push(kind);
                }
            }
            Event::End(_) => {
                stack.pop()?;
            }
            Event::DocType(_) => return None,
            Event::Eof => return stack.is_empty().then_some(events),
            _ => {}
        }
    }
    None
}
