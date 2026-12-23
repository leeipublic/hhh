//! Directory checks alone cannot establish active-scene or model-space counts.
//! Leave both formats unconfirmed even when these narrow layouts match.
use super::{Snapshot, Tag};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek},
};

fn hash_bytes(input: &mut impl Read, mut len: u64, hash: &mut Sha256) -> Option<()> {
    let mut buf = [0; 32768];
    hash.update(len.to_le_bytes());
    while len > 0 {
        let n = len.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..n]).ok()?;
        hash.update(&buf[..n]);
        len -= n as u64;
    }
    Some(())
}
fn word(raw: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(raw.try_into().ok()?))
}

// AC1015 with a six-entry section table only. Validate header CRC,
// sentinel and non-overlapping byte ranges; no SDK, object decoding or XREF.
// https://github.com/LibreDWG/libredwg/blob/master/src/decode.c
pub(super) fn observe(mut file: &File, out: &mut Snapshot, parts: &mut Vec<Tag>) -> Option<()> {
    file.rewind().ok()?;
    let length = file.metadata().ok()?.len();
    let mut header = [0; 97];
    file.read_exact(&mut header).ok()?;
    if !header.starts_with(b"AC1015")
        || word(&header[21..25])? != 6
        || header[81..]
            != [
                0x95, 0xa0, 0x4e, 0x28, 0x99, 0x82, 0x1a, 0xe5, 0x5e, 0x41, 0xe0, 0x5f, 0x9d, 0x3a,
                0x4d, 0x00,
            ]
    {
        return None;
    }
    let mut crc = 0xc0c1u16;
    for &byte in &header[..79] {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xa001 } else { 0 };
        }
    }
    if header[79..81] != crc.to_le_bytes() {
        return None;
    }
    let mut spans = vec![];
    for (idx, row) in header[25..79].as_chunks::<9>().0.iter().enumerate() {
        if row[0] as usize != idx {
            return None;
        }
        let start = u64::from(word(&row[1..5])?);
        let size = u64::from(word(&row[5..])?);
        if idx >= 3 && start == 0 && size == 0 {
            parts.push([0; 32]);
            continue;
        }
        let end = start + size;
        if start < 97
            || size == 0
            || end > length
            || spans.iter().any(|&(a, b)| start < b && end > a)
        {
            return None;
        }
        {
            file.seek(std::io::SeekFrom::Start(start)).ok()?;
            let mut hash = Sha256::new();
            hash_bytes(&mut file, size, &mut hash)?;
            parts.push(hash.finalize().into());
        }
        spans.push((start, end));
    }
    out.count("nonempty_sections", spans.len() as u32);
    Some(())
}
