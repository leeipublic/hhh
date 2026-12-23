//! Structured comparisons are optional. Keep the container fallback when a
//! file uses an unfamiliar layout. Never resolve external resources.
use super::work::{self, Work};
use super::{BTreeMap, Tag};
use sha2::{Digest, Sha256};
type Counts = BTreeMap<&'static str, u64>;
use quick_xml::{Reader, events::Event};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
};

pub(super) fn container(mut file: &File, ext: &str) -> Option<&'static str> {
    file.rewind().ok()?;
    let len = file.metadata().ok()?.len();
    match ext {
        "ai" => {
            let mut head = [0; 8];
            file.read_exact(&mut head).ok()?;
            file.seek(SeekFrom::Start(len.saturating_sub(1024))).ok()?;
            let mut tail = Vec::new();
            file.take(1024).read_to_end(&mut tail).ok()?;
            if !tail.trim_ascii_end().ends_with(b"\n%%EOF")
                && !tail.trim_ascii_end().ends_with(b"\r%%EOF")
            {
                return None;
            }
            if head.starts_with(b"%PDF-") {
                Some("pdf_envelope_only")
            } else if head.starts_with(b"%!PS-Ado") {
                Some("postscript_envelope_only")
            } else {
                None
            }
        }
        "clip" => clip(file, len),
        "prproj" => project(file, &mut Counts::new(), &mut Vec::new(), None),
        _ => None,
    }
}

// Observed envelope, not an official specification.
// https://github.com/Inochi2D/clip-d/blob/main/SPEC.md
fn clip(mut file: &File, len: u64) -> Option<&'static str> {
    let mut header = [0; 32];
    file.read_exact(&mut header).ok()?;
    if &header[..8] != b"CSFCHUNK"
        || u64::from_be_bytes(header[8..16].try_into().ok()?) != len
        || u64::from_be_bytes(header[16..24].try_into().ok()?) != 24
        || &header[24..] != b"CHNKHead"
        || len < 64
    {
        return None;
    }
    file.seek(SeekFrom::Start(len - 16)).ok()?;
    let mut footer = [0; 16];
    file.read_exact(&mut footer).ok()?;
    (footer == *b"CHNKFoot\0\0\0\0\0\0\0\0").then_some("clip_envelope_only")
}

fn project(
    file: &File,
    counts: &mut Counts,
    parts: &mut Vec<Tag>,
    work: Option<&mut Work>,
) -> Option<&'static str> {
    const CAP: u64 = 32 * 1024 * 1024;
    let mut input = BufReader::new(file);
    let mut bytes = Vec::new();
    if input.fill_buf().ok()?.starts_with(b"\x1f\x8b\x08") {
        let mut gz = flate2::bufread::GzDecoder::new(&mut input);
        gz.by_ref().take(CAP + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > CAP {
            return Some("xml_size_limit");
        }
        if !input.fill_buf().ok()?.is_empty() {
            return None;
        }
    } else {
        input.take(CAP + 1).read_to_end(&mut bytes).ok()?;
    }
    if bytes.len() as u64 > CAP {
        return Some("xml_size_limit");
    }
    parts.push(Sha256::digest(&bytes).into());
    counts.extend([
        ("sequence_elements", 0),
        ("video_elements", 0),
        ("audio_elements", 0),
    ]);
    let mut xml = Reader::from_str(std::str::from_utf8(&bytes).ok()?);
    xml.config_mut().expand_empty_elements = true;
    let mut root = false;
    let mut project = false;
    let mut reference = None;
    let mut definition = None;
    let mut depth = 0u32;
    loop {
        match xml.read_event().ok()? {
            Event::Start(e) => {
                if depth == 0 {
                    if root || e.name().as_ref() != "PremiereData" {
                        return None;
                    }
                    root = true;
                } else if depth == 1 && e.name().as_ref() == "Project" {
                    let id = |name: &str| -> Option<Option<u64>> {
                        match e.try_get_attribute(name).ok()? {
                            Some(a) => Some(Some(a.value.parse().ok()?)),
                            None => Some(None),
                        }
                    };
                    match (id("ObjectRef")?, id("ObjectID")?) {
                        (Some(n), None) if reference.is_none() => reference = Some(n),
                        (None, value) if !project => {
                            definition = value;
                            project = true;
                        }
                        _ => return None,
                    }
                }
                if depth >= 128 || e.len() > 65536 {
                    return None;
                }
                for a in e.attributes() {
                    a.ok()?;
                }
                let kind = match e.name().as_ref() {
                    "Sequence" => Some("sequence_elements"),
                    "VideoClipTrackItem" => Some("video_elements"),
                    "AudioClipTrackItem" => Some("audio_elements"),
                    _ => None,
                };
                if depth == 1
                    && let Some(kind) = kind
                {
                    *counts.get_mut(kind)? += 1
                }
                depth += 1;
            }
            Event::End(_) => depth = depth.checked_sub(1)?,
            Event::DocType(_) => return None,
            Event::Decl(_) if root => return None,
            Event::Text(t) if depth == 0 && !t.trim().is_empty() => return None,
            Event::CData(_) | Event::GeneralRef(_) if depth == 0 => return None,
            Event::Eof => {
                if !root
                    || !project
                    || depth != 0
                    || (reference.is_some() && definition != reference)
                {
                    return None;
                }
                if let Some(out) = work
                    && let Some(features) = work::premiere::read(&bytes)
                {
                    features.apply(counts, out);
                }
                return Some("project_xml_only");
            }
            _ => (),
        }
    }
}

// Only compare declared container components. Do not equate encoded data
// changes with a visible edit, a rendered frame or a quantity of artwork.
pub(super) fn observe(
    mut file: &File,
    ext: &str,
    counts: &mut Counts,
    parts: &mut Vec<Tag>,
    work: &mut Work,
) -> Option<()> {
    file.rewind().ok()?;
    if ext == "prproj" {
        return (project(file, counts, parts, Some(work))? == "project_xml_only").then_some(());
    }
    let envelope = container(file, ext)?;
    file.rewind().ok()?;
    match envelope {
        "clip_envelope_only" => clip_parts(file, counts, parts, work),
        "pdf_envelope_only" => pdf_parts(file, counts, parts, work),
        "postscript_envelope_only" => {
            let mut bytes = Vec::new();
            file.take(16 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            work::illustrator::artwork(&bytes)?.apply(counts, work);
            Some(())
        }
        _ => None,
    }
}

// Observed, not a vendor contract. Validate every size and the SQL offset.
// https://github.com/Aodaruma/clipfile-rs/blob/main/docs/format-analysis.md
fn clip_parts(
    mut file: &File,
    counts: &mut Counts,
    parts: &mut Vec<Tag>,
    work: &mut Work,
) -> Option<()> {
    fn number(file: &mut &File) -> Option<u64> {
        let mut buf = [0; 8];
        file.read_exact(&mut buf).ok()?;
        Some(u64::from_be_bytes(buf))
    }
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(32)).ok()?;
    if number(&mut file)? != 40 || number(&mut file)? != 256 {
        return None;
    }
    let sql = number(&mut file)?;
    if number(&mut file)? != 16 || !(80..len).contains(&sql) {
        return None;
    }
    file.seek(SeekFrom::Start(80)).ok()?;
    let mut start = 80;
    let mut hasher = Sha256::new();
    let mut buf = [0; 32768];
    for i in 0..=10000 {
        let mut code = [0; 8];
        file.read_exact(&mut code).ok()?;
        let size = number(&mut file)?;
        let end = start + 16u64;
        let end = end.checked_add(size)?;
        if end > len {
            return None;
        }
        if start == sql && &code == b"CHNKSQLi" && end == len - 16 {
            let db = super::experimental::pages::database(file, size).ok()?;
            let tables:i64=db.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('Canvas','Layer') AND type='table' AND rootpage>0",[],|r|r.get(0)).ok()?;
            if tables != 2 {
                return None;
            }
            let n: i64 = db
                .query_row(
                    "SELECT count(*) FROM Layer WHERE (SELECT count(*) FROM Canvas)=1",
                    [],
                    |r| r.get(0),
                )
                .ok()?;
            if !(1..=100000).contains(&n) {
                return None;
            }
            if let Some(features) = work::clip::read(&db, file, sql) {
                features.apply(counts, work);
            }
            counts.insert("layer_rows", n as u64);
            counts.insert("external_chunks", i);
            parts.push(hasher.finalize().into());
            return Some(());
        }
        if &code != b"CHNKExta" || size == 0 || end > sql {
            return None;
        }
        hasher.update(size.to_be_bytes());
        let mut remaining = size;
        while remaining > 0 {
            let n = remaining.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n]).ok()?;
            hasher.update(&buf[..n]);
            remaining -= n as u64;
        }
        start = end;
    }
    None
}

// PDF 32000-1 §7.3.8. Only plain direct /Length declarations. No filter
// evaluation, object resolution, encrypted stream interpretation or rendering.
fn pdf_parts(
    mut file: &File,
    counts: &mut Counts,
    parts: &mut Vec<Tag>,
    work: &mut Work,
) -> Option<()> {
    let mut bytes = Vec::new();
    file.by_ref()
        .take(super::MAX_INPUT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > super::MAX_INPUT {
        return None;
    }
    let mut data = bytes.as_slice();
    let mut count = 0;
    let mut hash = Sha256::new();
    while let Some(pos) = data.windows(6).position(|w| w == b"stream") {
        if count >= 10000 {
            return None;
        }
        let prefix = &data[..pos];
        if prefix.windows(8).any(|w| w == b"/Encrypt") {
            return None;
        }
        let dict = prefix.trim_ascii_end().strip_suffix(b">>")?;
        let start = dict.windows(2).rposition(|w| w == b"<<")?;
        let dict = &dict[start + 2..];
        if dict.len() > 65536 || dict.iter().any(|c| matches!(c, b'%' | b'(' | b')')) {
            return None;
        }
        let i = dict.windows(7).position(|w| w == b"/Length")?;
        let rest = &dict[i + 7..];
        if !rest.first()?.is_ascii_whitespace() {
            return None;
        }
        let rest = rest.trim_ascii_start();
        let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        let len = std::str::from_utf8(&rest[..digits])
            .ok()?
            .parse::<usize>()
            .ok()?;
        let tail = rest[digits..].trim_ascii_start();
        if (!tail.is_empty() && !tail.starts_with(b"/")) || tail.windows(7).any(|w| w == b"/Length")
        {
            return None;
        }
        data = &data[pos + 6..];
        data = data
            .strip_prefix(b"\r\n")
            .or_else(|| data.strip_prefix(b"\n"))?;
        let (body, tail) = data.split_at_checked(len)?;
        data = tail
            .trim_ascii_start()
            .strip_prefix(b"endstream")?
            .trim_ascii_start()
            .strip_prefix(b"endobj")?;
        hash.update((len as u64).to_be_bytes());
        hash.update(body);
        count += 1;
    }
    if count == 0 || data.windows(8).any(|w| w == b"/Encrypt") {
        return None;
    }
    if let Some(features) = work::illustrator::read(&bytes) {
        features.apply(counts, work);
    }
    counts.insert("pdf_streams", count);
    parts.push(hash.finalize().into());
    Some(())
}
