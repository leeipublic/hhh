//! PDF-compatible AI only. ISO 32000-1 §§7.5, 7.7, 8.5, 9.4.
//! Follow the active page tree of one classic xref revision. Ignore private
//! Illustrator streams, XObject internals, unreferenced objects and previews.
use super::*;
use std::{collections::BTreeSet, io::Read};
type Dict<'a> = BTreeMap<&'a [u8], &'a [u8]>;
#[derive(Clone, Copy)]
struct Tokens<'a>(&'a [u8]);
fn delimiter(x: u8) -> bool {
    x.is_ascii_whitespace() || b"()<>[]{}/%".contains(&x)
}
impl<'a> Tokens<'a> {
    fn skip(&mut self) {
        loop {
            self.0 = self.0.trim_ascii_start();
            if !self.0.starts_with(b"%") {
                break;
            }
            self.0 = &self.0[self
                .0
                .iter()
                .position(|b| matches!(b, b'\n' | b'\r'))
                .unwrap_or(self.0.len())..];
        }
    }
    // A string or array is one operand, even when it contains operator names.
    fn token(&mut self, depth: u8) -> Option<&'a [u8]> {
        if depth > 24 {
            return None;
        }
        self.skip();
        let all = self.0;
        match *all.first()? {
            b'(' => {
                let mut count = 1;
                let mut i = 1;
                while count > 0 {
                    match *all.get(i)? {
                        b'(' => count += 1,
                        b')' => count -= 1,
                        b'\\' => i += 1,
                        _ => (),
                    }
                    i += 1;
                }
                self.0 = all.get(i..)?;
            }
            b'<' if !all.starts_with(b"<<") => {
                let end = all.iter().position(|&x| x == b'>')?;
                if !all[1..end]
                    .iter()
                    .all(|x| x.is_ascii_hexdigit() || x.is_ascii_whitespace())
                {
                    return None;
                }
                self.0 = &all[end + 1..];
            }
            b'[' | b'<' => {
                let (n, end): (_, &[u8]) = if all[0] == b'[' {
                    (1, b"]")
                } else {
                    (2, b">>")
                };
                self.0 = &all[n..];
                loop {
                    self.skip();
                    if let Some(rest) = self.0.strip_prefix(end) {
                        self.0 = rest;
                        break;
                    }
                    self.token(depth + 1)?;
                }
            }
            b']' | b')' | b'>' | b'{' | b'}' => return None,
            _ => {
                let n = 1 + all[1..].iter().take_while(|&&v| !delimiter(v)).count();
                self.0 = &all[n..];
            }
        }
        Some(&all[..all.len() - self.0.len()])
    }
    fn num(&mut self) -> Option<usize> {
        number(self.token(0)?)
    }
    fn expect(&mut self, expected: &[u8]) -> Option<()> {
        (self.token(0)? == expected).then_some(())
    }
    fn reference(&mut self) -> Option<usize> {
        let n = self.num()?;
        self.expect(b"0")?;
        self.expect(b"R")?;
        Some(n)
    }
    fn dict(&mut self) -> Option<Dict<'a>> {
        let mut inner = Tokens(self.token(0)?.strip_prefix(b"<<")?.strip_suffix(b">>")?);
        let mut result = Dict::new();
        loop {
            inner.skip();
            if inner.0.is_empty() {
                break;
            }
            let key = inner.token(0)?.strip_prefix(b"/")?;
            if key.contains(&b'#') || key.len() > 256 || result.len() >= 4096 {
                return None;
            }
            inner.skip();
            let start = inner.0;
            let first = inner.token(0)?;
            if number(first).is_some() {
                let mut copy = inner;
                if copy.expect(b"0").is_some() && copy.expect(b"R").is_some() {
                    inner = copy;
                }
            }
            if result
                .insert(key, &start[..start.len() - inner.0.len()])
                .is_some()
            {
                return None;
            }
        }
        Some(result)
    }
}
fn number(s: &[u8]) -> Option<usize> {
    if s.is_empty() || s.len() > 16 || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}
fn refs(value: &[u8]) -> Option<Vec<usize>> {
    let mut t = Tokens(
        value
            .strip_prefix(b"[")
            .and_then(|s| s.strip_suffix(b"]"))
            .unwrap_or(value),
    );
    let mut ids = vec![];
    loop {
        t.skip();
        if t.0.is_empty() {
            break;
        }
        if ids.len() >= 1024 {
            return None;
        }
        ids.push(t.reference()?);
    }
    Some(ids)
}
type Objects<'a> = BTreeMap<usize, Tokens<'a>>;
fn index(bytes: &[u8]) -> Option<(Objects<'_>, usize)> {
    let last = bytes
        .trim_ascii_end()
        .strip_suffix(b"%%EOF")?
        .trim_ascii_end();
    let prefix = last.len().saturating_sub(64);
    let k = prefix + last[prefix..].windows(9).rposition(|x| x == b"startxref")?;
    let off = number(last[k + 9..].trim_ascii())?;
    let mut x = Tokens(last.get(off..k)?);
    x.expect(b"xref")?;
    x.expect(b"0")?;
    let size = x.num()?;
    if !(2..=50000).contains(&size) {
        return None;
    }
    let mut offsets = BTreeMap::new();
    for i in 0..size {
        let start = x.num()?;
        let generation = x.num()?;
        match x.token(0)? {
            b"n" if i > 0 && generation == 0 && start < off => {
                if offsets.insert(start, i).is_some() {
                    return None;
                }
            }
            b"f" => (),
            _ => return None,
        }
    }
    x.expect(b"trailer")?;
    let trailer = x.dict()?;
    if !x.0.trim_ascii().is_empty()
        || [b"Encrypt".as_slice(), b"Prev", b"XRefStm"]
            .iter()
            .any(|&k| trailer.contains_key(k))
        || number(trailer.get(b"Size".as_slice())?)? != size
    {
        return None;
    }
    let root = Tokens(trailer.get(b"Root".as_slice())?).reference()?;
    let mut objects = Objects::new();
    let mut end = off;
    for (start, i) in offsets.into_iter().rev() {
        let mut obj = Tokens(bytes.get(start..end)?);
        if obj.num()? != i {
            return None;
        }
        obj.expect(b"0")?;
        obj.expect(b"obj")?;
        objects.insert(i, obj);
        end = start;
    }
    Some((objects, root))
}
fn dictionary<'a>(objects: &Objects<'a>, id: usize) -> Option<Dict<'a>> {
    let mut t = *objects.get(&id)?;
    if t.0.len() > 1024 * 1024 {
        return None;
    }
    let d = t.dict()?;
    t.expect(b"endobj")?;
    Some(d)
}
fn stream(mut obj: Tokens<'_>, output: &mut Vec<u8>, max: usize) -> Option<()> {
    let d = obj.dict()?;
    if [b"F".as_slice(), b"Subtype", b"Type", b"DecodeParms"]
        .iter()
        .any(|&k| d.contains_key(k))
    {
        return None;
    }
    let n = number(d.get(b"Length".as_slice())?)?;
    obj.expect(b"stream")?;
    let (body, tail) = obj
        .0
        .strip_prefix(b"\r\n")
        .or_else(|| obj.0.strip_prefix(b"\n"))?
        .split_at_checked(n)?;
    let mut end = Tokens(tail);
    end.expect(b"endstream")?;
    end.expect(b"endobj")?;
    match d.get(b"Filter".as_slice()).copied() {
        None if n <= max.checked_sub(output.len())? => output.extend(body),
        Some(b"/FlateDecode" | b"[/FlateDecode]") => {
            let mut z = flate2::bufread::ZlibDecoder::new(body);
            z.by_ref()
                .take((max.checked_sub(output.len())? + 1) as u64)
                .read_to_end(output)
                .ok()?;
            if output.len() > max || z.total_in() != n as u64 {
                return None;
            }
        }
        _ => return None,
    }
    output.push(b' ');
    Some(())
}
const METRICS: [&str; 6] = [
    "painted_paths",
    "line_segments",
    "curve_segments",
    "text_runs",
    "fills",
    "strokes",
];
pub(in crate::reader::details) fn read(bytes: &[u8]) -> Option<Measurements> {
    let (objects, root) = index(bytes)?;
    let catalog = dictionary(&objects, root)?;
    if *catalog.get(b"Type".as_slice())? != b"/Catalog" {
        return None;
    }
    let tree = Tokens(catalog.get(b"Pages".as_slice())?).reference()?;
    let expected = number(dictionary(&objects, tree)?.get(b"Count".as_slice())?)?;
    let mut visited = BTreeSet::new();
    let mut stack = vec![(tree, None)];
    let mut out = Measurements::new();
    for k in METRICS {
        out.count(k, 0);
    }
    for k in [Kind::Path, Kind::Text] {
        out.work.0.entry(k).or_default();
    }
    let mut budget = 16 * 1024 * 1024;
    let mut pages = 0u32;
    while let Some((id, parent)) = stack.pop() {
        if !visited.insert(id) || visited.len() > 2048 {
            return None;
        }
        let d = dictionary(&objects, id)?;
        if let Some(p) = parent
            && Tokens(d.get(b"Parent".as_slice())?).reference()? != p
        {
            return None;
        }
        match *d.get(b"Type".as_slice())? {
            b"/Pages" => {
                for i in refs(d.get(b"Kids".as_slice())?)?.into_iter().rev() {
                    stack.push((i, Some(id)));
                }
            }
            b"/Page" => {
                let mut page = Vec::new();
                for k in refs(d.get(b"Contents".as_slice())?)? {
                    if !visited.insert(k) {
                        return None;
                    }
                    stream(*objects.get(&k)?, &mut page, budget)?;
                }
                budget = budget.checked_sub(page.len())?;
                operations(&page, pages, &mut out)?;
                pages += 1;
            }
            _ => return None,
        }
    }
    if pages as usize != expected || pages == 0 {
        return None;
    }
    out.count("pages", pages.into());
    Some(out)
}
fn operation(args: &[&[u8]], op: &[u8]) -> Tag {
    let mut h = Sha256::new();
    for item in args.iter().copied().chain([op]) {
        h.update((item.len() as u64).to_le_bytes());
        h.update(item);
    }
    h.finalize().into()
}
#[derive(Clone, Copy, Default)]
struct State {
    matrix: Tag,
    fill: Tag,
    stroke: Tag,
}
fn operations(bytes: &[u8], page: u32, out: &mut Measurements) -> Option<()> {
    let mut t = Tokens(bytes);
    let mut args = vec![];
    let mut stack = vec![];
    let mut state = State::default();
    let mut path = Sha256::new();
    let mut active = false;
    let mut text = false;
    let (mut lines, mut curves) = (0, 0);
    loop {
        t.skip();
        if t.0.is_empty() {
            break;
        }
        let op = t.token(0)?;
        if matches!(
            op[0],
            b'/' | b'(' | b'[' | b'<' | b'0'..=b'9' | b'-' | b'+' | b'.'
        ) {
            if args.len() >= 64 {
                return None;
            }
            args.push(op);
            continue;
        }
        let numeric = |n| {
            args.len() == n
                && args.iter().all(|v| {
                    v.len() <= 64
                        && std::str::from_utf8(v)
                            .ok()
                            .and_then(|s| s.parse::<f64>().ok())
                            .is_some_and(f64::is_finite)
                })
        };
        let token = operation(&args, op);
        match op {
            b"q" if !active && stack.len() < 128 => stack.push(state),
            b"Q" if !active => state = stack.pop()?,
            b"cm" if numeric(6) && !active => state.matrix = hash([state.matrix, token].concat()),
            b"rg" | b"g" | b"k" | b"scn" | b"sc" => state.fill = token,
            b"RG" | b"G" | b"K" | b"SCN" | b"SC" => state.stroke = token,
            b"m" | b"l" | b"re" | b"c" | b"y" | b"v" | b"h" if !text => {
                if !active {
                    if !matches!(op, b"m" | b"re") {
                        return None;
                    }
                    active = true;
                    path.update(page.to_le_bytes());
                    path.update(state.matrix);
                }
                let n = match op {
                    b"h" => 0,
                    b"m" => 2,
                    b"l" => {
                        lines += 1;
                        2
                    }
                    b"re" => {
                        lines += 4;
                        4
                    }
                    b"c" => {
                        curves += 1;
                        6
                    }
                    _ => {
                        curves += 1;
                        4
                    }
                };
                if !numeric(n) {
                    return None;
                }
                path.update(token);
            }
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
                if !text && args.is_empty() =>
            {
                if active && op != b"n" {
                    let geometry: Tag = path.finalize_reset().into();
                    let fill = !matches!(op, b"S" | b"s");
                    let stroke = !matches!(op, b"f" | b"F" | b"f*");
                    for (k, n) in [
                        ("painted_paths", 1),
                        ("line_segments", lines),
                        ("curve_segments", curves),
                        ("fills", u64::from(fill)),
                        ("strokes", u64::from(stroke)),
                    ] {
                        *out.counts.get_mut(k)? += n;
                    }
                    let ink = hash(
                        [
                            op,
                            &if fill { state.fill } else { [0; 32] },
                            &if stroke { state.stroke } else { [0; 32] },
                        ]
                        .concat(),
                    );
                    out.add(Kind::Path, geometry, ink);
                }
                path = Sha256::new();
                active = false;
                lines = 0;
                curves = 0;
            }
            b"BT" if !text && !active => text = true,
            b"ET" if text => text = false,
            b"Tj" | b"TJ" | b"'" | b"\""
                if text && args.len() == if op == b"\"" { 3 } else { 1 } =>
            {
                let v = args.last()?;
                if !(if op == b"TJ" {
                    v.starts_with(b"[")
                } else {
                    matches!(v[0], b'(' | b'<')
                }) {
                    return None;
                }
                *out.counts.get_mut("text_runs")? += 1;
                out.add(Kind::Text, token, token);
            }
            b"W" | b"W*" if active => (),
            b"gs" | b"w" | b"J" | b"j" | b"M" | b"d" | b"ri" | b"i" | b"CS" | b"cs" | b"Do"
            | b"sh" | b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP" | b"Tc" | b"Tw" | b"Tz" | b"TL"
            | b"Tf" | b"Tr" | b"Ts" | b"Td" | b"TD" | b"Tm" | b"T*" => (),
            _ => return None,
        }
        if out.counts["painted_paths"] + out.counts["text_runs"] > 18000 {
            return None;
        }
        args.clear();
    }
    (stack.is_empty() && !active && !text && args.is_empty()).then_some(())
}
