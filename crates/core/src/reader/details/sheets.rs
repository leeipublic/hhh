//! Only inspect validated, explicitly listed OOXML parts. Ignore formula
//! caches and never evaluate expressions. No text, addresses or part names
//! survive the invocation.
use super::{
    BAD, LIMIT, Result, Snapshot, Tag,
    shapes::{self, Shape},
    tag,
};
use crate::{
    office,
    package::{Package, get},
};
use quick_xml::{
    NsReader,
    events::Event,
    name::{Namespace, ResolveResult::Bound},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read,
};

// Keep the private cache comfortably below both the 8 MiB child pipe
// and the existing comparison-cache budget even with JSON array encoding.
const MAX_TRACKED_PARTS: u32 = 256;
const MAX_TRACKED_CELLS: usize = 4096;
#[derive(Serialize, Deserialize)]
pub(crate) struct Cell(
    Tag,
    (bool, Tag),
    #[serde(default)] Option<(Tag, Tag)>,
    #[serde(default)] Option<u32>,
);
type Cells = Vec<Cell>;
#[derive(Serialize, Deserialize)]
pub(crate) struct Slide(Tag, Tag, Tag, #[serde(default)] Option<Vec<Shape>>);
#[derive(Serialize, Deserialize)]
pub(crate) enum Contents {
    Book(Vec<(Tag, Cells)>),
    StyledBook(Vec<(Tag, Cells)>, Tag),
    Deck(Vec<Slide>),
}

impl Contents {
    pub(crate) fn count(&self) -> u32 {
        match self {
            Self::Book(v) | Self::StyledBook(v, _) => v.len() as u32,
            Self::Deck(v) => v.len() as u32,
        }
    }

    pub(crate) fn bounded(&self) -> bool {
        self.count() <= MAX_TRACKED_PARTS
            && match self {
                Self::Book(v) | Self::StyledBook(v, _) => {
                    v.iter().map(|(_, cells)| cells.len()).sum::<usize>() <= MAX_TRACKED_CELLS
                }
                Self::Deck(x) => {
                    x.iter()
                        .filter_map(|s| s.3.as_ref())
                        .map(Vec::len)
                        .sum::<usize>()
                        <= MAX_TRACKED_CELLS
                }
            }
    }

    pub(crate) fn protect(&mut self, mut protect: impl FnMut(&mut Tag)) {
        if let Self::StyledBook(_, style) = self {
            protect(style);
        }
        match self {
            Self::Book(v) | Self::StyledBook(v, _) => {
                for (id, cells) in v {
                    protect(id);
                    for Cell(address, (_, value), location, _) in cells {
                        if let Some((row, col)) = location {
                            protect(row);
                            protect(col);
                        }
                        protect(address);
                        protect(value);
                    }
                }
            }
            Self::Deck(v) => {
                for Slide(id, text, objects, shapes) in v {
                    for Shape(key, p, image) in shapes.iter_mut().flatten() {
                        protect(key);
                        for tag in p.iter_mut().chain(image.iter_mut()) {
                            protect(tag);
                        }
                    }
                    protect(id);
                    protect(text);
                    protect(objects);
                }
            }
        }
    }
}

// Child process only. The host authenticates every digest under the project
// key before comparison or storage. Never pass that key to a parser child.
pub(crate) fn tracked(file: &File, ext: &str) -> Result<(u32, Option<Contents>)> {
    let format = if ext == "xlsx" {
        &crate::xlsx::FORMAT
    } else {
        &crate::pptx::FORMAT
    };
    let manifest = office::manifest(file, format)?;
    let n = manifest.parts.len() as u32;
    let detail =
        if n <= MAX_TRACKED_PARTS && file.metadata().is_ok_and(|m| m.len() <= super::MAX_INPUT) {
            parse(file, ext, &[0; 32], manifest, MAX_TRACKED_CELLS).ok()
        } else {
            None
        };
    Ok((n, detail))
}

pub(super) fn read(file: &File, ext: &str, key: &Tag, out: &mut Snapshot) -> Result<()> {
    let (metric, format) = if ext == "xlsx" {
        ("worksheets", &crate::xlsx::FORMAT)
    } else {
        ("slides", &crate::pptx::FORMAT)
    };
    let manifest = office::manifest(file, format)?;
    out.count(metric, manifest.parts.len() as u32);
    match parse(file, ext, key, manifest, 100000) {
        Ok(data) => {
            if let Contents::Book(sheets) | Contents::StyledBook(sheets, _) = &data {
                let cells = sheets.iter().flat_map(|(_, cells)| cells);
                out.count("populated_cells", cells.clone().count() as u32);
                out.count(
                    "formula_cells",
                    cells.filter(|Cell(_, (formula, _), _, _)| *formula).count() as u32,
                );
            }
            out.office = Some(data);
        }
        Err(_) => out.limit("part_details_unavailable"),
    }
    Ok(())
}

pub(super) fn part(package: &mut Package, path: &str) -> Result<String> {
    let mut xml = String::new();
    package.read(path, |input, _| {
        if input
            .take(4_194_305)
            .read_to_string(&mut xml)
            .map_err(|_| BAD)?
            > 4_194_304
        {
            return Err(LIMIT);
        }
        Ok(())
    })?;
    Ok(xml)
}

fn parse(
    file: &File,
    ext: &str,
    key: &Tag,
    manifest: office::Manifest,
    mut remaining: usize,
) -> Result<Contents> {
    let mut package = Package::open(file)?;
    let mut deck = Vec::new();
    let mut media = HashMap::new();
    let mut book = Vec::new();
    let strings = match manifest.strings.as_slice() {
        [] => vec![],
        [path] if ext == "xlsx" => runs(&part(&mut package, path)?, key, None)?,
        _ => return Err(BAD),
    };
    for (number, path) in manifest.parts {
        let id = tag(key, 0, &format!("{number}/{path}"));
        let xml = part(&mut package, &path)?;
        if ext == "pptx" {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            let mut counts = [0; 5];
            for t in runs(&xml, key, Some(&mut counts))? {
                h.update(t);
            }
            let mut objects = Sha256::new();
            for count in counts {
                objects.update(count.to_be_bytes());
            }
            let shapes = shapes::read(&mut package, &path, &xml, &mut media, &mut remaining);
            deck.push(Slide(
                id,
                h.finalize().into(),
                objects.finalize().into(),
                shapes,
            ));
        } else {
            let mut cells = Cells::new();
            sheet(&xml, key, &id, &strings, &mut cells, &mut remaining)?;
            book.push((id, cells));
        }
    }
    Ok(if ext == "pptx" {
        Contents::Deck(deck)
    } else {
        book.sort_unstable_by_key(|(id, _)| *id);
        // An editor can rewrite a font or fill while leaving every cell's
        // style index unchanged. Report the part change separately.
        if package.contains("xl/styles.xml")
            && let Ok(xml) = part(&mut package, "xl/styles.xml")
        {
            Contents::StyledBook(book, tag(key, 11, &xml))
        } else {
            Contents::Book(book)
        }
    })
}

fn plain(raw: &str) -> Result<String> {
    if raw.contains('<') || raw.len() > 262144 {
        return Err(BAD);
    }
    Ok(quick_xml::escape::unescape(raw)
        .map_err(|_| BAD)?
        .into_owned())
}

fn runs(xml: &str, key: &Tag, mut objects: Option<&mut [u32; 5]>) -> Result<Vec<Tag>> {
    let shared = objects.is_none();
    let mut tree = false;
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut item = String::new();
    let mut found = false;
    let mut root = false;
    let mut paragraph = None;
    loop {
        match reader.read_event().map_err(|_| BAD)? {
            Event::Start(e) => {
                let (ns, name) = reader.resolver().resolve_element(e.name());
                // Restrict shape counts to the declared slide tree. No
                // linked images, notes, masters or embedded files are read.
                if let Some(counts) = objects.as_mut()
                    && matches!(ns, Bound(Namespace(n)) if crate::pptx::FORMAT.namespace.contains(&n))
                {
                    if depth == 2 && name.as_ref() == "spTree" {
                        tree = true;
                    } else if tree
                        && let Some(i) = ["sp", "pic", "graphicFrame", "cxnSp", "grpSp"]
                            .iter()
                            .position(|part| *part == name.as_ref())
                    {
                        counts[i] += 1;
                    }
                }
                if shared {
                    if !matches!(ns,Bound(Namespace(n)) if crate::xlsx::FORMAT.namespace.contains(&n))
                    {
                        return Err(BAD);
                    }
                    match (depth, name.as_ref()) {
                        (0, "sst") if !root => root = true,
                        (1, "si") => {
                            item.clear();
                            found = false;
                        }
                        (2, "r" | "t") | (3, "t" | "rPr") => (),
                        (4, n) if n != "t" => (),
                        _ => return Err(BAD),
                    }
                }
                let drawing = matches!(
                    ns,
                    Bound(Namespace(
                        "http://schemas.openxmlformats.org/drawingml/2006/main"
                            | "http://purl.oclc.org/ooxml/drawingml/main"
                    ))
                );
                if !shared && drawing && name.as_ref() == "p" {
                    if paragraph.replace(depth).is_some() || out.len() >= 100000 {
                        return Err(BAD);
                    }
                    item.clear();
                }
                if drawing && name.as_ref() == "br" && paragraph.is_some() {
                    item.push('\n');
                }
                if name.as_ref() == "t" && (shared || drawing) {
                    if out.len() >= 100000 {
                        return Err(LIMIT);
                    }
                    let text = plain(&reader.read_text(e.name()).map_err(|_| BAD)?)?;
                    if shared || paragraph.is_some() {
                        item.push_str(&text);
                        found = true;
                    } else {
                        out.push(tag(key, 1, &text));
                    }
                } else {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or(BAD)?;
                if depth == 2 {
                    tree = false;
                }
                if paragraph == Some(depth) {
                    paragraph = None;
                    out.push(tag(key, 1, &item));
                }
                if shared && depth == 1 {
                    if !found {
                        return Err(BAD);
                    }
                    out.push(tag(key, 1, &item));
                }
            }
            Event::DocType(_) => return Err(BAD),
            Event::Eof => break,
            _ => (),
        }
    }
    if depth != 0 || (shared && !root) {
        return Err(BAD);
    }
    Ok(out)
}

// Equal decimal encodings must compare alike after an editor re-save.
// Keep the significant digits exact rather than rounding through f64.
fn number(raw: &str) -> Result<String> {
    if !raw.parse::<f64>().is_ok_and(f64::is_finite) {
        return Err(BAD);
    }
    let (mantissa, exponent) = match raw.split_once(['e', 'E']) {
        Some((base, exp)) => (base, exp.parse::<i64>().map_err(|_| BAD)?),
        None => (raw, 0),
    };
    let sign = if mantissa.starts_with('-') { "-" } else { "" };
    let fraction = mantissa.split_once('.').map_or(0, |(_, s)| s.len());
    let digits = mantissa.trim_start_matches(['-', '+']).replace('.', "");
    let digits = digits.trim_start_matches('0');
    let significant = digits.trim_end_matches('0');
    if significant.is_empty() {
        return Ok("0".into());
    }
    let scale = (digits.len() - significant.len()) as i64 - fraction as i64;
    let power = exponent.checked_add(scale).ok_or(BAD)?;
    Ok(format!("{sign}{significant}e{power}"))
}

fn address(raw: &str, parent: Option<&str>) -> Result<()> {
    let boundary = raw.find(|c: char| c.is_ascii_digit()).ok_or(BAD)?;
    let (col, row) = raw.split_at(boundary);
    if !(1..=3).contains(&col.len())
        || (col.len() == 3 && col > "XFD")
        || !col.bytes().all(|c| c.is_ascii_uppercase())
        || row.starts_with('0')
        || parent.is_some_and(|n| row != n)
        || !(1..=1048576).contains(&row.parse::<u32>().map_err(|_| BAD)?)
    {
        return Err(BAD);
    }
    Ok(())
}

fn sheet(
    xml: &str,
    key: &Tag,
    id: &Tag,
    strings: &[Tag],
    cells: &mut Cells,
    remaining: &mut usize,
) -> Result<()> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut current = None;
    let mut kind = String::new();
    let mut row = None;
    let mut seen = std::collections::HashSet::new();
    let mut inline = None;
    let (mut value, mut formula) = (None, None);
    let mut in_data = false;
    let mut found = false;
    let mut depth = 0usize;
    loop {
        match reader.read_event().map_err(|_| BAD)? {
            Event::Start(e) => {
                let (ns, name) = reader.resolver().resolve_element(e.name());
                let known =
                    matches!(ns,Bound(Namespace(n)) if crate::xlsx::FORMAT.namespace.contains(&n));
                if known && name.as_ref() == "sheetData" && depth == 1 {
                    if found {
                        return Err(BAD);
                    }
                    found = true;
                    in_data = true;
                }
                if in_data {
                    if !known {
                        return Err(BAD);
                    }
                    match (depth, name.as_ref()) {
                        (1, "sheetData") => (),
                        (2, "row") => {
                            row = e
                                .try_get_attribute("r")
                                .map_err(|_| BAD)?
                                .map(|_| get(&e, "r"))
                                .transpose()?;
                        }
                        (3, "c") => {
                            let raw = get(&e, "r")?;
                            address(&raw, row.as_deref())?;
                            let addr = tag(id, 2, &raw);
                            *remaining = remaining.checked_sub(1).ok_or(LIMIT)?;
                            if !seen.insert(addr) {
                                return Err(BAD);
                            }
                            let (col, r) =
                                raw.split_at(raw.find(|c: char| c.is_ascii_digit()).ok_or(BAD)?);
                            let style = match e.try_get_attribute("s").map_err(|_| BAD)? {
                                Some(_) => get(&e, "s")?.parse::<u32>().ok(),
                                None => Some(0),
                            };
                            current = Some((addr, (tag(id, 6, r), tag(id, 7, col)), style));
                            kind = if e.try_get_attribute("t").map_err(|_| BAD)?.is_some() {
                                get(&e, "t")?
                            } else {
                                "n".to_owned()
                            };
                        }
                        (4, "is") if kind == "inlineStr" && inline.is_none() => {
                            inline = Some(String::new())
                        }
                        (5, "r") if inline.is_some() => (),
                        (5 | 6, "t") if inline.is_some() => {
                            inline
                                .as_mut()
                                .ok_or(BAD)?
                                .push_str(&plain(&reader.read_text(e.name()).map_err(|_| BAD)?)?);
                            continue;
                        }
                        (4, "v") if value.is_none() && kind != "inlineStr" => {
                            value = Some(plain(&reader.read_text(e.name()).map_err(|_| BAD)?)?);
                            continue;
                        }
                        (4, "f")
                            if formula.is_none()
                                && kind != "inlineStr"
                                && e.attributes().next().is_none() =>
                        {
                            formula = Some(plain(&reader.read_text(e.name()).map_err(|_| BAD)?)?);
                            continue;
                        }
                        _ => return Err(BAD),
                    }
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or(BAD)?;
                if in_data && depth == 3 {
                    let addr = current.take().ok_or(BAD)?;
                    let raw = value.take();
                    let entry = if let Some(f) = formula.take() {
                        if f.is_empty() {
                            return Err(BAD);
                        }
                        (true, tag(key, 3, &f))
                    } else if let Some(text) = inline.take() {
                        (false, tag(key, 1, &text))
                    } else if let Some(v) = raw {
                        (
                            false,
                            match kind.as_str() {
                                "s" => *strings
                                    .get(v.parse::<usize>().map_err(|_| BAD)?)
                                    .ok_or(BAD)?,
                                "n" => tag(key, 4, &number(&v)?),
                                "b" if matches!(v.as_str(), "1" | "0") => tag(key, 5, &v),
                                _ => return Err(BAD),
                            },
                        )
                    } else {
                        continue;
                    };
                    cells.push(Cell(addr.0, entry, Some(addr.1), addr.2));
                }
                if depth == 1 {
                    in_data = false;
                }
            }
            Event::Eof => break,
            Event::DocType(_) => return Err(BAD),
            _ => (),
        }
    }
    if !found {
        return Err(BAD);
    }
    Ok(())
}

// Match complete unique rows first. The column forms part of the
// signature. Repeated rows and pre-upgrade caches stay address-based.
type RowIndex = HashMap<Vec<(Tag, bool, Tag)>, Tag>;
fn unique_rows(cells: &Cells) -> Option<RowIndex> {
    let mut rows: BTreeMap<Tag, Vec<(Tag, bool, Tag)>> = BTreeMap::new();
    for Cell(_, (formula, value), location, _) in cells {
        let (row, col) = (*location)?;
        rows.entry(row).or_default().push((col, *formula, *value));
    }
    let mut result = HashMap::new();
    for (row, mut values) in rows {
        values.sort_unstable();
        if result.insert(values, row).is_some() {
            return None;
        }
    }
    Some(result)
}

pub(crate) fn compare(a: &Contents, b: &Contents, out: &mut BTreeMap<&'static str, i64>) -> bool {
    if let (Contents::StyledBook(_, x), Contents::StyledBook(_, y)) = (a, b)
        && x != y
    {
        out.insert("style_table_changed", 1);
    }
    match (a, b) {
        (
            Contents::Book(a) | Contents::StyledBook(a, _),
            Contents::Book(b) | Contents::StyledBook(b, _),
        ) if a.len() == b.len() => {
            let mut styles = 0;
            let mut formulas = 0;
            let mut values = 0;
            let mut added = 0;
            let mut removed = 0;
            let mut sheets = 0;
            let mut by_address = 0;
            for ((id, x), (next, y)) in a.iter().zip(b) {
                if id != next {
                    return false;
                }
                let before = (formulas, values, added, removed, styles);
                let mut skipped_old = std::collections::HashSet::new();
                let mut skipped_new = std::collections::HashSet::new();
                let by_row = if let (Some(old), Some(current)) = (unique_rows(x), unique_rows(y)) {
                    for (values, first) in old {
                        if let Some(last) = current.get(&values)
                            && first != *last
                        {
                            skipped_old.insert(first);
                            skipped_new.insert(*last);
                        }
                    }
                    true
                } else {
                    false
                };
                let mut x: HashMap<_, _> = x
                    .iter()
                    .filter_map(|Cell(addr, value, loc, style)| {
                        (!loc.is_some_and(|(r, _)| skipped_old.contains(&r)))
                            .then_some((*addr, (*value, *style)))
                    })
                    .collect();
                for Cell(addr, v, loc, style) in y {
                    if loc.is_some_and(|(r, _)| skipped_new.contains(&r)) {
                        continue;
                    }
                    let Some((old, prior_style)) = x.remove(addr) else {
                        added += 1;
                        continue;
                    };
                    if prior_style.is_some() && style.is_some() && prior_style != *style {
                        styles += 1;
                    }
                    if old != *v {
                        if old.0 || v.0 {
                            formulas += 1;
                        } else {
                            values += 1;
                        }
                    }
                }
                removed += x.len() as i64;
                if !skipped_old.is_empty() || before != (formulas, values, added, removed, styles) {
                    sheets += 1;
                    by_address += i64::from(!by_row);
                }
            }
            if by_address > 0 {
                out.insert("address_compared_sheets", by_address);
            }
            if styles > 0 {
                out.insert("cell_styles_changed", styles);
            }
            out.insert("worksheets_changed", sheets);
            out.insert("cell_values_changed", values);
            out.insert("formulas_changed", formulas);
            out.insert("cells_added", added);
            out.insert("cells_removed", removed);
        }
        (Contents::Deck(x), Contents::Deck(y)) if x.len() == y.len() => {
            let old: HashMap<_, _> = x
                .iter()
                .enumerate()
                .map(|(i, Slide(id, text, objects, shapes))| (id, (i, text, objects, shapes)))
                .collect();
            let mut order = Vec::with_capacity(y.len());
            let mut edits = 0;
            let mut changed_objects = 0;
            let (mut moved, mut replaced, mut complete) = (0, 0, true);
            for Slide(id, text, objects, shapes) in y {
                let Some(&(index, before, previous_objects, prior)) = old.get(id) else {
                    return false;
                };
                if let (Some(a), Some(b)) = (prior, shapes) {
                    let positions: HashMap<_, _> =
                        a.iter().map(|Shape(id, p, img)| (id, (p, img))).collect();
                    for Shape(id, p, img) in b {
                        if let Some(&(old, media)) = positions.get(id) {
                            moved += i64::from(old.is_some() && p.is_some() && old != p);
                            replaced += i64::from(media.is_some() && img.is_some() && media != img);
                        }
                    }
                } else {
                    complete = false;
                }
                edits += i64::from(before != text);
                changed_objects += i64::from(previous_objects != objects);
                order.push(index);
            }
            if complete && moved > 0 {
                out.insert("objects_moved", moved);
            }
            if complete && replaced > 0 {
                out.insert("picture_parts_changed", replaced);
            }
            let kept = super::paragraphs::increasing(order).len();
            out.insert("slide_moves", (y.len() - kept) as i64);
            out.insert("slides_with_changed_text_runs", edits);
            out.insert("slides_with_changed_object_counts", changed_objects);
        }
        _ => return false,
    }
    true
}
