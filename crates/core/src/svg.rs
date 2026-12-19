//! Static SVG structure for local comparison. Nothing is resolved, loaded or
//! run: a DOCTYPE, a custom entity or a script rejects the file, and external
//! references are only counted. Element digests cover the kind and sorted
//! attributes without `id`, with references to ids replaced by the target's
//! position, so regenerated ids and attribute order are not changes.
use crate::local::{Basis, Keyed, Result};
use crate::reader::details::alignment;
use quick_xml::{Reader, XmlVersion, events::Event};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, time::Instant};

const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const MAX_ELEMENTS: usize = 100_000;
const KINDS: &[&str] = &[
    "svg", "g", "path", "rect", "circle", "ellipse", "line", "polyline", "polygon", "text", "use",
    "defs", "image",
];
const STYLE: &[&str] = &[
    "style",
    "class",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-dasharray",
    "stroke-linecap",
    "stroke-linejoin",
    "opacity",
    "color",
    "display",
    "visibility",
    "font-family",
    "font-size",
    "font-weight",
];
const TRANSFORM: &[&str] = &["transform", "gradientTransform", "patternTransform"];

fn kind(name: &str) -> u64 {
    KINDS.iter().position(|k| *k == name).unwrap_or(KINDS.len()) as u64
}

struct Element {
    kind: u64,
    attributes: Vec<(String, String)>,
    text: String,
}

/// Every element in document order, after the safety checks.
fn elements(bytes: &[u8], deadline: Instant) -> Result<Vec<Element>> {
    let text = std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
        .map_err(|_| "unsupported_encoding")?;
    let mut xml = Reader::from_str(text);
    xml.config_mut().expand_empty_elements = true;
    let mut out: Vec<Element> = vec![];
    let mut open: Vec<usize> = vec![];
    let mut root = false;
    loop {
        if out.len().is_multiple_of(256)
            && (Instant::now() >= deadline || crate::reader::cancelled())
        {
            return Err(LIMIT);
        }
        match xml.read_event().map_err(|_| BAD)? {
            Event::Start(tag) => {
                if open.len() >= 256 || out.len() >= MAX_ELEMENTS {
                    return Err(LIMIT);
                }
                let local = tag.local_name();
                let name: &str = local.as_ref();
                if open.is_empty() {
                    if root || name != "svg" {
                        return Err("unsupported");
                    }
                    root = true;
                }
                if name == "script" || name == "foreignObject" {
                    return Err("script");
                }
                let mut attributes = vec![];
                for a in tag.attributes().with_checks(true) {
                    let a = a.map_err(|_| BAD)?;
                    let key: String = a.key.local_name().as_ref().to_owned();
                    // Bytes, not `&key[..2]`: names may start with any character.
                    if key.len() > 2 && key.as_bytes()[..2].eq_ignore_ascii_case(b"on") {
                        return Err("script");
                    }
                    let value = a
                        .normalized_value(XmlVersion::Explicit1_0)
                        .map_err(|_| BAD)?;
                    attributes.push((key, value.into_owned()));
                }
                open.push(out.len());
                out.push(Element {
                    kind: kind(name),
                    attributes,
                    text: String::new(),
                });
            }
            Event::End(_) => {
                open.pop().ok_or(BAD)?;
            }
            Event::Text(t) => {
                let t = t.xml_content(XmlVersion::Explicit1_0);
                match open.last() {
                    Some(&i) => out[i].text.push_str(t.trim()),
                    None if !t.trim().is_empty() => return Err(BAD),
                    None => {}
                }
            }
            Event::CData(c) => {
                if let Some(&i) = open.last() {
                    out[i]
                        .text
                        .push_str(&c.xml_content(XmlVersion::Explicit1_0));
                }
            }
            Event::GeneralRef(r) => {
                let c = match r.resolve_char_ref().map_err(|_| BAD)? {
                    Some(c) => c.to_string(),
                    None => quick_xml::escape::resolve_xml_entity(&r)
                        .ok_or("entity")?
                        .to_owned(),
                };
                if let Some(&i) = open.last() {
                    out[i].text.push_str(&c);
                }
            }
            Event::DocType(_) => return Err("doctype"),
            Event::Eof => break,
            _ => {}
        }
    }
    if !open.is_empty() || !root {
        return Err(BAD);
    }
    Ok(out)
}

/// A local reference: `#id` or `url(#id)`. Anything else is external.
fn reference(value: &str) -> Option<&str> {
    let v = value.trim();
    v.strip_prefix('#').or_else(|| {
        v.strip_prefix("url(")?
            .strip_suffix(')')?
            .trim_matches(['\'', '"'])
            .strip_prefix('#')
    })
}

pub(crate) fn read(bytes: &[u8], key: &[u8; 32], deadline: Instant) -> Result<Basis> {
    let all = elements(bytes, deadline)?;
    let ids: HashMap<&str, usize> = all
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let id = e.attributes.iter().find(|(k, _)| k == "id")?;
            Some((id.1.as_str(), i))
        })
        .collect();
    let mut basis = Basis::new("svg");
    let (item, part) = (
        Keyed::new(key, b"svg-element"),
        Keyed::new(key, b"svg-part"),
    );
    let mut lists: [Vec<u64>; 5] = Default::default();
    let mut counts = vec![0i64; KINDS.len() + 1];
    let (mut external, mut hidden) = (0, 0);
    for e in &all {
        counts[e.kind as usize] += 1;
        let mut attributes: Vec<(&str, String)> = vec![];
        for (k, v) in &e.attributes {
            if k == "id" {
                continue;
            }
            let value = match reference(v) {
                Some(target) => format!("#@{}", ids.get(target).map_or(-1, |&i| i as i64)),
                None if k == "href" && !v.trim_start().starts_with("data:") => {
                    external += 1;
                    v.clone()
                }
                None => v.clone(),
            };
            if (k == "display" && v.trim() == "none") || (k == "visibility" && v.trim() == "hidden")
            {
                hidden += 1;
            }
            attributes.push((k, value));
        }
        attributes.sort();
        let group = |names: &[&str], inside: bool| {
            let mut parts = vec![e.kind.to_le_bytes().to_vec()];
            for (k, v) in &attributes {
                if names.contains(k) == inside {
                    parts.push(k.as_bytes().to_vec());
                    parts.push(v.as_bytes().to_vec());
                }
            }
            if !inside {
                parts.push(e.text.as_bytes().to_vec());
            }
            parts
        };
        let digest = |k: &Keyed, parts: Vec<Vec<u8>>| {
            k.digest(&parts.iter().map(Vec::as_slice).collect::<Vec<_>>())
        };
        let mut geometry: Vec<&str> = STYLE.to_vec();
        geometry.extend(TRANSFORM);
        let full = group(&[], false);
        lists[0].push(digest(&item, full));
        lists[1].push(digest(&part, group(&geometry, false)));
        lists[2].push(digest(&part, group(STYLE, true)));
        lists[3].push(digest(&part, group(TRANSFORM, true)));
        lists[4].push(e.kind);
    }
    basis.set("elements", all.len());
    for (name, n) in KINDS.iter().zip(&counts) {
        if *n > 0 {
            basis.values.insert(*name, *n);
        }
    }
    basis.values.insert("external", external);
    basis.values.insert("hidden", hidden);
    let [items, shape, style, transform, kinds] = lists;
    basis.lists.insert("items", items);
    basis.lists.insert("geometry", shape);
    basis.lists.insert("style", style);
    basis.lists.insert("transform", transform);
    basis.lists.insert("kinds", kinds);
    Ok(basis)
}

pub(crate) fn compare(old: &Basis, new: &Basis) -> Map<String, Value> {
    let mut out = Map::new();
    let found = alignment(old.list("items"), new.list("items"));
    out.insert("elements_moved".into(), json!(found.moves));
    out.insert("elements_changed".into(), json!(found.edits));
    out.insert("elements_added".into(), json!(found.added));
    out.insert("elements_removed".into(), json!(found.removed));
    if found.undecided > 0 {
        out.insert("elements_undecided".into(), json!(found.undecided));
    }
    let mut parts = [0; 3];
    for &(i, j) in &found.edited {
        for (n, list) in ["geometry", "style", "transform"].iter().enumerate() {
            if old.list(list).get(i) != new.list(list).get(j) {
                parts[n] += 1;
            }
        }
    }
    for (n, name) in ["geometry_changed", "style_changed", "transform_changed"]
        .iter()
        .enumerate()
    {
        out.insert((*name).into(), json!(parts[n]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(a: &str, b: &str) -> Value {
        crate::local::compare_bytes("svg", a.as_bytes(), b.as_bytes()).unwrap()["changes"].clone()
    }

    #[test]
    fn unsafe_content_is_rejected_without_resolving() {
        let inspect = |s: &str| crate::local::inspect_bytes("svg", s.as_bytes());
        assert_eq!(
            inspect("<!DOCTYPE svg [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><svg>&x;</svg>")
                .unwrap_err(),
            "doctype"
        );
        assert_eq!(
            inspect("<svg><text>&x;</text></svg>").unwrap_err(),
            "entity"
        );
        assert_eq!(
            inspect("<svg><script>alert(1)</script></svg>").unwrap_err(),
            "script"
        );
        assert_eq!(inspect("<svg onload=\"x()\"/>").unwrap_err(), "script");
        assert_eq!(inspect("<html/>").unwrap_err(), "unsupported");
        assert_eq!(inspect("<svg><g></svg>").unwrap_err(), "damaged");
        let v = inspect("<svg xmlns:xlink=\"http://www.w3.org/1999/xlink\"><image xlink:href=\"http://example.invalid/a.png\"/><rect/></svg>").unwrap();
        assert_eq!(
            (
                v["metrics"]["external"].as_i64(),
                v["metrics"]["image"].as_i64()
            ),
            (Some(1), Some(1))
        );
    }

    #[test]
    fn ids_and_attribute_order_are_not_changes() {
        let a = "<svg><defs><circle id=\"a1\" r=\"2\"/></defs><use href=\"#a1\" x=\"1\" y=\"2\"/><rect width=\"3\" fill=\"url(#a1)\"/></svg>";
        let b = "<svg><defs><circle r=\"2\" id=\"zz\"/></defs><use y=\"2\" x=\"1\" href=\"#zz\"/><rect fill=\"url('#zz')\" width=\"3\"/></svg>";
        let c = diff(a, b);
        for k in [
            "elements_changed",
            "elements_added",
            "elements_removed",
            "elements_moved",
        ] {
            assert_eq!(c[k], 0, "{k}: {c}");
        }
    }

    #[test]
    fn transform_style_and_order_are_separated() {
        let a = "<svg><rect width=\"1\"/><circle r=\"1\"/><path d=\"M0 0\"/></svg>";
        let c = diff(
            a,
            &a.replace(
                "<circle r=\"1\"/>",
                "<circle r=\"1\" transform=\"matrix(1 0 0 1 5 5)\"/>",
            ),
        );
        assert_eq!(
            (
                c["elements_changed"].as_u64(),
                c["transform_changed"].as_u64(),
                c["geometry_changed"].as_u64()
            ),
            (Some(1), Some(1), Some(0))
        );
        let c = diff(
            a,
            &a.replace("<circle r=\"1\"/>", "<circle r=\"1\" fill=\"red\"/>"),
        );
        assert_eq!(
            (c["style_changed"].as_u64(), c["geometry_changed"].as_u64()),
            (Some(1), Some(0))
        );
        let c = diff(
            a,
            "<svg><rect width=\"1\"/><path d=\"M0 0\"/><circle r=\"1\"/></svg>",
        );
        assert_eq!(c["elements_moved"], 1);
        let c = diff(a, &a.replace("</svg>", "<text>새 글</text></svg>"));
        assert_eq!(c["elements_added"], 1);
    }
}
