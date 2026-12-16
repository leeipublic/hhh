//! Narrow OOXML fixture experiment. First run the shipping readers on the
//! ZIP. Keep the exact fixture part identities and reject reassigned links.
use super::{Parts, count, read_pptx, read_xlsx};
use hmac::{Hmac, KeyInit, Mac};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use sha2::Sha256;
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

type Tag = [u8; 32];
fn tag(key: &Tag, kind: u8, value: &str) -> Tag {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(&[kind]);
    mac.update(value.nfc().collect::<String>().as_bytes());
    mac.finalize().into_bytes().into()
}
fn xml<'a>(parts: &'a Parts, name: &str) -> Option<&'a str> {
    let (_, part) = parts.iter().find(|(path, _)| *path == name)?;
    (part.len() <= 1024 * 1024).then_some(part)
}
fn attr(e: &BytesStart, name: &str) -> Option<String> {
    Some(e.try_get_attribute(name).ok()??.value.into_owned())
}
fn bounded(parts: &Parts) -> Option<()> {
    if parts.len() > 64 || parts.iter().any(|(_, body)| body.len() > 1024 * 1024) {
        return None;
    }
    (parts.iter().map(|(_, body)| body.len()).sum::<usize>() <= 4 * 1024 * 1024).then_some(())
}

// A shared-string index selects an entire si, not a rich-text run. Likewise
// slide paragraph breaks are significant even if the concatenation is equal.
fn groups(xml: &str, group: &str, run: &str) -> Option<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut item = None;
    let mut in_text = false;
    loop {
        match reader.read_event().ok()? {
            Event::Start(e)
                if e.name().as_ref() == group && item.is_none() && out.len() < 10_000 =>
            {
                item = Some(String::new())
            }
            Event::Start(e) if e.name().as_ref() == run && item.is_some() && !in_text => {
                in_text = true
            }
            Event::End(e) if e.name().as_ref() == run => in_text = false,
            Event::End(e) if e.name().as_ref() == group => {
                let value = item.take()?;
                if value.is_empty() {
                    return None;
                }
                out.push(value.nfc().collect());
            }
            Event::Start(e)
                if !in_text
                    && matches!(
                        e.name().as_ref(),
                        "sst" | "r" | "p:sld" | "p:cSld" | "p:spTree" | "p:sp" | "p:txBody" | "a:r"
                    ) => {}
            Event::Text(t) if in_text => item.as_mut()?.push_str(&t),
            Event::CData(t) if in_text => item.as_mut()?.push_str(&t),
            Event::GeneralRef(e) if in_text => match e.resolve_char_ref().ok()? {
                Some(c) => item.as_mut()?.push(c),
                None => item
                    .as_mut()?
                    .push_str(quick_xml::escape::resolve_xml_entity(&e)?),
            },
            Event::Text(t) if t.trim().is_empty() => (),
            Event::Decl(_) | Event::End(_) => (),
            Event::Eof if item.is_none() && !in_text => return Some(out),
            _ => return None,
        }
    }
}
// The production count has checked the names, MIME types and destinations.
// Resolve only internal links in the same synthetic in-memory package.
fn links(parts: &Parts, base: &str, rels: &str, kind: &str) -> Option<HashMap<String, String>> {
    let mut reader = Reader::from_str(xml(parts, rels)?);
    let mut out = HashMap::new();
    let role = format!("{}/{kind}", super::REL);
    loop {
        match reader.read_event().ok()? {
            Event::Empty(e) if e.name().as_ref() == "Relationship" && attr(&e, "Type")? == role => {
                let raw = attr(&e, "Target")?;
                if raw.contains([':', '\\', '?', '#', '%'])
                    || raw.contains("..")
                    || raw.starts_with("//")
                    || e.try_get_attribute("TargetMode")
                        .ok()?
                        .is_some_and(|a| a.value != "Internal")
                {
                    return None;
                }
                let path = raw
                    .strip_prefix('/')
                    .map_or_else(|| format!("{base}/{raw}"), str::to_owned);
                if out.insert(attr(&e, "Id")?, path).is_some() {
                    return None;
                }
            }
            Event::Eof => return Some(out),
            _ => (),
        }
    }
}
fn cells(parts: &Parts, key: &Tag) -> Option<HashMap<Tag, (bool, Tag)>> {
    bounded(parts)?;
    let total = count(parts.clone(), read_xlsx).ok()?;
    if total == 0 {
        return None;
    }
    let rels = "xl/_rels/workbook.xml.rels";
    let shared = links(parts, "xl", rels, "sharedStrings")?;
    let sheets = links(parts, "xl", rels, "worksheet")?;
    if shared.len() > 1 || sheets.len() != total as usize {
        return None;
    }
    let strings = match shared.values().next() {
        Some(path) => groups(xml(parts, path)?, "si", "t")?,
        None => Vec::new(),
    };
    // Repeated references to one large string must not rehash its bytes per cell.
    let strings: Vec<_> = strings.into_iter().map(|s| tag(key, 3, &s)).collect();
    let mut result = HashMap::new();
    for path in sheets.values() {
        let scope = tag(key, 0, path);
        let mut reader = Reader::from_str(xml(parts, path)?);
        let mut current_row = None;
        let mut last_row = 0;
        let mut address = None;
        let mut shared = false;
        let mut value = None;
        let mut formula = None;
        loop {
            match reader.read_event().ok()? {
                Event::Start(e) => match e.name().as_ref() {
                    "row" if current_row.is_none() => {
                        let n = attr(&e, "r")?.parse::<u32>().ok()?;
                        if n <= last_row || n > 1048576 {
                            return None;
                        }
                        current_row = Some(n);
                        last_row = n;
                    }
                    "c" if address.is_none() => {
                        let raw = attr(&e, "r")?;
                        let boundary = raw.find(|c: char| c.is_ascii_digit())?;
                        let (col, row) = raw.split_at(boundary);
                        if !(1..=3).contains(&col.len())
                            || (col.len() == 3 && col > "XFD")
                            || !col.bytes().all(|c| c.is_ascii_uppercase())
                            || row.starts_with('0')
                            || row.parse::<u32>().ok()? != current_row?
                        {
                            return None;
                        }
                        address = Some(tag(&scope, 1, &raw));
                        shared = match attr(&e, "t").as_deref() {
                            None | Some("n") => false,
                            Some("s") => true,
                            _ => return None,
                        };
                    }
                    "v" if address.is_some() && value.is_none() => {
                        value = Some(reader.read_text(e.name()).ok()?.to_string())
                    }
                    "f" if address.is_some()
                        && formula.is_none()
                        && e.attributes().next().is_none() =>
                    {
                        formula = Some(reader.read_text(e.name()).ok()?.to_string())
                    }
                    "worksheet" | "sheetData" => (),
                    _ => return None,
                },
                Event::End(e) if e.name().as_ref() == "c" => {
                    let digest = if let Some(f) = formula.take() {
                        if f.is_empty() || shared {
                            return None;
                        }
                        (true, tag(&scope, 2, &f))
                    } else {
                        let raw = value.as_ref()?;
                        if shared {
                            (false, *strings.get(raw.parse::<usize>().ok()?)?)
                        } else {
                            raw.parse::<i64>().ok()?;
                            (false, tag(&scope, 4, raw))
                        }
                    };
                    if result.len() >= 10_000 || result.insert(address.take()?, digest).is_some() {
                        return None;
                    }
                    value = None;
                }
                Event::End(e) if e.name().as_ref() == "row" => current_row = None,
                Event::Eof => break,
                Event::Empty(e) if e.name().as_ref() == "sheetData" => (),
                Event::Text(t) if t.trim().is_empty() => (),
                Event::End(_) => (),
                _ => return None,
            }
        }
    }
    Some(result)
}

// Added, changed, deleted, changed formulas (already included in changed).
pub fn match_sheets(a: &Parts, b: &Parts) -> Option<(usize, usize, usize, usize)> {
    for name in ["xl/workbook.xml", "xl/_rels/workbook.xml.rels"] {
        if xml(a, name)? != xml(b, name)? {
            return None;
        }
    }
    let key = &[7; 32];
    let (old, new) = (cells(a, key)?, cells(b, key)?);
    let removed = old.keys().filter(|k| !new.contains_key(*k)).count();
    let added = new.keys().filter(|k| !old.contains_key(*k)).count();
    let mut changed = 0;
    let mut formulas = 0;
    for (address, value) in &old {
        if let Some(next) = new.get(address)
            && value != next
        {
            changed += 1;
            formulas += usize::from(value.0 || next.0);
        }
    }
    // No mass row movement inference in this small fixture experiment.
    (removed + added + changed <= 32).then_some((added, changed, removed, formulas))
}

fn deck(parts: &Parts) -> Option<Vec<(u32, Tag, Tag)>> {
    bounded(parts)?;
    let total = count(parts.clone(), read_pptx).ok()? as usize;
    if total == 0 {
        return None;
    }
    let mut mapping = links(parts, "ppt", "ppt/_rels/presentation.xml.rels", "slide")?;
    let mut reader = Reader::from_str(xml(parts, "ppt/presentation.xml")?);
    let mut result = Vec::new();
    loop {
        match reader.read_event().ok()? {
            Event::Empty(e) if e.name().as_ref() == "p:sldId" => {
                let id = attr(&e, "id")?.parse().ok()?;
                let path = mapping.remove(&attr(&e, "r:id")?)?;
                let runs = groups(xml(parts, &path)?, "a:p", "a:t")?;
                if runs.is_empty() {
                    return None;
                }
                result.push((
                    id,
                    tag(&[7; 32], 6, &path),
                    tag(&[7; 32], 5, &serde_json::to_string(&runs).ok()?),
                ));
            }
            Event::Eof => return (result.len() == total && mapping.is_empty()).then_some(result),
            _ => (),
        }
    }
}
pub fn match_slides(a: &Parts, b: &Parts) -> Option<(usize, usize)> {
    if xml(a, "ppt/_rels/presentation.xml.rels")? != xml(b, "ppt/_rels/presentation.xml.rels")? {
        return None;
    }
    let (old, new) = (deck(a)?, deck(b)?);
    let mut prior = HashMap::new();
    for (i, (id, path, digest)) in old.into_iter().enumerate() {
        if prior.insert(id, (i, path, digest)).is_some() {
            return None;
        }
    }
    let mut changed = 0;
    let mut tails = Vec::new();
    for (id, path, digest) in &new {
        let (i, target, before) = prior.remove(id)?;
        if target != *path {
            return None;
        }
        changed += usize::from(before != *digest);
        let k = tails.partition_point(|&n| n < i);
        if k == tails.len() {
            tails.push(i);
        } else {
            tails[k] = i;
        }
    }
    prior
        .is_empty()
        .then_some((changed, new.len() - tails.len()))
}
