//! AC1015 directory and AC1018–AC1032 structured drawings. Open Design Specification for .dwg files §§2, 20, 23.
//! Count fixed entity records, including block definitions, not instances
//! visible in the current viewport. Compare geometry only at equal handles.
use super::*;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Seek},
};

fn crc(bytes: &[u8]) -> u16 {
    let mut c = 0xc0c1u16;
    for b in bytes {
        c ^= u16::from(*b);
        for _ in 0..8 {
            c = (c >> 1) ^ if c & 1 != 0 { 0xa001 } else { 0 }
        }
    }
    c
}
fn modular(d: &mut &[u8], signed: bool) -> Option<i64> {
    let mut n = 0;
    for s in (0..56).step_by(7) {
        let (&v, rest) = d.split_first()?;
        *d = rest;
        if v < 128 && signed && v & 64 != 0 {
            return Some(-(n | (i64::from(v & 63) << s)));
        }
        n |= i64::from(v & 127) << s;
        if v < 128 {
            return Some(n);
        }
    }
    None
}
struct Bits<'a> {
    raw: &'a [u8],
    at: usize,
    limit: usize,
}
impl Bits<'_> {
    fn read(&mut self, n: usize) -> Option<u64> {
        if n > 64 || self.at + n > self.limit {
            return None;
        }
        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | u64::from((self.raw[self.at / 8] >> (7 - self.at % 8)) & 1);
            self.at += 1;
        }
        Some(v)
    }
    fn little(&mut self, n: usize) -> Option<u64> {
        let mut v = 0;
        for i in 0..n {
            v |= self.read(8)? << (8 * i)
        }
        Some(v)
    }
    fn short(&mut self) -> Option<u64> {
        match self.read(2)? {
            0 => self.little(2),
            1 => self.read(8),
            2 => Some(0),
            _ => Some(256),
        }
    }
    fn double(&mut self) -> Option<u64> {
        match self.read(2)? {
            0 => self.little(8),
            1 => Some(1f64.to_bits()),
            2 => Some(0),
            _ => None,
        }
    }
    fn point(&mut self) -> Option<[u64; 3]> {
        Some([self.double()?, self.double()?, self.double()?])
    }
    fn defaulted(&mut self, d: u64) -> Option<u64> {
        match self.read(2)? {
            0 => Some(d),
            1 => Some((d & 0xffffffff00000000) | self.little(4)?),
            2 => Some((d & 0xffff000000000000) | (self.little(2)? << 32) | self.little(4)?),
            _ => self.little(8),
        }
    }
    fn geometry(&mut self, ty: u64, key: Tag, out: &mut Measurements) -> Option<()> {
        // Skip bounded EED and optional preview without interpreting either.
        loop {
            let len = self.short()? as usize;
            if len == 0 {
                break;
            }
            let handle = self.read(8)? as usize;
            if handle > 8 {
                return None;
            }
            self.at += (len + handle) * 8;
        }
        if self.read(1)? != 0 {
            return None;
        }
        self.read(2)?;
        match self.read(2)? {
            0 => self.read(32)?,
            1 => self.read(8)?,
            2 => 0,
            _ => return None,
        };
        self.read(1)?;
        self.short()?;
        self.double()?;
        self.read(4)?;
        self.short()?;
        self.read(8)?;
        let mut features = vec![];
        if ty == 19 {
            let xy = self.read(1)? == 1;
            let mut ends = [0; 6];
            for pair in ends
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .take(if xy { 2 } else { 3 })
            {
                pair[0] = self.little(8)?;
                pair[1] = self.defaulted(pair[0])?;
            }
            features.push((Kind::Line, coords(&ends)?));
        } else {
            features.push((Kind::Center, coords(&self.point()?)?));
            let r = self.double()?;
            if f64::from_bits(r) <= 0. {
                return None;
            }
            features.push((Kind::Radius, coords(&[r])?));
        }
        if self.read(1)? == 0 {
            self.double()?;
        }
        if self.read(1)? == 0 {
            self.point()?;
        }
        if ty == 17 {
            features.push((Kind::Angle, coords(&[self.double()?, self.double()?])?));
        }
        if self.at != self.limit {
            return None;
        }
        for (k, v) in features {
            out.add(k, key, v);
        }
        Some(())
    }
}
fn coords(v: &[u64]) -> Option<Tag> {
    let mut h = Sha256::new();
    for &bits in v {
        let f = f64::from_bits(bits);
        if !f.is_finite() {
            return None;
        }
        h.update(if f == 0. { 0u64 } else { bits }.to_le_bytes());
    }
    Some(h.finalize().into())
}
const TYPES: [(u64, &str); 8] = [
    (1, "cad_texts"),
    (7, "cad_inserts"),
    (17, "cad_arcs"),
    (18, "cad_circles"),
    (19, "cad_lines"),
    (27, "cad_points"),
    (44, "cad_mtexts"),
    (77, "cad_polylines"),
];
pub(in crate::reader::details) fn read(mut f: &File) -> Option<Measurements> {
    f.rewind().ok()?;
    let mut data = Vec::new();
    f.take(super::super::MAX_INPUT + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() as u64 > super::super::MAX_INPUT {
        return None;
    }
    let word = |i| Some(u32::from_le_bytes(data.get(i..i + 4)?.try_into().ok()?) as usize);
    let start = word(35)? + word(39)?;
    let end = word(44)?;
    if start >= end || start < 97 {
        return None;
    }
    let mut map = data.get(end..end + word(48)?)?;
    let mut records = BTreeMap::new();
    let mut handles = BTreeSet::new();
    loop {
        let length = u16::from_be_bytes(map.get(..2)?.try_into().ok()?) as usize;
        // LibreDWG decode.c allows up to 2040. Its example_2000 uses 2033.
        if !(2..=2040).contains(&length)
            || map.get(length..length + 2)? != crc(&map[..length]).to_be_bytes()
        {
            return None;
        }
        let mut pairs = &map[2..length];
        map = &map[length + 2..];
        if pairs.is_empty() {
            break;
        }
        let mut handle = 0i64;
        let mut offset = 0i64;
        while !pairs.is_empty() {
            let inc = modular(&mut pairs, false)?;
            handle = handle.checked_add(inc)?;
            offset = offset.checked_add(modular(&mut pairs, true)?)?;
            let pos = usize::try_from(offset).ok()?;
            if inc == 0
                || !(start..end).contains(&pos)
                || records.len() >= 150000
                || !handles.insert(handle)
                || records.insert(pos, handle as u64).is_some()
            {
                return None;
            }
        }
    }
    if !map.is_empty() || records.is_empty() {
        return None;
    }
    let mut result = Measurements::new();
    for (_, kind) in TYPES {
        result.count(kind, 0);
    }
    let mut previous = start;
    for (pos, id) in records {
        if pos < previous {
            return None;
        }
        let mut prefix = pos;
        let mut size = 0usize;
        for shift in [0, 15] {
            let w = u16::from_le_bytes(data.get(prefix..prefix + 2)?.try_into().ok()?) as usize;
            prefix += 2;
            size |= (w & 32767) << shift;
            if w & 32768 == 0 {
                break;
            }
            if shift != 0 {
                return None;
            }
        }
        let stop = prefix + size;
        previous = stop + 2;
        if previous > end || data.get(stop..previous)? != crc(&data[pos..stop]).to_le_bytes() {
            return None;
        }
        let mut bits = Bits {
            raw: &data[prefix..stop],
            at: 0,
            limit: size * 8,
        };
        let ty = bits.short()?;
        let Some(&(_, kind)) = TYPES.iter().find(|(t, _)| *t == ty) else {
            continue;
        };
        let limit = bits.little(4)? as usize;
        if limit > bits.limit {
            return None;
        }
        bits.limit = limit;
        let bytes = bits.read(8)? as usize;
        if bytes == 0 || bits.read(bytes * 8)? != id {
            return None;
        }
        *result.counts.get_mut(kind)? += 1;
        if matches!(ty, 17..=19) && records_in_budget(&result) {
            let key = hash([id.to_le_bytes(), ty.to_le_bytes()].concat());
            bits.geometry(ty, key, &mut result);
        }
    }
    Some(result)
}
fn records_in_budget(m: &Measurements) -> bool {
    m.work.0.values().map(Vec::len).sum::<usize>() < 17998
}

// The DWG generation is independent of the application version. AutoCAD
// 2018 through 2027 share AC1032. Do not try a damaged older directory as
// a newer file. Only use bytes from the approved handle, never load xrefs.
pub(in crate::reader::details) fn modern(mut file: &File) -> Option<bool> {
    file.rewind().ok()?;
    let mut header = [0; 6];
    file.read_exact(&mut header).ok()?;
    Some(matches!(
        &header,
        b"AC1018" | b"AC1021" | b"AC1024" | b"AC1027" | b"AC1032"
    ))
}

pub(in crate::reader::details) fn read_modern(mut file: &File) -> Option<Measurements> {
    use opendwg::{
        Drawing,
        object::{Entity, Object},
    };
    file.rewind().ok()?;
    let mut bytes = Vec::new();
    file.take(super::super::MAX_INPUT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > super::super::MAX_INPUT {
        return None;
    }
    let drawing = Drawing::from_bytes(&bytes).ok()?;
    // Includes checksum mismatches and recovery from unreadable objects.
    // Never compare repaired or partial drawings as if they were complete.
    if !drawing.diagnostics().is_empty() {
        return None;
    }
    let mut out = Measurements::new();
    for (_, name) in TYPES {
        out.count(name, 0);
    }
    for (id, object) in drawing.objects() {
        let Object::Entity { entity, .. } = object else {
            continue;
        };
        let index = match entity {
            Entity::Text(_) => 0,
            Entity::Insert(_) => 1,
            Entity::Arc(_) => 2,
            Entity::Circle(_) => 3,
            Entity::Line(_) => 4,
            Entity::Point(_) => 5,
            Entity::MText(_) => 6,
            Entity::LwPolyline(_) => 7,
            _ => continue,
        };
        let (ty, name) = TYPES[index];
        *out.counts.get_mut(name)? += 1;
        if !records_in_budget(&out) {
            continue;
        }
        let key = hash([id.0.to_le_bytes(), ty.to_le_bytes()].concat());
        let circle = match entity {
            Entity::Line(l) => {
                // Same per-axis ordering as the AC1015 parser.
                let [x, y, z] = l.start;
                let [a, b, c] = l.end;
                out.add(
                    Kind::Line,
                    key,
                    coords(&[x, a, y, b, z, c].map(f64::to_bits))?,
                );
                continue;
            }
            Entity::Arc(arc) => {
                out.add(
                    Kind::Angle,
                    key,
                    coords(&[arc.start_angle.to_bits(), arc.end_angle.to_bits()])?,
                );
                &arc.circle
            }
            Entity::Circle(c) => c,
            _ => continue,
        };
        if circle.radius <= 0. {
            return None;
        }
        out.add(Kind::Center, key, coords(&circle.center.map(f64::to_bits))?);
        out.add(Kind::Radius, key, coords(&[circle.radius.to_bits()])?);
    }
    Some(out)
}
