//! 본 제품은 한컴의 HWP 문서 파일(.hwp) 공개 문서를 참고하여 개발하였습니다.
//! https://tech.hancom.com/python-hwp-parsing-1/
//! https://tech.hancom.com/python-hwp-parsing-2/
//! Plain body paragraphs only. Never open scripts, BinData or ViewText.
use super::*;
use crate::{reader::details::Layout, text};
use std::io::{Read, Seek};
pub(super) const NOTICE: &str =
    "본 제품은 한컴의 HWP 문서 파일(.hwp) 공개 문서를 참고하여 개발하였습니다.";
fn number(data: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        data.split_off(..4)
            .ok_or(BAD)?
            .try_into()
            .map_err(|_| BAD)?,
    ))
}
fn story(mut raw: &[u8], layout: &mut Layout, budget: &mut usize) -> Result<String> {
    let mut body = String::new();
    let mut expected = None;
    while !raw.is_empty() {
        *budget = budget.checked_sub(1).ok_or(LIMIT)?;
        let word = number(&mut raw)?;
        let (id, level, n) = (word & 1023, (word >> 10) & 1023, word >> 20);
        let n = if n == 4095 { number(&mut raw)? } else { n };
        let mut part = raw.split_off(..n as usize).ok_or(BAD)?;
        if level > 64 {
            return Err(LIMIT);
        }
        match (id, level) {
            (66, 0) => {
                if part.len() < 22 || expected.is_some_and(|n| n > 1) {
                    return Err(BAD);
                }
                expected = Some(number(&mut part)? & 0x7fff_ffff);
                layout.mark(body.len());
            }
            (67, 1) => {
                let count = expected.take().ok_or(BAD)?;
                if u64::from(count) * 2 != part.len() as u64 || count > 2_000_000 {
                    return Err(BAD);
                }
                let words: Vec<_> = part
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| u16::from_le_bytes(b))
                    .collect();
                let mut plain = Vec::new();
                let mut i = 0;
                while i < words.len() {
                    match words[i] {
                        13 if i + 1 == words.len() => (),
                        10 => plain.push(10),
                        control @ (2 | 9) if words.get(i + 7) == Some(&control) => {
                            if control == 9 {
                                plain.push(9);
                            }
                            i += 7;
                        }
                        0..=31 => return Err("unsupported"),
                        value => plain.push(value),
                    }
                    i += 1;
                }
                body.push_str(&String::from_utf16(&plain).map_err(|_| BAD)?);
            }
            (68..=70, 1) => (),
            (71, 1) if part.starts_with(b"dces") || part.starts_with(b"dloc") => (),
            (73..=75, 2) => (),
            _ => return Err("unsupported"),
        }
    }
    if expected.is_some_and(|n| n > 1) {
        return Err(BAD);
    }
    Ok(body)
}
pub(super) fn read(mut file: &File, key: &Tag, s: &mut Sample) -> Result<()> {
    file.rewind().map_err(|_| BAD)?;
    if file.metadata().map_err(|_| BAD)?.len() > 32 << 20 {
        return Err(LIMIT);
    }
    let mut doc = cfb::CompoundFile::open_strict(file).map_err(|_| BAD)?;
    if doc.walk().take(10001).count() > 10000 {
        return Err(LIMIT);
    }
    let mut header = [0; 256];
    let mut h = doc.open_stream("/FileHeader").map_err(|_| BAD)?;
    if h.len() != 256 {
        return Err(BAD);
    }
    h.read_exact(&mut header).map_err(|_| BAD)?;
    drop(h);
    if !header.starts_with(b"HWP Document File\0") || header[35] != 5 {
        return Err("unsupported");
    }
    let flags = number(&mut &header[36..])?;
    if flags & 2 != 0 {
        return Err("encrypted");
    }
    if flags & !1 != 0 {
        return Err("unsupported");
    }
    let count = doc.read_storage("/BodyText").map_err(|_| BAD)?.count();
    if count == 0 {
        return Err(BAD);
    }
    let mut remaining = 8 * 1024 * 1024;
    let mut parts = Vec::new();
    let mut layout = Layout::default();
    let mut total = 0;
    let mut budget = 10000;
    for i in 0..count {
        let id = format!("Section{i}");
        let stream = doc
            .open_stream(format!("/BodyText/{id}"))
            .map_err(|_| BAD)?;
        let mut data = Vec::new();
        if flags & 1 == 1 {
            flate2::read::DeflateDecoder::new(stream)
                .take(remaining + 1)
                .read_to_end(&mut data)
                .map_err(|_| BAD)?;
        } else {
            stream
                .take(remaining + 1)
                .read_to_end(&mut data)
                .map_err(|_| BAD)?;
        }
        remaining = remaining.checked_sub(data.len() as u64).ok_or(LIMIT)?;
        layout.section();
        let body = story(&data, &mut layout, &mut budget)?;
        total += text::count(&body).ok_or(LIMIT)?;
        if total > text::MAX_GRAPHEMES {
            return Err(LIMIT);
        }
        parts.push((id, body));
    }
    s.paragraphs = Some(layout.collect(key, &parts).ok_or(BAD)?);
    s.counts.insert("characters", total as u64);
    s.counts.insert("sections", parts.len() as u64);
    Ok(())
}
