//! Resolve field offsets from each file's SDNA, including legacy on-disk
//! spellings. Only match old-address tokens to DATA in this same mesh.
//! https://developer.blender.org/docs/features/core/dna/
use super::*;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{BufRead, BufReader, Read, Seek},
};
fn u32le(d: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(d.get(..4)?.try_into().ok()?) as usize)
}
fn ptr(d: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(d.try_into().ok()?))
}
fn cstr(d: &[u8]) -> Option<&[u8]> {
    d.get(..d.iter().position(|&v| v == 0)?)
}
struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }
    fn short(&mut self) -> Option<usize> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?) as usize)
    }
    fn align(&mut self) -> Option<()> {
        self.take(self.0.len() % 4)?;
        Some(())
    }
    fn count(&mut self, label: &[u8]) -> Option<usize> {
        if self.take(4)? != label {
            return None;
        }
        u32le(self.take(4)?).filter(|&n| n <= 65535)
    }
    fn names(&mut self, label: &[u8]) -> Option<Vec<&'a str>> {
        let mut result = vec![];
        for _ in 0..self.count(label)? {
            let name = cstr(self.0)?;
            if name.is_empty() || name.len() > 256 {
                return None;
            }
            result.push(std::str::from_utf8(name).ok()?);
            self.take(name.len() + 1)?;
        }
        self.align()?;
        Some(result)
    }
}
struct Layout<'a> {
    name: &'a str,
    size: usize,
    fields: BTreeMap<&'a str, (usize, usize)>,
}
impl Layout<'_> {
    fn field<'a>(&self, d: &'a [u8], names: &[&str]) -> Option<&'a [u8]> {
        let &(a, b) = names.iter().find_map(|k| self.fields.get(k))?;
        d.get(a..b)
    }
}
fn width(name: &str, size: usize) -> Option<usize> {
    let mut width = if name.contains('*') { 8 } else { size };
    for part in name.split('[').skip(1) {
        width = width.checked_mul(part.strip_suffix(']')?.parse().ok()?)?;
    }
    Some(width)
}
fn schema(raw: &[u8]) -> Option<Vec<Layout<'_>>> {
    if raw.len() > 8 * 1024 * 1024 || !raw.len().is_multiple_of(4) {
        return None;
    }
    let mut cur = Cursor(raw.strip_prefix(b"SDNA")?);
    let names = cur.names(b"NAME")?;
    let types = cur.names(b"TYPE")?;
    if cur.take(4)? != b"TLEN" {
        return None;
    }
    let lens = (0..types.len())
        .map(|_| cur.short())
        .collect::<Option<Vec<_>>>()?;
    cur.align()?;
    let mut layouts = vec![];
    for _ in 0..cur.count(b"STRC")? {
        let ty = cur.short()?;
        let name = *types.get(ty)?;
        let size = *lens.get(ty)?;
        let mut fields = BTreeMap::new();
        let mut pos = 0usize;
        let keep = matches!(
            name,
            "Object"
                | "Mesh"
                | "ID"
                | "CustomData"
                | "CustomDataLayer"
                | "Attribute"
                | "AttributeStorage"
                | "AttributeArray"
        );
        let n = cur.short()?;
        if n > 4096 {
            return None;
        }
        for _ in 0..n {
            let w = *lens.get(cur.short()?)?;
            let key = *names.get(cur.short()?)?;
            if keep {
                let end = pos.checked_add(width(key, w)?)?;
                if end > size || fields.insert(key, (pos, end)).is_some() {
                    return None;
                }
                pos = end;
            }
        }
        if keep && pos != size {
            return None;
        }
        layouts.push(Layout { name, size, fields });
    }
    Some(layouts)
}
struct Block {
    code: [u8; 4],
    dna: usize,
    count: usize,
    data: Vec<u8>,
    size: usize,
    offset: u64,
    address: u64,
}
fn floats(d: &[u8], n: usize) -> Option<Tag> {
    if d.len() != n * 4
        || d.as_chunks::<4>()
            .0
            .iter()
            .any(|v| !f32::from_le_bytes(*v).is_finite())
    {
        return None;
    }
    Some(hash(d))
}

// Blender 5 AttributeStorage: follow only the local, dense point-domain
// Float3 "position" array. Storage type, length and ownership must agree.
// https://github.com/blender/blender/blob/main/source/blender/makesdna/DNA_attribute_types.h
fn attribute_positions<'a>(
    blocks: &'a [Block],
    layouts: &[Layout<'_>],
    storage: &[u8],
    n: usize,
) -> Option<&'a Block> {
    let layout = layouts
        .iter()
        .find(|l| l.name == "AttributeStorage" && l.size == storage.len())?;
    let by_address: BTreeMap<_, _> = blocks
        .iter()
        .filter(|b| b.address != 0)
        .map(|b| (b.address, b))
        .collect();
    let link = |d: &[u8]| by_address.get(&ptr(d)?).copied();
    let attributes = link(layout.field(storage, &["*dna_attributes"])?)?;
    let item = layouts.get(attributes.dna)?;
    if item.name != "Attribute"
        || item.size == 0
        || attributes.count > 1024
        || attributes.count != u32le(layout.field(storage, &["dna_attributes_num"])?)?
        || attributes.data.len() != item.size * attributes.count
    {
        return None;
    }
    let mut positions = None;
    for raw in attributes.data.chunks_exact(item.size) {
        let name = link(item.field(raw, &["*name"])?)?;
        if name.data != b"position\0" {
            continue;
        }
        if positions.is_some()
            || item.field(raw, &["data_type"])? != 7u16.to_le_bytes()
            || item.field(raw, &["domain"])? != [0]
            || item.field(raw, &["storage_type"])? != [0]
        {
            return None;
        }
        let arr = link(item.field(raw, &["*data"])?)?;
        let a = layouts.get(arr.dna)?;
        if a.name != "AttributeArray"
            || arr.count != 1
            || arr.data.len() != a.size
            || ptr(a.field(&arr.data, &["size"])?)? != n as u64
            || a.field(&arr.data, &["is_single"])? != [0]
        {
            return None;
        }
        let values = link(a.field(&arr.data, &["*data"])?)?;
        if layouts.get(values.dna)?.name != "raw_data" || values.size != 12 * n {
            return None;
        }
        positions = Some(values);
    }
    positions
}
fn positions<'a>(
    blocks: &'a [Block],
    layouts: &[Layout<'_>],
    mesh: &Layout<'_>,
    data: &[u8],
    n: usize,
) -> Option<&'a Block> {
    // Writer scratch addresses can recur in distinct meshes. Only resolve
    // unambiguous links within this owner's contiguous DATA records.
    let mut addresses = BTreeSet::new();
    if blocks
        .iter()
        .any(|b| b.address != 0 && !addresses.insert(b.address))
    {
        return None;
    }
    // Blender 4.5 already declares this field, but may leave it empty
    // and still store positions in CustomData.
    if let Some(storage) = mesh.field(data, &["attribute_storage"])
        && let Some(values) = attribute_positions(blocks, layouts, storage, n)
    {
        return Some(values);
    }
    let custom = layouts.iter().find(|l| l.name == "CustomData")?;
    let v = mesh.field(data, &["vdata", "vert_data"])?;
    let token = ptr(custom.field(v, &["*layers"])?)?;
    let b = blocks.iter().find(|b| b.address == token && token != 0)?;
    let l = layouts.get(b.dna)?;
    if l.name != "CustomDataLayer"
        || l.size == 0
        || b.count > 1024
        || b.count != u32le(custom.field(v, &["totlayer"])?)?
        || b.data.len() != b.count * l.size
    {
        return None;
    }
    for layer in b.data.chunks_exact(l.size) {
        if cstr(l.field(layer, &["name[68]", "name[64]"])?)? != b"position"
            || u32le(l.field(layer, &["type"])?)? != 48
        {
            continue;
        }
        let key = ptr(l.field(layer, &["*data"])?)?;
        let points = blocks.iter().find(|b| b.address == key && key != 0)?;
        if points.count == n && points.size == 12 * n && layouts.get(points.dna)?.name == "vec3f" {
            return Some(points);
        }
    }
    None
}

// The DNA directory follows the data. Keep small metadata and a bounded
// cache of potential Float3 arrays. Larger arrays can be replayed in file
// order after resolving the local pointers. No spool file or source paths.
const LIMIT: u64 = super::super::BLEND_LIMIT;
fn stream(mut file: &File) -> Option<Box<dyn Read + '_>> {
    file.rewind().ok()?;
    let mut input = BufReader::with_capacity(128 << 10, file.take(LIMIT + 1));
    let prefix = input.fill_buf().ok()?;
    if prefix.starts_with(b"\x28\xb5\x2f\xfd") {
        let mut z = zstd::stream::read::Decoder::with_buffer(input).ok()?;
        z.window_log_max(25).ok()?;
        Some(Box::new(z))
    } else if prefix.starts_with(b"\x1f\x8b\x08") {
        Some(Box::new(flate2::bufread::MultiGzDecoder::new(input)))
    } else if prefix.starts_with(b"BLENDER") {
        Some(Box::new(input))
    } else {
        None
    }
}

fn consume(input: &mut impl Read, mut bytes: usize, mut hash: Option<&mut Sha256>) -> Option<()> {
    let mut buf = [0; 65536];
    while bytes > 0 {
        if crate::reader::cancelled() {
            return None;
        }
        let n = bytes.min(buf.len());
        input.read_exact(&mut buf[..n]).ok()?;
        if let Some(h) = &mut hash {
            h.update(&buf[..n]);
        }
        bytes -= n;
    }
    Some(())
}

// BLO_core_blend_header.hh and BLO_core_bhead.hh. Version 1 uses
// 32-byte LargeBHead8 headers, with length after the old address.
pub(in crate::reader::details) fn read(
    file: &File,
    parts: &mut Vec<Tag>,
    points: Option<&mut Vec<Points>>,
) -> Option<Measurements> {
    let mut input = BufReader::with_capacity(128 << 10, stream(file)?).take(LIMIT + 1);
    let mut header = [0; 17];
    input.read_exact(&mut header[..12]).ok()?;
    let large = if header.starts_with(b"BLENDER-v") {
        let version = &header[9..12];
        if !version.iter().all(u8::is_ascii_digit) || !matches!(version[0], b'3'..=b'5') {
            return None;
        }
        false
    } else {
        input.read_exact(&mut header[12..]).ok()?;
        if !header.starts_with(b"BLENDER17-01v05") || !header[15..].iter().all(u8::is_ascii_digit) {
            return None;
        }
        true
    };
    let mut dna_bytes: Option<Vec<u8>> = None;
    let mut blocks = vec![];
    let mut digest = Sha256::new();
    let (mut objects, mut meshes) = (0, 0);
    let mut owner = None;
    let mut metadata = 16 << 20;
    let mut cache = 32 << 20;
    for _ in 0..200_000 {
        let mut h = [0; 32];
        input
            .read_exact(&mut h[..if large { 32 } else { 24 }])
            .ok()?;
        let code: [u8; 4] = h[..4].try_into().ok()?;
        let first = u32le(&h[4..])?;
        let address = ptr(&h[8..16])?;
        let (dna, size, count) = if large {
            (
                first,
                usize::try_from(ptr(&h[16..24])?).ok()?,
                usize::try_from(ptr(&h[24..])?).ok()?,
            )
        } else {
            (u32le(&h[16..])?, first, u32le(&h[20..])?)
        };
        if size as u64 >= input.limit()
            || (!size.is_multiple_of(4) && (&code != b"DATA" || dna != 0))
        {
            return None;
        }
        let offset = LIMIT + 1 - input.limit();
        match &code {
            b"ENDB" => {
                // Force the decoder through the final frame and checksum.
                if size != 0 || input.read(&mut [0]).ok()? != 0 {
                    return None;
                }
                drop(input);
                let raw = dna_bytes?;
                let mut out = Measurements::new();
                out.count("object_blocks", objects);
                out.count("mesh_blocks", meshes);
                if objects + meshes > 0 {
                    parts.push(digest.finalize().into());
                    if let Some(details) = measure(&raw, &blocks, file, points) {
                        details.apply(&mut out.counts, &mut out.work);
                    }
                }
                return Some(out);
            }
            b"DNA1" => {
                if dna_bytes.is_some() || size > 8 << 20 {
                    return None;
                }
                let mut raw = vec![0; size];
                input.read_exact(&mut raw).ok()?;
                if !raw.starts_with(b"SDNANAME") {
                    return None;
                }
                dna_bytes = Some(raw);
                owner = None;
                continue;
            }
            b"OB\0\0" | b"ME\0\0" => {
                if size == 0 || count != 1 {
                    return None;
                }
                let mesh = &code == b"ME\0\0";
                if mesh {
                    meshes += 1;
                } else {
                    objects += 1;
                }
                owner = Some(mesh);
            }
            b"DATA" => (),
            _ => owner = None,
        }
        let Some(mesh) = owner else {
            consume(&mut input, size, None)?;
            continue;
        };
        digest.update(code);
        digest.update((size as u64).to_le_bytes());
        if !mesh && &code == b"DATA" {
            consume(&mut input, size, Some(&mut digest))?;
            continue;
        }
        let keep = if size <= 256 << 10 && size <= metadata {
            metadata -= size;
            true
        } else if points.is_some() && size.is_multiple_of(12) && size <= cache {
            cache -= size;
            true
        } else {
            false
        };
        let mut data = vec![];
        if keep {
            data.resize(size, 0);
            input.read_exact(&mut data).ok()?;
            digest.update(&data);
        } else {
            consume(&mut input, size, Some(&mut digest))?;
        }
        blocks.push(Block {
            code,
            dna,
            count,
            address,
            offset,
            size,
            data,
        });
    }
    None
}
fn measure(
    raw: &[u8],
    blocks: &[Block],
    file: &File,
    points: Option<&mut Vec<Points>>,
) -> Option<Measurements> {
    let layouts = schema(raw)?;
    let id = layouts.iter().find(|l| l.name == "ID")?;
    let mut seen = BTreeSet::new();
    let mut out = Measurements::new();
    let mut totals = [0u64; 3];
    let mut arrays = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if !matches!(&b.code, b"OB\0\0" | b"ME\0\0") {
            continue;
        }
        let l = layouts.get(b.dna)?;
        let ob = &b.code == b"OB\0\0";
        if l.name != if ob { "Object" } else { "Mesh" } || l.size != b.data.len() {
            return None;
        }
        let field = |names: &[&str]| l.field(&b.data, names);
        let ident = field(&["id"])?;
        if ident.len() != id.size || ptr(id.field(ident, &["*lib"])?)? != 0 {
            return None;
        }
        let name = cstr(id.field(ident, &["name[66]", "name[258]"])?)?;
        let key = hash(name);
        if !name.starts_with(&b.code[..2])
            || name.len() <= 2
            || !seen.insert(key)
            || seen.len() > 3000
        {
            return None;
        }
        if ob {
            out.add(Kind::Location, key, floats(field(&["loc[3]"])?, 3)?);
            out.add(
                Kind::Scale,
                key,
                floats(field(&["size[3]", "scale[3]"])?, 3)?,
            );
            let mode = i16::from_le_bytes(field(&["rotmode"])?.try_into().ok()?);
            let value = match mode {
                0 => floats(field(&["quat[4]"])?, 4)?,
                1..=6 => floats(field(&["rot[3]"])?, 3)?,
                -1 => hash(
                    [
                        floats(field(&["rotAxis[3]"])?, 3)?,
                        floats(field(&["rotAngle"])?, 1)?,
                    ]
                    .concat(),
                ),
                _ => return None,
            };
            out.add(
                Kind::Rotation,
                hash([key.as_slice(), &mode.to_le_bytes()].concat()),
                value,
            );
        } else {
            let mut counts = [0; 3];
            for (j, names) in [
                ["totvert", "verts_num"],
                ["totedge", "edges_num"],
                ["totpoly", "faces_num"],
            ]
            .iter()
            .enumerate()
            {
                counts[j] = u32le(field(names)?)?;
                if counts[j] > 100_000_000 {
                    return None;
                }
                totals[j] += counts[j] as u64;
            }
            let attached = &blocks[i + 1..];
            let end = attached.iter().take_while(|v| &v.code == b"DATA").count();
            let n = counts[0];
            if let Some(data) = positions(&attached[..end], &layouts, l, &b.data, n) {
                let mesh_key = hash(
                    [
                        key.as_slice(),
                        &counts.map(|v| (v as u64).to_le_bytes()).concat(),
                    ]
                    .concat(),
                );
                if n > 0 {
                    arrays.push((mesh_key, data));
                }
            }
        }
    }
    if let Some(points) = points {
        let mut complete = vec![];
        summarize(file, &arrays, &mut out, &mut complete)?;
        *points = complete;
    }
    for (name, n) in ["vertices", "edges", "faces"].into_iter().zip(totals) {
        out.count(name, n);
    }
    Some(out)
}

// The mesh key already binds name and topology counts. Array order supplies
// the index. Pack 128-bit comparison tags rather than two JSON byte arrays
// for every vertex. They are keyed in the parent before being stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::reader::details) struct Points {
    mesh: Tag,
    stride: usize,
    #[serde(with = "packed")]
    tags: Vec<u8>,
}
mod packed {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(tags: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(tags))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let bytes = STANDARD
            .decode(String::deserialize(d)?)
            .map_err(serde::de::Error::custom)?;
        if bytes.is_empty() || !bytes.len().is_multiple_of(16) || bytes.len() > 16 * super::SLOTS {
            return Err(serde::de::Error::custom("invalid point tags"));
        }
        Ok(bytes)
    }
}
impl Points {
    pub(in crate::reader::details) fn protect(&mut self, f: impl Fn(Tag) -> Tag) {
        self.mesh = f(self.mesh);
        for tag in self.tags.as_chunks_mut::<16>().0 {
            let mut input = [0; 32];
            input[..16].copy_from_slice(tag);
            input[16..].copy_from_slice(b"hhh:blend:points");
            tag.copy_from_slice(&f(input)[..16]);
        }
    }
}
pub(in crate::reader::details) fn compare(before: &[Points], after: &[Points], out: &mut Changes) {
    let old: BTreeMap<_, _> = before.iter().map(|p| (p.mesh, p)).collect();
    for p in after {
        if let Some(q) = old.get(&p.mesh)
            && q.stride == p.stride
            && q.tags.len() == p.tags.len()
        {
            let name = if p.stride == 1 {
                "vertex_positions_changed"
            } else {
                out.insert("vertex_group_size", p.stride as i64);
                "vertex_groups_changed"
            };
            *out.entry(name).or_default() += p
                .tags
                .as_chunks::<16>()
                .0
                .iter()
                .zip(q.tags.as_chunks::<16>().0)
                .filter(|(a, b)| a != b)
                .count() as i64;
        }
    }
}

// At most 5.12 MB of Base64, leaving room in both 8 MiB envelopes
// for 9000 object features, mesh ids, headers and encryption overhead.
const SLOTS: usize = 240_000;
fn summarize(
    file: &File,
    arrays: &[(Tag, &Block)],
    out: &mut Measurements,
    points: &mut Vec<Points>,
) -> Option<()> {
    let mut stride = 1;
    while arrays
        .iter()
        .map(|(_, b)| (b.size / 12).div_ceil(stride))
        .sum::<usize>()
        > SLOTS
    {
        stride *= 2;
    }
    // Use remaining slots for smaller meshes in a mixed scene. Sort by
    // stable key for ties, then read the arrays in file order as before.
    let mut spare = SLOTS
        - arrays
            .iter()
            .map(|(_, b)| (b.size / 12).div_ceil(stride))
            .sum::<usize>();
    let mut exact = BTreeSet::new();
    if stride > 1 {
        let mut sizes: Vec<_> = arrays.iter().map(|(k, b)| (b.size / 12, *k)).collect();
        sizes.sort_unstable();
        for (n, k) in sizes {
            let extra = n - n.div_ceil(stride);
            if extra > spare {
                break;
            }
            spare -= extra;
            exact.insert(k);
        }
    }
    let mut replay = None;
    let mut pos = 0u64;
    let mut buf = vec![0; 12 * 8192];
    for &(mesh, b) in arrays {
        let stride = if exact.contains(&mesh) { 1 } else { stride };
        let mut cached = b.data.as_slice();
        let input: &mut dyn Read = if cached.len() == b.size {
            &mut cached
        } else {
            // Mesh DATA ranges are disjoint and in file order, so even
            // multiple cache misses require only one forward replay.
            if replay.is_none() {
                replay = Some(stream(file)?);
            }
            let r = replay.as_mut()?;
            consume(r, b.offset.checked_sub(pos)? as usize, None)?;
            pos = b.offset + b.size as u64;
            r
        };
        let mut digest = Sha256::new();
        let mut tags = Vec::with_capacity(16 * (b.size / 12).div_ceil(stride));
        let mut remaining = b.size;
        while remaining > 0 {
            if crate::reader::cancelled() {
                return None;
            }
            let n = remaining.min(buf.len());
            let chunk = &mut buf[..n];
            input.read_exact(chunk).ok()?;
            if chunk
                .as_chunks::<4>()
                .0
                .iter()
                .any(|v| !f32::from_le_bytes(*v).is_finite())
            {
                return None;
            }
            digest.update(&*chunk);
            for group in chunk.chunks(stride * 12) {
                tags.extend_from_slice(&hash(group)[..16]);
            }
            remaining -= n;
        }
        out.add(Kind::Positions, mesh, digest.finalize().into());
        points.push(Points { mesh, stride, tags });
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_points_replay_in_order_and_protect_the_last_partial_group() {
        use std::io::Write;
        let file = tempfile::tempfile().unwrap();
        let n = SLOTS + 1;
        let mut bytes = vec![0; n * 12];
        let small = Block {
            code: *b"DATA",
            dna: 0,
            count: 1,
            data: vec![0; 12],
            size: 12,
            offset: 0,
            address: 1,
        };
        let large = Block {
            data: Vec::new(),
            size: bytes.len(),
            offset: 12,
            count: n,
            address: 2,
            ..small
        };
        let capture = |data: &[u8]| {
            let mut w = &file;
            w.rewind().unwrap();
            w.write_all(b"BLENDER-v405").unwrap();
            w.write_all(data).unwrap();
            let mut sets = vec![];
            summarize(
                &file,
                &[([0; 32], &small), ([1; 32], &large)],
                &mut Measurements::new(),
                &mut sets,
            )
            .unwrap();
            assert_eq!(sets[0].stride, 1);
            assert_eq!(sets[1].stride, 2);
            let raw = sets[1].tags[..16].to_vec();
            for p in &mut sets {
                p.protect(hash);
            }
            assert_ne!(&sets[1].tags[..16], raw);
            let payload = serde_json::to_vec(&sets).unwrap();
            assert!(payload.len() < crate::reader::CAP);
            serde_json::from_slice::<Vec<Points>>(&payload).unwrap()
        };
        let old = capture(&bytes);
        bytes[0] = 1;
        bytes[12] = 1;
        bytes[(n - 1) * 12] = 1;
        let mut new = capture(&bytes);
        let mut diff = Changes::new();
        compare(&old, &new, &mut diff);
        assert_eq!(diff["vertex_positions_changed"], 0);
        assert_eq!(diff["vertex_groups_changed"], 2);
        new[1].stride *= 2;
        diff.clear();
        compare(&old, &new, &mut diff);
        assert!(!diff.contains_key("vertex_groups_changed"));
    }
}
