//! Local Krita archive reader. maindoc.xml, documentinfo.xml and mergedimage.png
//! supply measurements. The main document and MIME declaration are validated. Layer content, author fields and thumbnails are not saved.
//! https://docs.krita.org/en/general_concepts/file_formats/file_kra.html
use quick_xml::{
    NsReader,
    events::Event,
    name::{
        Namespace,
        ResolveResult::{Bound, Unbound},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    time::{Duration, Instant},
};
use zip::unstable::read::ZipIterable;

const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const MIB: usize = 1024 * 1024;
const MAX_INFO: usize = 2 * MIB;
const MAX_PNG: usize = 128 * MIB;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) attributes: Option<Vec<crate::reader::details::layers::Item>>,
    /// Value in this save, never an interval or a sum over saves.
    pub editor_seconds: Option<u32>,
    /// Local comparison cache only. The digest does not identify a file.
    pub composite: Option<[u8; 32]>,
    /// Local-only 64x64 regions of the composite. Older caches have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tiles: Option<crate::reader::details::tiles::TileSet>,
}

pub fn read_kra(mut file: &File) -> Result<Snapshot, &'static str> {
    let original = file.stream_position().map_err(|_| BAD)?;
    let result = read(file, None);
    file.seek(SeekFrom::Start(original)).map_err(|_| BAD)?;
    result
}

/// Also hands the whole decoded 8-bit RGB or RGBA composite to `samples`.
pub(crate) fn inspect(
    file: &File,
    mut samples: impl FnMut(u32, u32, usize, &[u8]),
) -> Result<Snapshot, &'static str> {
    read(file, Some(&mut samples))
}

type Samples<'a> = Option<&'a mut dyn FnMut(u32, u32, usize, &[u8])>;
fn read(mut file: &File, mut samples: Samples) -> Result<Snapshot, &'static str> {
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
    let attributes = crate::reader::details::layers::kra(&data);
    drop(data);

    // Limit both compressed input and decompressed bytes. A bad optional
    // part must not manufacture a zero or invalidate an independent field.
    let mut result = Snapshot {
        attributes,
        editor_seconds: None,
        composite: None,
        tiles: None,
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
            // The decoded frame may use what remains of the reader budget.
            let budget = 256 * MIB - MAX_INFO - bytes.len() - 8 * MIB - raw;
            let options = crate::raster::Options {
                legacy: true,
                tiles: true,
                frame: budget,
                buffer: budget,
                color: false,
            };
            if let Ok(image) = crate::raster::decode(&bytes, &options, deadline, samples.take()) {
                result.composite = Some(image.pixels);
                result.tiles = image.tiles;
            }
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
