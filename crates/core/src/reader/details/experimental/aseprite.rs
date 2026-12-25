//! Aseprite 1.x, image layers and linked cels. No image extraction.
//! https://github.com/aseprite/aseprite/blob/main/docs/ase-file-specs.md
use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{Read, Seek},
};

fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    data.split_off(..n).ok_or(BAD)
}
fn word(data: &mut &[u8]) -> Result<u16> {
    Ok(u16::from_le_bytes(
        take(data, 2)?.try_into().map_err(|_| BAD)?,
    ))
}
fn size(data: &mut &[u8]) -> Result<usize> {
    Ok(u32::from_le_bytes(take(data, 4)?.try_into().map_err(|_| BAD)?) as usize)
}
fn block<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let n = size(data)?.checked_sub(4).ok_or(BAD)?;
    take(data, n)
}
fn string(data: &mut &[u8]) -> Result<()> {
    let n = word(data)?;
    std::str::from_utf8(take(data, n as usize)?).map_err(|_| BAD)?;
    Ok(())
}
pub(super) fn read(mut file: &File, out: &mut Sample) -> Result<()> {
    file.rewind().map_err(|_| BAD)?;
    let mut raw = Vec::new();
    file.take(128 * 1024 * 1024 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| BAD)?;
    if raw.len() > 128 * 1024 * 1024 {
        return Err(LIMIT);
    }
    let mut input = raw.as_slice();
    let mut head = take(&mut input, 128)?;
    if size(&mut head)? != raw.len() || word(&mut head)? != 0xa5e0 {
        return Err(BAD);
    }
    let frames = word(&mut head)?;
    if frames == 0 || word(&mut head)? == 0 || word(&mut head)? == 0 {
        return Err(BAD);
    }
    let depth = match word(&mut head)? {
        n @ (8 | 16 | 32) => u64::from(n / 8),
        _ => return Err("unsupported"),
    };
    let flags = size(&mut head)?;
    let mut budget = 10000usize.checked_sub(frames as usize).ok_or(LIMIT)?;
    let mut inflated = 256 * 1024 * 1024u64;
    let mut layers = Vec::new();
    let mut pixels = Sha256::new();
    pixels.update(depth.to_le_bytes());
    let mut seen = HashSet::new();
    let (mut time, mut links, mut direct, mut tags) = (0, 0, 0, 0);
    let mut palette = None;
    for i in 0..frames {
        if crate::reader::cancelled() {
            return Err("cancelled");
        }
        let mut frame = block(&mut input)?;
        if word(&mut frame)? != 0xf1fa {
            return Err(BAD);
        }
        let old = word(&mut frame)? as usize;
        time += u64::from(word(&mut frame)?);
        take(&mut frame, 2)?;
        let new = size(&mut frame)?;
        let count = if new == 0 { old } else { new };
        budget = budget.checked_sub(count).ok_or(LIMIT)?;
        for _ in 0..count {
            let mut chunk = block(&mut frame)?;
            match word(&mut chunk)? {
                0x2004 => {
                    take(&mut chunk, 2)?;
                    let kind = word(&mut chunk)?;
                    if i != 0 || kind > 1 || word(&mut chunk)? > 64 {
                        return Err("unsupported");
                    }
                    take(&mut chunk, 10)?;
                    string(&mut chunk)?;
                    if flags & 4 != 0 {
                        take(&mut chunk, 16)?;
                    }
                    layers.push(kind);
                }
                0x2005 => {
                    let layer = word(&mut chunk)?;
                    if layers.get(layer as usize) != Some(&0) || !seen.insert((layer, i)) {
                        return Err(BAD);
                    }
                    take(&mut chunk, 5)?;
                    let kind = word(&mut chunk)?;
                    take(&mut chunk, 7)?;
                    match kind {
                        0 | 2 => {
                            let (w, h) = (word(&mut chunk)?, word(&mut chunk)?);
                            for v in [i, layer, w, h] {
                                pixels.update(v.to_le_bytes());
                            }
                            let bytes = depth * u64::from(w) * u64::from(h);
                            if bytes == 0 {
                                return Err(BAD);
                            }
                            inflated = inflated.checked_sub(bytes).ok_or(LIMIT)?;
                            if kind == 0 {
                                pixels.update(take(&mut chunk, bytes as usize)?);
                            } else {
                                let mut decoder = flate2::bufread::ZlibDecoder::new(chunk);
                                let mut buf = [0; 8192];
                                let mut remaining = bytes;
                                loop {
                                    if crate::reader::cancelled() {
                                        return Err("cancelled");
                                    }
                                    let n = decoder.read(&mut buf).map_err(|_| BAD)?;
                                    if n == 0 {
                                        break;
                                    }
                                    remaining = remaining.checked_sub(n as u64).ok_or(BAD)?;
                                    pixels.update(&buf[..n]);
                                }
                                if remaining != 0 {
                                    return Err(BAD);
                                }
                                chunk = decoder.into_inner();
                            }
                            direct += 1;
                        }
                        1 => {
                            let to = word(&mut chunk)?;
                            if to >= i || !seen.contains(&(layer, to)) {
                                return Err(BAD);
                            }
                            links += 1;
                        }
                        _ => return Err("unsupported"),
                    }
                }
                0x2018 => {
                    let n = word(&mut chunk)?;
                    budget = budget.checked_sub(n as usize).ok_or(LIMIT)?;
                    take(&mut chunk, 8)?;
                    for _ in 0..n {
                        let from = word(&mut chunk)?;
                        let to = word(&mut chunk)?;
                        if from > to || to >= frames {
                            return Err(BAD);
                        }
                        take(&mut chunk, 13)?;
                        string(&mut chunk)?;
                        tags += 1;
                    }
                }
                0x2019 => {
                    let n = size(&mut chunk)?;
                    let first = size(&mut chunk)?;
                    let last = size(&mut chunk)?;
                    if first > last || last >= n || n > 10000 {
                        return Err(BAD);
                    }
                    budget = budget.checked_sub(last - first + 1).ok_or(LIMIT)?;
                    take(&mut chunk, 8)?;
                    for _ in first..=last {
                        let named = word(&mut chunk)? & 1 != 0;
                        take(&mut chunk, 4)?;
                        if named {
                            string(&mut chunk)?;
                        }
                    }
                    palette = Some(n as u64);
                }
                _ => continue,
            }
            if !chunk.is_empty() {
                return Err(BAD);
            }
        }
        if !frame.is_empty() {
            return Err(BAD);
        }
    }
    if !input.is_empty() || layers.is_empty() {
        return Err(BAD);
    }
    out.parts.push(pixels.finalize().into());
    out.counts.extend([
        ("frames", frames.into()),
        ("playback_ms", time),
        ("layers", layers.len() as u64),
        ("image_cels", direct),
        ("linked_cels", links),
        ("tags", tags),
    ]);
    if let Some(n) = palette {
        out.counts.insert("palette_entries", n);
    }
    Ok(())
}
