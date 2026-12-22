//! Bounded signature checks on an already authorized file handle. A match
//! describes a header, never successful content analysis or authorship.
use std::{
    cell::Cell,
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
};
use zip::unstable::read::ZipIterable;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Matched,
    Unconfirmed,
    Limited,
    Mismatch,
    Damaged,
}
use Probe::*;

const HEADER: usize = 4096;
const MAX_ENTRIES: usize = 10_000;
const MAX_INDEX_BYTES: usize = 8 * 1024 * 1024;

/// Do not leave subsequent digest or format readers at a different offset.
/// Callers serialize access to the file during this check.
pub fn probe(file: &File, format: &str) -> Probe {
    version_probe(file, format).0
}

// Retain the normal signature verdict for imports and ordinary saves. The
// live watcher can additionally decline a speculative read of a bare header.
pub(crate) fn version_probe(mut file: &File, format: &str) -> (Probe, bool) {
    if !crate::registry::supported_formats()
        .iter()
        .any(|rule| rule.extension == format)
    {
        return (Mismatch, false);
    }
    let Ok(start) = file.stream_position() else {
        return (Mismatch, false);
    };
    let result = inspect(file, format).unwrap_or((Mismatch, false));
    if file.seek(SeekFrom::Start(start)).is_err() {
        return (Mismatch, false);
    }
    result
}

fn inspect(mut file: &File, format: &str) -> io::Result<(Probe, bool)> {
    file.rewind()?;
    let mut prefix = Vec::with_capacity(HEADER);
    file.take(HEADER as u64).read_to_end(&mut prefix)?;
    let bytes = prefix.as_slice();
    let text = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start();
    let result = match format {
        "docx" | "xlsx" | "pptx" | "hwpx" | "kra" if bytes.starts_with(b"PK\x03\x04") => {
            package(file, format)
        }
        // Some protected Office records are in a compound container. It alone
        // identifies neither a particular Office type nor encryption.
        "docx" | "xlsx" | "pptx" if bytes.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") => {
            Unconfirmed
        }
        "psd" if psd(bytes) => Matched,
        "tscn" if tag(text, b"[gd_scene", b']') => Matched,
        // PDF and PostScript headers are shared with non-Illustrator exports.
        "ai" if bytes.starts_with(b"%PDF-") || bytes.starts_with(b"%!PS-Adobe-") => Unconfirmed,
        "clip" if bytes.starts_with(b"CSFCHUNK") => Unconfirmed,
        // A generation code or container header cannot validate sections or blocks.
        "dwg"
            if bytes.starts_with(b"AC")
                && bytes
                    .get(2..6)
                    .is_some_and(|v| v.iter().all(u8::is_ascii_digit)) =>
        {
            if bytes.len() == 6 {
                Damaged
            } else {
                Unconfirmed
            }
        }
        "blend" if bytes.starts_with(b"BLENDER") && bytes.len() > 7 => {
            if bytes.len() <= 12 {
                Damaged
            } else {
                Unconfirmed
            }
        }
        "blend" if bytes.starts_with(b"\x28\xb5\x2f\xfd") => Unconfirmed,
        // A common compression wrapper alone cannot tell these formats apart.
        "blend" | "prproj" if bytes.starts_with(b"\x1f\x8b\x08") && bytes.len() >= 10 => {
            Unconfirmed
        }
        "prproj" if premiere(text) => Unconfirmed,
        "rpp" if text == b"<REAPER_PROJECT" || tag(text, b"<REAPER_PROJECT", b'>') => rpp(file)?,
        _ => Mismatch,
    };
    let header_only = result == Unconfirmed
        && match format {
            "ai" => !text
                .splitn(2, |&b| b == b'\n' || b == b'\r')
                .nth(1)
                .is_some_and(|rest| !rest.trim_ascii().is_empty()),
            "clip" => bytes.len() == 8,
            "dwg" => bytes[6..].trim_ascii().is_empty(),
            "blend" if bytes.starts_with(b"BLENDER") => bytes[12..].trim_ascii().is_empty(),
            "blend" if bytes.starts_with(b"\x28\xb5\x2f\xfd") => bytes.len() == 4,
            "blend" | "prproj" if bytes.starts_with(b"\x1f\x8b\x08") => bytes.len() == 10,
            "prproj" => text.trim_ascii_end().ends_with(b"<PremiereData>"),
            _ => false,
        };
    Ok((result, header_only))
}

// Only block delimiters at the start of a trimmed line change depth.
// Quoted values, paths and opaque plugin data are never interpreted.
// Balanced input remains unconfirmed until verified against REAPER.
fn rpp(mut file: &File) -> io::Result<Probe> {
    const MAX_LINE: usize = 64 * 1024;
    const MAX_BYTES: u64 = 8 * 1024 * 1024;
    if file.metadata()?.len() > MAX_BYTES {
        return Ok(Limited);
    }
    file.rewind()?;
    let mut reader = BufReader::new(file.take(MAX_BYTES + 1));
    let mut line = Vec::new();
    let mut depth = 0usize;
    let mut started = false;
    let mut total = 0;
    loop {
        line.clear();
        let n = reader
            .by_ref()
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if n > MAX_LINE || total > MAX_BYTES {
            return Ok(Limited);
        }
        let bytes = if total == n as u64 {
            line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line)
        } else {
            &line
        };
        let bytes = bytes.trim_ascii();
        if bytes.is_empty() {
            continue;
        }
        if started && depth == 0 {
            return Ok(Damaged);
        }
        if bytes.starts_with(b"<") {
            started = true;
            depth += 1;
            if depth > 256 {
                return Ok(Limited);
            }
        } else if bytes == b">" {
            let Some(next) = depth.checked_sub(1) else {
                return Ok(Damaged);
            };
            depth = next;
        }
    }
    Ok(if started && depth == 0 {
        Unconfirmed
    } else {
        Damaged
    })
}

// The fixed header only. See Adobe Photoshop File Formats Specification,
// https://www.adobe.com/devnet-apps/photoshop/fileformatashtml/ (File Header Section).
fn psd(bytes: &[u8]) -> bool {
    if bytes.len() < 26 || !bytes.starts_with(b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00") {
        return false;
    }
    let word = |i: usize| u16::from_be_bytes([bytes[i], bytes[i + 1]]);
    let size = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    (1..=56).contains(&word(12))
        && (1..=30_000).contains(&size(14))
        && (1..=30_000).contains(&size(18))
        && matches!(word(22), 1 | 8 | 16 | 32)
        && matches!(word(24),0..=4|7..=9)
}

fn tag(bytes: &[u8], prefix: &[u8], end: u8) -> bool {
    bytes
        .strip_prefix(prefix)
        .and_then(|s| s.first())
        .is_some_and(|&b| b.is_ascii_whitespace() || b == end)
}

fn premiere(mut text: &[u8]) -> bool {
    if text.starts_with(b"<?xml ") {
        let Some(end) = text.windows(2).position(|w| w == b"?>") else {
            return false;
        };
        text = text[end + 2..].trim_ascii_start();
    }
    tag(text, b"<PremiereData", b'>')
}

// Count actual bytes read across seeks, including directory backtracking.
// Never inflate an entry, resolve a path, or follow relationships here.
struct Index<'a> {
    file: &'a File,
    remaining: usize,
    exhausted: &'a Cell<bool>,
}
impl Read for Index<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let allowed = buf.len().min(self.remaining);
        if allowed == 0 && !buf.is_empty() {
            self.exhausted.set(true);
            return Err(io::Error::other("index limit"));
        }
        let n = self.file.read(&mut buf[..allowed])?;
        self.remaining -= n;
        Ok(n)
    }
}
impl Seek for Index<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}

fn package(file: &File, format: &str) -> Probe {
    // The ZIP reader wraps I/O errors. Keep budget exhaustion distinct
    // from a truncated archive and a valid package of a different type.
    let exhausted = Cell::new(false);
    let failure = || if exhausted.get() { Limited } else { Damaged };
    let index = Index {
        exhausted: &exhausted,
        file,
        remaining: MAX_INDEX_BYTES,
    };
    let Ok(mut archive) = ZipIterable::try_new(BufReader::new(index), Default::default()) else {
        return failure();
    };
    if archive.len() > MAX_ENTRIES {
        return Probe::Limited;
    }
    let Ok(entries) = archive.files() else {
        return failure();
    };
    let mut found = false;
    let mut types = false;
    let mut encrypted = false;
    for item in entries {
        let Ok(item) = item else { return failure() };
        let name = item.name_raw();
        if name.starts_with(b"/")
            || name.get(1) == Some(&b':')
            || name.contains(&b'\\')
            || name.contains(&0)
            || name.split(|b| *b == b'/').any(|part| part == b"..")
        {
            return Mismatch;
        }
        let marker = match name {
            b"[Content_Types].xml" => {
                if types || !item.is_file() {
                    return Damaged;
                }
                types = true;
                continue;
            }
            b"word/document.xml" => "docx",
            b"xl/workbook.xml" => "xlsx",
            b"ppt/presentation.xml" => "pptx",
            b"Contents/content.hpf" => "hwpx",
            b"maindoc.xml" => "kra",
            _ => continue,
        };
        if found || marker != format || !item.is_file() {
            return Mismatch;
        }
        found = true;
        encrypted = item.encrypted();
    }
    if !found || (!types && matches!(format, "docx" | "xlsx" | "pptx")) {
        Mismatch
    } else if encrypted {
        Unconfirmed
    } else {
        Matched
    }
}
