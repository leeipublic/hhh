//! Local Krita archive reader. Only documentinfo.xml and mergedimage.png
//! supply measurements. The main document and MIME declaration are validated. Layer content, author fields and thumbnails are not saved.
//! https://docs.krita.org/en/general_concepts/file_formats/file_kra.html
use png::{BitDepth, ColorType, Decoder, Limits, Transformations};
use quick_xml::{
    NsReader,
    events::Event,
    name::{
        Namespace,
        ResolveResult::{Bound, Unbound},
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufReader, Cursor, Read, Seek, SeekFrom},
    time::{Duration, Instant},
};
use zip::unstable::read::ZipIterable;

const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const MIB: usize = 1024 * 1024;
const MAX_INFO: usize = 2 * MIB;
const MAX_PNG: usize = 128 * MIB;
const MAX_PIXELS: u64 = 40_000_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    /// Value in this save, never an interval or a sum over saves.
    pub editor_seconds: Option<u32>,
    /// Local comparison cache only. The digest does not identify a file.
    pub composite: Option<[u8; 32]>,
}

pub fn read_kra(mut file: &File) -> Result<Snapshot, &'static str> {
    let original = file.stream_position().map_err(|_| BAD)?;
    let result = inspect(file, |_, _, _, _| {});
    file.seek(SeekFrom::Start(original)).map_err(|_| BAD)?;
    result
}

pub(crate) fn inspect(
    mut file: &File,
    mut samples: impl FnMut(u32, u32, usize, &[u8]),
) -> Result<Snapshot, &'static str> {
    let deadline = Instant::now() + Duration::from_secs(30);
    file.rewind().map_err(|_| BAD)?;
    let mut archive = ZipIterable::try_new(BufReader::new(file), Default::default())
        .map_err(|_| BAD)?
        .enforce_header_consistency(true);
    if archive.len() > 10_000 {
        return Err(LIMIT);
    }
    let mut mime = None;
    let (mut main, mut info, mut picture) = (None, None, None);
    let mut name_bytes = 8 * MIB;
    for item in archive.files().map_err(|_| BAD)? {
        if Instant::now() >= deadline {
            return Err(LIMIT);
        }
        let entry = item.map_err(|_| BAD)?;
        let path = entry.name_raw();
        name_bytes = name_bytes.checked_sub(path.len()).ok_or(LIMIT)?;
        if path.starts_with(b"/")
            || path.get(1) == Some(&b':')
            || path.contains(&b'\\')
            || path.contains(&0)
            || path.split(|&b| b == b'/').any(|p| p == b"..")
        {
            return Err(BAD);
        }
        let slot = match path {
            b"mimetype" => &mut mime,
            b"maindoc.xml" => &mut main,
            b"documentinfo.xml" => &mut info,
            b"mergedimage.png" => &mut picture,
            _ => continue,
        };
        if slot.is_some() || !entry.is_file() {
            return Err(BAD);
        }
        *slot = Some(entry);
    }
    let main = main.ok_or("unsupported")?;
    if main.encrypted() {
        return Err("encrypted");
    }
    let mut source = BufReader::new(file);
    if let Some(entry) = mime {
        if entry.size() > 64 || entry.compressed_size() > 1024 {
            return Err(BAD);
        }
        let mut bytes = Vec::new();
        entry
            .with_reader(&mut source, Default::default())
            .map_err(|_| BAD)?
            .take(65)
            .read_to_end(&mut bytes)
            .map_err(|_| BAD)?;
        if bytes.trim_ascii() != b"application/x-krita" {
            return Err("unsupported");
        }
    }
    let raw = usize::try_from(main.size()).map_err(|_| LIMIT)?;
    if raw > 16 * MIB || main.compressed_size() > 17 * MIB as u64 {
        return Err(LIMIT);
    }
    let mut data = Vec::new();
    main.with_reader(&mut source, Default::default())
        .map_err(|_| BAD)?
        .take(raw as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| BAD)?;
    if raw != data.len() {
        return Err(BAD);
    }
    document(&data, deadline)?;
    drop(data);

    // Limit both compressed input and decompressed bytes. A bad optional
    // part must not manufacture a zero or invalidate an independent field.
    let mut result = Snapshot {
        editor_seconds: None,
        composite: None,
    };
    for (entry, cap) in [(info, MAX_INFO), (picture, MAX_PNG)] {
        if Instant::now() >= deadline {
            return Err(LIMIT);
        }
        let Some(entry) = entry else { continue };
        if entry.size() > cap as u64
            || entry.compressed_size() > (cap + MIB) as u64
            || entry.encrypted()
        {
            continue;
        }
        let image = entry.name_raw() == b"mergedimage.png";
        let size = entry.size();
        let Ok(part) = entry.with_reader(&mut source, Default::default()) else {
            continue;
        };
        let mut bytes = Vec::with_capacity(size as usize + 1);
        if part.take(size + 1).read_to_end(&mut bytes).ok() != Some(size as usize) {
            continue;
        }
        if image {
            result.composite = composite(&bytes, deadline, raw, &mut samples);
        } else {
            result.editor_seconds = editor_seconds(&bytes);
        }
    }
    if Instant::now() >= deadline {
        return Err(LIMIT);
    }
    Ok(result)
}

fn document(data: &[u8], deadline: Instant) -> Result<(), &'static str> {
    let mut xml = NsReader::from_reader(data);
    xml.config_mut().expand_empty_elements = true;
    let mut depth = 0usize;
    let mut found = false;
    loop {
        if Instant::now() >= deadline {
            return Err(LIMIT);
        }
        match xml.read_event().map_err(|_| BAD)? {
            Event::Start(e) => {
                if depth == 0 {
                    let (space, name) = xml.resolver().resolve_element(e.name());
                    if found
                        || name.as_ref() != "DOC"
                        || !matches!(
                            space,
                            Unbound
                                | Bound(Namespace(
                                    "http://www.calligra.org/DTD/krita"
                                        | "http://www.koffice.org/DTD/krita"
                                ))
                        )
                    {
                        return Err(BAD);
                    }
                    found = true;
                }
                depth += 1;
                if depth > 128 {
                    return Err(LIMIT);
                }
            }
            Event::Text(t) if depth == 0 && !t.trim().is_empty() => return Err(BAD),
            Event::End(_) => depth = depth.checked_sub(1).ok_or(BAD)?,
            Event::DocType(t) if t.contains('[') => return Err("unsupported"),
            Event::Eof => {
                return if found && depth == 0 {
                    Ok(())
                } else {
                    Err(BAD)
                };
            }
            _ => {}
        }
    }
}
// KisDocument::updateEditingTime stores elapsed seconds in the document's
// "about" element. Reject repeated, negative and out-of-contract values.
fn editor_seconds(bytes: &[u8]) -> Option<u32> {
    const NS: &str = "http://www.calligra.org/DTD/document-info";
    let mut xml = NsReader::from_reader(bytes);
    xml.config_mut().expand_empty_elements = true;
    let mut depth = 0usize;
    let mut root = false;
    let mut about = false;
    let mut reading = false;
    let mut value = None;
    for _ in 0..10_000 {
        let event = xml.read_event().ok()?;
        if reading {
            let content: &str = match &event {
                Event::Text(t) => t,
                Event::CData(t) => t,
                Event::End(_) if value.is_some() => {
                    reading = false;
                    depth -= 1;
                    continue;
                }
                _ => return None,
            };
            let digits = content.trim();
            if value.is_some() || digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let seconds = digits.parse::<i32>().ok()?;
            value = Some(seconds as u32);
            continue;
        }
        match event {
            Event::Start(tag) => {
                depth += 1;
                if depth > 64 || tag.len() > 16 * 1024 {
                    return None;
                }
                let (space, local) = xml.resolver().resolve_element(tag.name());
                let known = matches!(space, Unbound | Bound(Namespace(NS)));
                match depth {
                    1 => {
                        if root || !known || local.as_ref() != "document-info" {
                            return None;
                        }
                        root = true;
                    }
                    2 => about = known && local.as_ref() == "about",
                    3 if about && known && local.as_ref() == "editing-time" => {
                        if value.is_some() {
                            return None;
                        }
                        reading = true
                    }
                    _ => {}
                }
            }
            Event::End(_) => depth = depth.checked_sub(1)?,
            // Krita writes the standard DTD reference. Never resolve it or
            // accept a document containing custom entity declarations.
            Event::DocType(t) if root || t.contains('[') || !t.starts_with("document-info ") => {
                return None;
            }
            Event::Text(t) if depth == 0 && !t.trim().is_empty() => return None,
            Event::Eof if depth == 0 => return value,
            Event::Eof => return None,
            _ => {}
        }
    }
    None
}

fn composite(
    bytes: &[u8],
    deadline: Instant,
    main_size: usize,
    samples: &mut impl FnMut(u32, u32, usize, &[u8]),
) -> Option<[u8; 32]> {
    let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), Limits { bytes: 8 * MIB });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(Transformations::EXPAND);
    let info = decoder.read_header_info().ok()?;
    let (width, height) = info.size();
    if width > 100_000 || height > 100_000 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    if reader.info().animation_control.is_some() {
        return None;
    }
    let length = reader.output_buffer_size()?;
    if length > 256 * MIB - MAX_INFO - bytes.len() - 8 * MIB - main_size {
        return None;
    }
    let mut decoded = vec![0; length];
    let output = reader.next_frame(&mut decoded).ok()?;
    reader.finish().ok()?;
    if output.width != width || output.height != height || output.buffer_size() != length {
        return None;
    }
    let stride = match output.bit_depth {
        BitDepth::Eight => 1,
        BitDepth::Sixteen => 2,
        _ => return None,
    };
    let channels = output.color_type.samples();
    if output.line_size != width as usize * stride * channels {
        return None;
    }

    if matches!(output.color_type, ColorType::Rgba | ColorType::Rgb) && stride == 1 {
        samples(width, height, channels, &decoded);
    }
    // Normalize palette, RGB and grayscale to unpremultiplied RGBA16 in
    // network order. Replicate 8-bit samples rather than dropping low bits
    // from 16-bit channels. Never fingerprint compressed PNG data.
    let mut hash = Sha256::new();
    hash.update(width.to_be_bytes());
    hash.update(height.to_be_bytes());
    let mut line = Vec::with_capacity(width as usize * 8);
    for row in decoded.chunks_exact(output.line_size) {
        if Instant::now() >= deadline {
            return None;
        }
        line.clear();
        for pixel in row.chunks_exact(channels * stride) {
            let sample = |index: usize| {
                let i = index * stride;
                [pixel[i], pixel[i + stride - 1]]
            };
            let opaque = [255, 255];
            let rgba = match output.color_type {
                ColorType::Rgba => [sample(0), sample(1), sample(2), sample(3)],
                ColorType::Rgb => [sample(0), sample(1), sample(2), opaque],
                ColorType::Grayscale => [sample(0), sample(0), sample(0), opaque],
                ColorType::GrayscaleAlpha => [sample(0), sample(0), sample(0), sample(1)],
                ColorType::Indexed => return None,
            };
            line.extend_from_slice(rgba.as_flattened());
        }
        hash.update(&line);
    }
    Some(hash.finalize().into())
}
