//! Fixture-only comparison. The shipping package reader must independently
//! agree on every included character before the experiment produces a basis.
use hmac::{Hmac, KeyInit, Mac};
use quick_xml::{Reader, events::Event};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

type Tag = [u8; 32];
pub struct Paragraph {
    scope: Tag,
    id: Option<Tag>,
    text: Tag,
}

fn tag(key: &Tag, domain: u8, bytes: &[u8]) -> Tag {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(&[domain]);
    mac.update(bytes);
    mac.finalize().into_bytes().into()
}

pub fn scan(xml: &str, body: &str, key: &Tag, part: &[u8]) -> Option<Vec<Paragraph>> {
    if xml.len() > 1024 * 1024 {
        return None;
    }
    let mut source = Reader::from_str(xml);
    let part = tag(key, 0, part);
    let mut scope = part;
    let mut cells = 0u32;
    let mut active = false;
    let mut nested_table = false;
    let mut outer_end = false;
    let mut inside_text = false;
    let mut id = None;
    let mut text = String::new();
    let mut result = Vec::new();
    let mut remaining = body;
    loop {
        match source.read_event().ok()? {
            Event::Start(e) => match e.name().as_ref() {
                "w:p" | "hp:p" if !active && result.len() < 10_000 => {
                    active = true;
                    for a in e.attributes() {
                        let a = a.ok()?;
                        if matches!(a.key.as_ref(), "w14:paraId" | "id") {
                            id = Some(tag(&scope, 1, a.value.as_bytes()));
                        }
                    }
                }
                "w:t" | "hp:t" if active && !inside_text => inside_text = true,
                "w:tc" | "hp:tc" if !active && scope == part => {
                    cells += 1;
                    scope = tag(&part, 2, &cells.to_be_bytes());
                }
                "hp:tbl"
                    if active
                        && text.is_empty()
                        && !inside_text
                        && scope == part
                        && !nested_table
                        && !outer_end =>
                {
                    nested_table = true;
                    active = false;
                    id = None;
                }
                "w:rPr" | "w:document" | "w:body" | "w:r" | "w:tbl" | "w:tr" | "hp:run"
                | "hs:sec" | "hp:tr" | "hp:subList" => (),
                _ => return None,
            },
            Event::Decl(_) if result.is_empty() && !active => (),
            Event::Empty(e)
                if matches!(e.name().as_ref(), "w:b" | "w:i") && active && !inside_text => {}
            Event::GeneralRef(e) if inside_text => match e.resolve_char_ref().ok()? {
                Some(c) => text.push(c),
                None => text.push_str(quick_xml::escape::resolve_xml_entity(&e)?),
            },
            Event::CData(e) if inside_text => text.push_str(&e),
            Event::Text(e) if inside_text => text.push_str(&e),
            Event::Text(e) if e.as_ref().trim_ascii().is_empty() => (),
            Event::End(e) => match e.name().as_ref() {
                "w:t" | "hp:t" => inside_text = false,
                "w:tc" | "hp:tc" => scope = part,
                "hp:tbl" if nested_table && !active && scope == part => {
                    nested_table = false;
                    outer_end = true;
                    active = true;
                }
                "hp:p" if outer_end && text.is_empty() => {
                    outer_end = false;
                    active = false;
                }
                "w:p" | "hp:p" if !outer_end => {
                    if text.is_empty() {
                        return None;
                    }
                    remaining = remaining.strip_prefix(&text)?;
                    let normalized: String = text.nfc().collect();
                    result.push(Paragraph {
                        scope,
                        id: id.take(),
                        text: tag(&scope, 3, normalized.as_bytes()),
                    });
                    text.clear();
                    active = false;
                }
                "hp:p" | "hp:tbl" => return None,
                _ => (),
            },
            Event::Eof => {
                return (!nested_table && !active && remaining.is_empty() && !result.is_empty())
                    .then_some(result);
            }
            _ => return None,
        }
    }
}

// Return edits and the minimum number of movement candidates. Decline
// split/merge, duplicate text and contradictory identifiers.
pub fn align_paragraphs(old: &[Paragraph], new: &[Paragraph]) -> Option<(usize, usize)> {
    if old.len() != new.len() || old.is_empty() {
        return None;
    }
    let mut indices = HashMap::new();
    let mut ids = HashMap::new();
    for (i, p) in old.iter().enumerate() {
        if indices.insert(p.text, i).is_some() || p.id.is_some_and(|id| ids.insert(id, i).is_some())
        {
            return None;
        }
    }
    let mut seen = HashSet::new();
    let mut used = HashSet::new();
    let mut edits = 0;
    let mut tails = Vec::new();
    for (i, p) in new.iter().enumerate() {
        if !seen.insert(p.text) {
            return None;
        }
        let prior = if let Some(&j) = indices.get(&p.text) {
            j
        } else {
            let j = if let Some(id) = p.id {
                *ids.get(&id)?
            } else {
                i
            };
            if i == 0
                || i + 1 >= old.len()
                || j == 0
                || j + 1 >= old.len()
                || old[j - 1].scope != p.scope
                || old[j + 1].scope != p.scope
                || old[j - 1].text != new[i - 1].text
                || old[j + 1].text != new[i + 1].text
            {
                return None;
            }
            edits += 1;
            j
        };
        if !used.insert(prior) || old[prior].id != p.id || old[prior].scope != p.scope {
            return None;
        }
        let k = tails.partition_point(|&n| n < prior);
        if k == tails.len() {
            tails.push(prior);
        } else {
            tails[k] = prior;
        }
    }
    Some((edits, new.len() - tails.len()))
}
