//! Directory checks alone cannot establish active-scene or model-space counts.
//! Leave both formats unconfirmed even when these narrow layouts match.
use super::{Snapshot, Tag};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufReader, Read, Seek},
};

pub(super) fn read(mut file: &File, ext: &str, out: &mut Snapshot) -> Option<()> {
    file.rewind().ok()?;
    let length = file.metadata().ok()?.len();
    if ext == "blend" {
        blend(file, length, out, None)
    } else {
        drawing(file, length, out, None)
    }
}
pub(super) fn observe(
    mut file: &File,
    ext: &str,
    out: &mut Snapshot,
    parts: &mut Vec<Tag>,
) -> Option<()> {
    file.rewind().ok()?;
    let len = file.metadata().ok()?.len();
    if ext == "blend" {
        blend(file, len, out, Some(parts))
    } else {
        drawing(file, len, out, Some(parts))
    }
}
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

// https://github.com/blender/blender/blob/main/doc/blender_file_format/mystery_of_the_blend.html
// Uncompressed, 64-bit, little-endian 3.x/4.x only. Never follow pointers.
fn blend(file: &File, length: u64, out: &mut Snapshot, parts: Option<&mut Vec<Tag>>) -> Option<()> {
    let mut hash = Sha256::new();
    let mut input = BufReader::new(file);
    let mut header = [0; 12];
    input.read_exact(&mut header).ok()?;
    if !header.starts_with(b"BLENDER-v")
        || !header[9..].iter().all(u8::is_ascii_digit)
        || !matches!(header[9], b'3' | b'4')
    {
        return None;
    }
    let mut offset = 12u64;
    let mut dna = false;
    let mut object_or_mesh = false;
    let (mut objects, mut meshes) = (0, 0);
    for _ in 0..200000 {
        let mut block = [0; 24];
        input.read_exact(&mut block).ok()?;
        let size = word(&block[4..8])?;
        offset += 24 + u64::from(size);
        // Blender 4.5 writes raw DATA at its declared byte length, without padding.
        if offset > length
            || (size % 4 != 0 && (&block[..4] != b"DATA" || word(&block[16..20])? != 0))
        {
            return None;
        }
        let mut skip = i64::from(size);
        match &block[..4] {
            b"ENDB" => {
                if !dna || size != 0 || offset != length {
                    return None;
                }
                if let Some(parts) = parts
                    && objects + meshes > 0
                {
                    parts.push(hash.finalize().into());
                }
                out.count("object_blocks", objects);
                out.count("mesh_blocks", meshes);
                return Some(());
            }
            b"DNA1" => {
                let mut prefix = [0; 8];
                if dna || size < 8 {
                    return None;
                }
                input.read_exact(&mut prefix).ok()?;
                if &prefix != b"SDNANAME" {
                    return None;
                }
                dna = true;
                skip -= 8;
            }
            // Direct data (e.g. mesh arrays) follows its owning ID until the
            // next non-DATA block. Never dereference an embedded address.
            b"DATA" if object_or_mesh && parts.is_some() => {
                hash.update(b"DATA");
                hash_bytes(&mut input, u64::from(size), &mut hash)?;
                skip = 0;
            }
            code @ (b"OB\0\0" | b"ME\0\0") => {
                if size == 0 || word(&block[20..24])? != 1 {
                    return None;
                }
                if parts.is_some() {
                    hash.update(code);
                    hash_bytes(&mut input, u64::from(size), &mut hash)?;
                    skip = 0;
                }
                if code == b"OB\0\0" {
                    objects += 1;
                } else {
                    meshes += 1;
                }
            }
            _ => (),
        }
        if &block[..4] != b"DATA" {
            object_or_mesh = matches!(&block[..4], b"OB\0\0" | b"ME\0\0");
        }
        input.seek_relative(skip).ok()?;
    }
    None
}

// AC1015 with a six-entry section table only. Validate header CRC,
// sentinel and non-overlapping byte ranges; no SDK, object decoding or XREF.
// https://github.com/LibreDWG/libredwg/blob/master/src/decode.c
fn drawing(
    mut file: &File,
    length: u64,
    out: &mut Snapshot,
    mut parts: Option<&mut Vec<Tag>>,
) -> Option<()> {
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
            if let Some(p) = parts.as_deref_mut() {
                p.push([0; 32]);
            }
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
        if let Some(p) = parts.as_deref_mut() {
            file.seek(std::io::SeekFrom::Start(start)).ok()?;
            let mut hash = Sha256::new();
            hash_bytes(&mut file, size, &mut hash)?;
            p.push(hash.finalize().into());
        }
        spans.push((start, end));
    }
    out.count("nonempty_sections", spans.len() as u32);
    Some(())
}
