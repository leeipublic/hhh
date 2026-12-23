//! Observed CLIP layer schema and 100% render tiles.
//! https://github.com/youichi-uda/clip-clai/blob/master/docs/clip-format-spec.md
use super::*;
use rusqlite::Connection;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
};

pub(in crate::reader::details) fn read(
    db: &Connection,
    file: &File,
    sql: u64,
    comparing: bool,
) -> Option<Measurements> {
    let root: i64 = db
        .query_row("SELECT CanvasRootFolder FROM Canvas", [], |r| r.get(0))
        .ok()?;
    let mut q=db.prepare("SELECT MainId,LayerUuid,LayerName,LayerOpacity,LayerVisibility,LayerComposite,LayerOffsetX,LayerOffsetY,LayerFirstChildIndex,LayerNextIndex,LayerFolder FROM Layer LIMIT 1801").ok()?;
    let mut rows = q.query([]).ok()?;
    let mut out = Measurements::new();
    let mut tree = BTreeMap::new();
    let mut ids = BTreeSet::new();
    while let Some(r) = rows.next().ok()? {
        let n = |i: usize| r.get::<_, i64>(i).ok();
        let i = n(0)?;
        let raw = r.get::<_, String>(1).ok()?;
        // CSP uses 10-4-4-4-10, unlike conventional 8-4-4-4-12 IDs.
        let id = uuid(&raw).or_else(|| {
            let parts: Vec<_> = raw.split('-').collect();
            if !parts.iter().map(|p| p.len()).eq([10, 4, 4, 4, 10])
                || !parts
                    .iter()
                    .all(|s| s.bytes().all(|c| c.is_ascii_hexdigit()))
                || raw.bytes().all(|c| matches!(c, b'0' | b'-'))
            {
                return None;
            }
            Some(hash(raw.to_ascii_lowercase()))
        })?;
        let (child, next, folder) = (n(8)?, n(9)?, n(10)? & 1 != 0);
        if i <= 0
            || tree.len() >= 1800
            || !ids.insert(id)
            || tree.insert(i, (id, child, next, folder)).is_some()
            || (!folder && child != 0)
        {
            return None;
        }
        if i == root {
            if next != 0 || !folder {
                return None;
            }
            continue;
        }
        let opacity = n(3)?;
        if !(0..=256).contains(&opacity) {
            return None;
        }
        out.add(Kind::Layer, id, id);
        out.add(Kind::Name, id, hash(r.get::<_, String>(2).ok()?));
        out.add(Kind::Opacity, id, hash(opacity.to_le_bytes()));
        out.add(Kind::Visible, id, hash([(n(4)? & 1) as u8]));
        out.add(Kind::BlendMode, id, hash(n(5)?.to_le_bytes()));
        out.add(
            Kind::Offset,
            id,
            hash([n(6)?.to_le_bytes(), n(7)?.to_le_bytes()].concat()),
        );
    }
    let mut stack = vec![(root, [0; 32])];
    let mut seen = BTreeSet::new();
    let mut leaves = BTreeMap::new();
    while let Some((i, parent)) = stack.pop() {
        if !seen.insert(i) {
            return None;
        }
        let &(id, child, next, folder) = tree.get(&i)?;
        if i != root {
            out.add(Kind::Parent, id, parent);
        }
        if !folder {
            leaves.insert(i, id);
        }
        if next != 0 {
            stack.push((next, parent));
        }
        if child != 0 {
            stack.push((child, id));
        }
    }
    if tree.len() != seen.len() {
        return None;
    }
    out.work.0.entry(Kind::Layer).or_default();
    out.count("layers", (tree.len() - 1) as u64);
    if comparing && let Some(render) = renders(db, file, sql, &leaves) {
        for (id, value) in render {
            out.add(Kind::Render, id, value);
        }
    }
    Some(out)
}

// Resolve only internal database links. Compare decoded base tiles, never
// compressed bytes, thumbnail caches, folder composites or mask bitmaps.
fn renders(
    db: &Connection,
    mut file: &File,
    sql: u64,
    leaves: &BTreeMap<i64, Tag>,
) -> Option<Vec<(Tag, Tag)>> {
    let tables:i64=db.query_row("SELECT count(*) FROM sqlite_schema WHERE type='table' AND rootpage>0 AND name IN ('Offscreen','Mipmap','MipmapInfo')",[],|r|r.get(0)).ok()?;
    if tables != 3 {
        return None;
    }
    let mut q=db.prepare("SELECT l.MainId,o.BlockData FROM Layer l JOIN Mipmap m ON m.MainId=l.LayerRenderMipmap AND m.LayerId=l.MainId JOIN MipmapInfo i ON i.MainId=m.BaseMipmapInfo AND i.LayerId=l.MainId JOIN Offscreen o ON o.MainId=i.Offscreen AND o.LayerId=l.MainId WHERE i.ThisScale=100 LIMIT 1801").ok()?;
    let mut rows = q.query([]).ok()?;
    let mut wanted = BTreeMap::new();
    let mut seen = BTreeSet::new();
    while let Some(r) = rows.next().ok()? {
        let i = r.get::<_, i64>(0).ok()?;
        if let Some(id) = leaves.get(&i) {
            let key = r.get::<_, Vec<u8>>(1).ok()?;
            if key.len() != 40 || !seen.insert(i) || wanted.insert(key, *id).is_some() {
                return None;
            }
        }
    }
    let mut p = 80;
    // Bound decoding even for multi-layer canvases. Keep structural data
    // when only a subset of layer renders fits.
    let mut budget = 512 * 1024 * 1024;
    let mut result = Vec::new();
    // The enclosing reader already checked the entire chunk chain.
    while p < sql {
        file.seek(SeekFrom::Start(p)).ok()?;
        let mut header = [0; 72];
        file.read_exact(&mut header).ok()?;
        let n = u64::from_be_bytes(header[8..16].try_into().ok()?);
        p = p.checked_add(n.checked_add(16)?)?;
        if n < 56 || p > sql || &header[..8] != b"CHNKExta" || header[16..24] != 40u64.to_be_bytes()
        {
            return None;
        }
        if let Some(id) = wanted.get(&header[24..64]) {
            if header[64..72] != (n - 56).to_be_bytes() {
                return None;
            }
            let data = std::io::BufReader::new(file.take(n - 56));
            if let Some(t) = tiles(data, &mut budget) {
                result.push((*id, t));
            }
        }
    }
    Some(result)
}
fn tiles(mut d: impl Read, budget: &mut usize) -> Option<Tag> {
    let word = |d: &[u8]| Some(u32::from_be_bytes(d.get(..4)?.try_into().ok()?) as usize);
    let start: Vec<u8> = "BlockDataBeginChunk"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    let end: Vec<u8> = "BlockDataEndChunk"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    let mut digest = Sha256::new();
    let mut index = 0;
    let mut block = Vec::new();
    let mut plain = Vec::new();
    let mut z = flate2::Decompress::new(true);
    loop {
        let mut head = [0; 8];
        d.read_exact(&mut head).ok()?;
        if word(&head[4..])? != 19 {
            return (index > 0 && word(&head)? == 11).then(|| digest.finalize().into());
        }
        let len = word(&head)?;
        // One tile expands to at most 320 KiB. Reject implausible inputs
        // before allocation, independently of the layer's total size.
        if !(104..=1024 * 1024).contains(&len) {
            return None;
        }
        block.resize(len, 0);
        d.read_exact(&mut block[8..]).ok()?;
        if block[8..46] != start || !block.ends_with(&end) || word(&block[46..])? != index {
            return None;
        }
        index += 1;
        let size = word(&block[50..])?;
        if !matches!(size, 65536 | 327680) {
            return None;
        }
        digest.update(&block[46..66]);
        match word(&block[62..])? {
            0 if block.len() == 104 => (),
            1 if block.len() >= 112 => {
                let n = block.len() - 112;
                if word(&block[66..])? != n + 4
                    || u32::from_le_bytes(block[70..74].try_into().ok()?) as usize != n
                {
                    return None;
                }
                *budget = budget.checked_sub(size)?;
                z.reset(true);
                plain.resize(size + 1, 0);
                let status = z
                    .decompress(
                        &block[74..74 + n],
                        &mut plain,
                        flate2::FlushDecompress::Finish,
                    )
                    .ok()?;
                if status != flate2::Status::StreamEnd
                    || z.total_out() != size as u64
                    || z.total_in() != n as u64
                {
                    return None;
                }
                digest.update(&plain[..size]);
            }
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tiles;
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    fn tile(pixel: u8, compression: Compression, truncate: bool) -> Vec<u8> {
        let mut z = ZlibEncoder::new(Vec::new(), compression);
        let mut pixels = vec![0; 65536];
        pixels[0] = pixel;
        z.write_all(&pixels).unwrap();
        let mut encoded = z.finish().unwrap();
        if truncate {
            encoded.pop();
        }
        let n = encoded.len() as u32;
        let mut data = (112 + n).to_be_bytes().to_vec();
        data.extend(19u32.to_be_bytes());
        data.extend(
            "BlockDataBeginChunk"
                .encode_utf16()
                .flat_map(u16::to_be_bytes),
        );
        data.extend(
            [0, 65536, 256, 256, 1, n + 4]
                .into_iter()
                .flat_map(u32::to_be_bytes),
        );
        data.extend(n.to_le_bytes());
        data.extend(encoded);
        data.extend(17u32.to_be_bytes());
        data.extend(
            "BlockDataEndChunk"
                .encode_utf16()
                .flat_map(u16::to_be_bytes),
        );
        data.extend(11u32.to_be_bytes());
        data.extend(0u32.to_be_bytes());
        data
    }
    #[test]
    fn streaming_tiles_check_each_frame_and_bound_the_whole_layer() {
        let mut first = tile(1, Compression::fast(), false);
        first.truncate(first.len() - 8);
        let mut second = tile(2, Compression::fast(), false);
        second[46..50].copy_from_slice(&1u32.to_be_bytes());
        first.extend(second);
        let mut budget = 2 * 65536;
        assert!(tiles(first.as_slice(), &mut budget).is_some());
        assert_eq!(budget, 0);
        assert!(tiles(first.as_slice(), &mut 65536).is_none());
        first[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(tiles(first.as_slice(), &mut 65536).is_none());
    }
    #[test]
    fn rendered_layer_requires_complete_pixels_and_ignores_recompression() {
        let first = tile(1, Compression::fast(), false);
        let mut budget = 3 * 65536;
        let before = tiles(first.as_slice(), &mut budget).unwrap();
        assert_eq!(
            tiles(tile(1, Compression::none(), false).as_slice(), &mut budget),
            Some(before)
        );
        assert_ne!(
            tiles(tile(2, Compression::fast(), false).as_slice(), &mut budget).unwrap(),
            before
        );
        assert_eq!(budget, 0);
        assert!(tiles(first.as_slice(), &mut budget).is_none());
        assert!(tiles(tile(1, Compression::fast(), true).as_slice(), &mut 65536).is_none());
    }
}
