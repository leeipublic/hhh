//! REAPER 0.1 declaration counts only. Never decode media or FX payloads.
use super::{BAD, File, LIMIT, Read, Result, Seek};
use std::io::{BufRead, BufReader};

pub(super) fn read(mut file: &File) -> Result<(u32, u32)> {
    const MAX_BYTES: u64 = 8 * 1024 * 1024;
    file.rewind().map_err(|_| BAD)?;
    let mut input = BufReader::new(file.take(MAX_BYTES + 1));
    let mut n = 0u64;
    let mut line = Vec::new();
    let (mut depth, mut tracks, mut items) = (0u32, 0, 0);
    let (mut started, mut track) = (false, false);
    loop {
        line.clear();
        let size = input
            .by_ref()
            .take(65537)
            .read_until(b'\n', &mut line)
            .map_err(|_| BAD)?;
        if size == 0 {
            break;
        }
        n += size as u64;
        if n > MAX_BYTES || size > 65536 {
            return Err(LIMIT);
        }
        let raw = std::str::from_utf8(&line).map_err(|_| "unsupported")?;
        let text = if n == size as u64 {
            raw.trim_start_matches('\u{feff}')
        } else {
            raw
        }
        .trim();
        if text.is_empty() {
            continue;
        }
        if text.contains('\0') || text.matches('"').count() % 2 != 0 {
            return Err("unsupported");
        }
        let mut fields = text.split_ascii_whitespace();
        let first = fields.next().ok_or(BAD)?;
        if !started {
            if first != "<REAPER_PROJECT" || fields.next() != Some("0.1") {
                return Err("unsupported");
            }
            depth = 1;
            started = true;
        } else if depth == 0 || first == "<REAPER_PROJECT" {
            return Err(BAD);
        } else if text == ">" {
            depth -= 1;
        } else if let Some(tag) = first.strip_prefix('<') {
            if tag.is_empty() || tag.contains('>') {
                return Err(BAD);
            }
            if depth == 1 {
                track = tag == "TRACK";
                tracks += u32::from(track);
            } else if track && depth == 2 && tag == "ITEM" {
                items += 1;
            }
            depth += 1;
            if depth > 128 {
                return Err(LIMIT);
            }
        } else if first.starts_with('>') {
            return Err(BAD);
        }
    }
    if !started || depth != 0 {
        return Err(BAD);
    }
    Ok((tracks, items))
}
