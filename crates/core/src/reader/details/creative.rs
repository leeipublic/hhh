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
    // No full XML copy. Verify the gzip footer and reject trailing input.
    let mut input = BufReader::new(file.take(super::input_limit("prproj") + 1));
    let mut digest = Sha256::new();
    let result = if input.fill_buf().ok()?.starts_with(b"\x1f\x8b\x08") {
        let gz = flate2::bufread::GzDecoder::new(&mut input);
        let result = xml_events(gz, counts, work, &mut digest)?;
        if result == "project_xml_only" && !input.fill_buf().ok()?.is_empty() {
            return None;
        }
        result
    } else {
        xml_events(input, counts, work, &mut digest)?
    };
    if result == "project_xml_only" {
        parts.push(digest.finalize().into());
    }
    Some(result)
}

struct Hashing<'a, R>(R, &'a mut Sha256);
impl<R: Read> Read for Hashing<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Self(input, digest) = self;
        let n = input.read(buf)?;
        digest.update(&buf[..n]);
        Ok(n)
    }
}
fn xml_events(
    input: impl Read,
    counts: &mut Counts,
    work: Option<&mut Work>,
    hash: &mut Sha256,
) -> Option<&'static str> {
    const EVENT: u64 = 32 << 20;
    let mut input = Hashing(input, hash).take(super::input_limit("prproj") + 1);
    let mut timeline = work.as_ref().map(|_| work::premiere::Timeline::default());
    let mut buf = Vec::new();
    counts.extend([
        ("sequence_elements", 0),
        ("video_elements", 0),
        ("audio_elements", 0),
    ]);
    let mut xml = Reader::from_reader(BufReader::with_capacity(65536, &mut input).take(EVENT + 1));
    xml.config_mut().expand_empty_elements = true;
    let mut root = false;
    let mut project = false;
    let mut reference = None;
    let mut definition = None;
    let mut depth = 0u32;
    loop {
        buf.clear();
        xml.get_mut().set_limit(EVENT + 1);
        let event = xml.read_event_into(&mut buf);
        if xml.get_ref().limit() == 0 || xml.get_ref().get_ref().get_ref().limit() == 0 {
            return Some("xml_size_limit");
        }
        let event = event.ok()?;
        if timeline.as_mut().is_some_and(|t| t.event(&event).is_none()) {
            timeline = None;
        }
        match event {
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
                    && let Some(features) = timeline.and_then(work::premiere::Timeline::finish)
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
    comparing: bool,
) -> Option<()> {
    file.rewind().ok()?;
    if ext == "prproj" {
        return (project(file, counts, parts, Some(work))? == "project_xml_only").then_some(());
    }
    let envelope = container(file, ext)?;
    file.rewind().ok()?;
    match envelope {
        "clip_envelope_only" => clip_parts(file, counts, parts, work, comparing),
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
    comparing: bool,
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
            if let Some(features) = work::clip::read(&db, file, sql, comparing) {
                features.apply(counts, work);
            }
            counts.insert("layer_rows", n as u64);
            counts.insert("external_chunks", i);
            if comparing {
                parts.push(hasher.finalize().into());
            }
            return Some(());
        }
        if &code != b"CHNKExta" || size == 0 || end > sql {
            return None;
        }
        if !comparing {
            // Single-file inspection reports counts only. The outer
            // fingerprint still verifies the entire approved handle.
            file.seek(SeekFrom::Start(end)).ok()?;
            start = end;
            continue;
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
    file: &File,
    counts: &mut Counts,
    parts: &mut Vec<Tag>,
    work: &mut Work,
) -> Option<()> {
    // Keep dictionaries, page commands and small bodies. Skip heavy image
    // payloads while hashing every byte. The index still uses source offsets.
    const KEEP: usize = 128 << 20;
    let mut input = BufReader::with_capacity(65536, file.take(super::input_limit("ai") + 1));
    let mut bytes = Vec::new();
    let mut gaps = BTreeMap::new();
    let mut removed = 0;
    let mut count = 0;
    let mut hash = Sha256::new();
    let mut scratch = [0; 65536];
    loop {
        let begin = bytes.len();
        let found = loop {
            let n = (&mut input)
                .take((KEEP + 1 - bytes.len()) as u64)
                .read_until(b'm', &mut bytes)
                .ok()?;
            if bytes.len() > KEEP {
                return None;
            }
            if n == 0 {
                break false;
            }
            if bytes[begin..].ends_with(b"stream") {
                break true;
            }
        };
        let prefix = &bytes[begin..];
        if prefix.windows(8).any(|w| w == b"/Encrypt") {
            return None;
        }
        if !found {
            break;
        }
        if count >= 10000 {
            return None;
        }
        let prefix = prefix.strip_suffix(b"stream")?;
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
        let skip = len > 16 << 20 || dict.windows(8).any(|w| w == b"/Subtype");
        let mut ch = [0];
        input.read_exact(&mut ch).ok()?;
        if ch[0] == b'\r' {
            bytes.push(ch[0]);
            input.read_exact(&mut ch).ok()?;
        }
        if ch[0] != b'\n' {
            return None;
        }
        bytes.push(ch[0]);
        if len as u64 > super::input_limit("ai") || bytes.len() > KEEP {
            return None;
        }
        let skip = skip || len > KEEP - bytes.len();
        if skip && len != 0 {
            let start = bytes.len() + removed;
            removed += len;
            gaps.insert(start, (start + len, removed));
        }
        hash.update((len as u64).to_be_bytes());
        let mut remaining = len;
        while remaining > 0 {
            let n = remaining.min(scratch.len());
            input.read_exact(&mut scratch[..n]).ok()?;
            hash.update(&scratch[..n]);
            if !skip {
                bytes.extend_from_slice(&scratch[..n]);
            }
            remaining -= n;
        }
        for keyword in [b"endstream".as_slice(), b"endobj"] {
            loop {
                input.read_exact(&mut ch).ok()?;
                if bytes.len() >= KEEP {
                    return None;
                }
                bytes.push(ch[0]);
                if !ch[0].is_ascii_whitespace() {
                    break;
                }
            }
            let n = keyword.len() - 1;
            input.read_exact(&mut scratch[..n]).ok()?;
            if ch[0] != keyword[0] || scratch[..n] != keyword[1..] || n > KEEP - bytes.len() {
                return None;
            }
            bytes.extend_from_slice(&scratch[..n]);
        }
        count += 1;
    }
    if count == 0 || input.get_ref().limit() == 0 {
        return None;
    }
    if let Some(features) = work::illustrator::read(&bytes, &gaps) {
        features.apply(counts, work);
    }
    counts.insert("pdf_streams", count);
    parts.push(hash.finalize().into());
    Some(())
}
