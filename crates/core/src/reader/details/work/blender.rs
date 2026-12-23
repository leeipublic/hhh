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
struct Block<'a> {
    code: &'a [u8],
    dna: usize,
    count: usize,
    data: &'a [u8],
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
    blocks: &[Block<'a>],
    layouts: &[Layout<'_>],
    storage: &[u8],
    n: usize,
) -> Option<&'a [u8]> {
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
            || ptr(a.field(arr.data, &["size"])?)? != n as u64
            || a.field(arr.data, &["is_single"])? != [0]
        {
            return None;
        }
        let values = link(a.field(arr.data, &["*data"])?)?;
        if layouts.get(values.dna)?.name != "raw_data" || values.data.len() != 12 * n {
            return None;
        }
        positions = Some(values.data);
    }
    positions
}
fn positions<'a>(
    blocks: &[Block<'a>],
    layouts: &[Layout<'_>],
    mesh: &Layout<'_>,
    data: &[u8],
    n: usize,
) -> Option<&'a [u8]> {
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
        if points.count == n
            && points.data.len() == 12 * n
            && layouts.get(points.dna)?.name == "vec3f"
        {
            return Some(points.data);
        }
    }
    None
}

// Blender writes consecutive Zstandard frames followed by a skippable
// seek table. Both the input handle and total decoded bytes are bounded.
fn decode(mut file: &File) -> Option<Vec<u8>> {
    const LIMIT: u64 = super::super::MAX_INPUT;
    file.rewind().ok()?;
    let mut input = BufReader::new(file.take(LIMIT + 1));
    let mut data = Vec::new();
    fn collect(r: impl Read, data: &mut Vec<u8>) -> Option<()> {
        r.take(LIMIT + 1).read_to_end(data).ok()?;
        (data.len() as u64 <= LIMIT).then_some(())
    }
    let prefix = input.fill_buf().ok()?;
    if prefix.starts_with(b"\x28\xb5\x2f\xfd") {
        let mut z = zstd::stream::read::Decoder::with_buffer(input).ok()?;
        z.window_log_max(25).ok()?;
        collect(z, &mut data)?;
    } else if prefix.starts_with(b"\x1f\x8b\x08") {
        collect(flate2::bufread::MultiGzDecoder::new(input), &mut data)?;
    } else if prefix.starts_with(b"BLENDER") {
        collect(input, &mut data)?;
    } else {
        return None;
    }
    Some(data)
}

// BLO_core_blend_header.hh and BLO_core_bhead.hh. Version 1 uses
// 32-byte LargeBHead8 headers, with length after the old address.
pub(in crate::reader::details) fn read(file: &File, parts: &mut Vec<Tag>) -> Option<Measurements> {
    let data = decode(file)?;
    let (header, large) = if data.starts_with(b"BLENDER-v") {
        let version = data.get(9..12)?;
        if !version.iter().all(u8::is_ascii_digit) || !matches!(version[0], b'3'..=b'5') {
            return None;
        }
        (12, false)
    } else if data.starts_with(b"BLENDER17-01v05")
        && data.get(15..17)?.iter().all(u8::is_ascii_digit)
    {
        (17, true)
    } else {
        return None;
    };
    let mut cur = Cursor(data.get(header..)?);
    let mut dna_bytes = None;
    let mut blocks = vec![];
    let mut hash = Sha256::new();
    let (mut objects, mut meshes) = (0, 0);
    let mut owned = false;
    loop {
        if blocks.len() >= 200000 {
            return None;
        }
        let code = cur.take(4)?;
        let first = u32le(cur.take(4)?)?;
        let address = ptr(cur.take(8)?)?;
        let (dna, size, count) = if large {
            (
                first,
                usize::try_from(ptr(cur.take(8)?)?).ok()?,
                usize::try_from(ptr(cur.take(8)?)?).ok()?,
            )
        } else {
            (u32le(cur.take(4)?)?, first, u32le(cur.take(4)?)?)
        };
        let body = cur.take(size)?;
        if !size.is_multiple_of(4) && (code != b"DATA" || dna != 0) {
            return None;
        }
        if code == b"ENDB" {
            if size != 0 || !cur.0.is_empty() {
                return None;
            }
            break;
        }
        if code == b"DNA1" && (!body.starts_with(b"SDNANAME") || dna_bytes.replace(body).is_some())
        {
            return None;
        }
        if code != b"DATA" {
            owned = matches!(code, b"OB\0\0" | b"ME\0\0");
            if owned {
                if size == 0 || count != 1 {
                    return None;
                }
                if code == b"OB\0\0" {
                    objects += 1;
                } else {
                    meshes += 1;
                }
            }
        }
        if owned {
            hash.update(code);
            hash.update((size as u64).to_le_bytes());
            hash.update(body);
        }
        blocks.push(Block {
            code,
            dna,
            count,
            data: body,
            address,
        });
    }
    let raw = dna_bytes?;
    let mut out = Measurements::new();
    out.count("object_blocks", objects);
    out.count("mesh_blocks", meshes);
    if objects + meshes > 0 {
        parts.push(hash.finalize().into());
        if let Some(details) = measure(raw, &blocks) {
            details.apply(&mut out.counts, &mut out.work);
        }
    }
    Some(out)
}
fn measure(raw: &[u8], blocks: &[Block<'_>]) -> Option<Measurements> {
    let layouts = schema(raw)?;
    let id = layouts.iter().find(|l| l.name == "ID")?;
    let mut seen = BTreeSet::new();
    let mut out = Measurements::new();
    let mut totals = [0u64; 3];
    let mut available = 9000;
    for (i, b) in blocks.iter().enumerate() {
        if !matches!(b.code, b"OB\0\0" | b"ME\0\0") {
            continue;
        }
        let l = layouts.get(b.dna)?;
        let ob = b.code == b"OB\0\0";
        if l.name != if ob { "Object" } else { "Mesh" } || l.size != b.data.len() {
            return None;
        }
        let field = |names: &[&str]| l.field(b.data, names);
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
            let end = attached.iter().take_while(|v| v.code == b"DATA").count();
            let n = counts[0];
            if let Some(data) = positions(&attached[..end], &layouts, l, b.data, n) {
                let mesh_key = hash(
                    [
                        key.as_slice(),
                        &counts.map(|v| (v as u64).to_le_bytes()).concat(),
                    ]
                    .concat(),
                );
                out.add(Kind::Positions, mesh_key, floats(data, n * 3)?);
                if n <= available {
                    available -= n;
                    for (idx, vertex) in data.as_chunks::<12>().0.iter().enumerate() {
                        out.add(
                            Kind::Vertex,
                            hash([mesh_key.as_slice(), &(idx as u64).to_le_bytes()].concat()),
                            hash(vertex),
                        );
                    }
                }
            }
        }
    }
    for (name, n) in ["vertices", "edges", "faces"].into_iter().zip(totals) {
        out.count(name, n);
    }
    Some(out)
}
