//! Only slide-local IDs, explicit offsets and embedded image parts.
//! Never resolve a URI or compare transient relationship numbers.
use super::Tag;
use super::sheets::part;
use crate::package::{Package, get, safe};
use quick_xml::{
    NsReader,
    events::Event,
    name::{Namespace, ResolveResult::Bound},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
#[derive(Serialize, Deserialize)]
pub(super) struct Shape(pub Tag, pub Option<Tag>, pub Option<Tag>);

fn images(package: &mut Package, path: &str) -> Option<HashMap<String, String>> {
    let name = path.strip_prefix("ppt/slides/")?;
    if name.contains('/') {
        return None;
    }
    let xml = part(package, &format!("ppt/slides/_rels/{name}.rels")).ok()?;
    let mut r = NsReader::from_str(&xml);
    r.config_mut().expand_empty_elements = true;
    let mut out = HashMap::new();
    let mut ids = HashSet::new();
    let mut depth = 0usize;
    loop {
        match r.read_event().ok()? {
            Event::Start(e) => {
                let (ns, n) = r.resolver().resolve_element(e.name());
                if ns != Bound(Namespace(PKG)) {
                    return None;
                }
                match (depth, n.as_ref()) {
                    (0, "Relationships") => (),
                    (1, "Relationship") => {
                        let id = get(&e, "Id").ok()?;
                        if ids.len() >= 10000 || !ids.insert(id.clone()) {
                            return None;
                        }
                        if get(&e, "Type").ok()? == format!("{REL}/image")
                            && e.try_get_attribute("TargetMode")
                                .ok()?
                                .is_none_or(|v| v.value == "Internal")
                        {
                            let raw = get(&e, "Target").ok()?;
                            let file = raw
                                .strip_prefix("../media/")
                                .or_else(|| raw.strip_prefix("/ppt/media/"))?;
                            if !safe(file) || file.contains('/') {
                                return None;
                            }
                            out.insert(id, format!("ppt/media/{file}"));
                        }
                    }
                    _ => return None,
                }
                depth += 1;
            }
            Event::End(_) => depth = depth.checked_sub(1)?,
            Event::Eof => return (depth == 0).then_some(out),
            Event::DocType(_) => return None,
            _ => (),
        }
    }
}
pub(super) fn read(
    package: &mut Package,
    path: &str,
    xml: &str,
    cache: &mut HashMap<String, Tag>,
    left: &mut usize,
) -> Option<Vec<Shape>> {
    let mut r = NsReader::from_str(xml);
    r.config_mut().expand_empty_elements = true;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut links = None;
    let mut stack = Vec::new();
    let (mut id, mut pos, mut image) = (None, None, None);
    loop {
        match r.read_event().ok()? {
            Event::Start(e) => {
                let (ns, n) = r.resolver().resolve_element(e.name());
                let ppt =
                    matches!(ns,Bound(Namespace(v)) if crate::pptx::FORMAT.namespace.contains(&v));
                let name = match (ppt, n.as_ref()) {
                    (true, "spTree") => "tree",
                    (true, "sp" | "pic" | "cxnSp") if stack.last() == Some(&"tree") => "object",
                    (true, "grpSp" | "graphicFrame") => return None,
                    (true, "spPr") => "properties",
                    (_, "xfrm")
                        if ns == Bound(Namespace(DRAW)) && stack.last() == Some(&"properties") =>
                    {
                        "transform"
                    }
                    _ => "",
                };
                if stack.contains(&"object") {
                    match (ns, n.as_ref()) {
                        (_, "cNvPr") if ppt => {
                            let raw = get(&e, "id").ok()?.parse::<u32>().ok()?;
                            if raw == 0
                                || !seen.insert(raw)
                                || id
                                    .replace(Sha256::digest(raw.to_be_bytes()).into())
                                    .is_some()
                            {
                                return None;
                            }
                        }
                        (Bound(Namespace(DRAW)), "off") if stack.last() == Some(&"transform") => {
                            let mut digest = Sha256::new();
                            for attr in ["x", "y"] {
                                digest
                                    .update(get(&e, attr).ok()?.parse::<i64>().ok()?.to_be_bytes());
                            }
                            if pos.replace(digest.finalize().into()).is_some() {
                                return None;
                            }
                        }
                        (Bound(Namespace(DRAW)), "blip") => {
                            let mut key = None;
                            for attr in e.attributes() {
                                let attr = attr.ok()?;
                                let (space, field) = r.resolver().resolve_attribute(attr.key);
                                if space == Bound(Namespace(REL)) && field.as_ref() == "embed" {
                                    key = Some(attr.value.to_string());
                                }
                            }
                            if links.is_none() {
                                links = Some(images(package, path)?);
                            }
                            let file = links.as_ref()?.get(&key?)?;
                            if !cache.contains_key(file) {
                                let mut hash = Sha256::new();
                                package
                                    .read(file, |input, _| {
                                        let mut buf = [0; 16384];
                                        loop {
                                            let n = input.read(&mut buf).map_err(|_| "damaged")?;
                                            if n == 0 {
                                                break;
                                            }
                                            hash.update(&buf[..n]);
                                        }
                                        Ok(())
                                    })
                                    .ok()?;
                                cache.insert(file.clone(), hash.finalize().into());
                            }
                            if image.replace(*cache.get(file)?).is_some() {
                                return None;
                            }
                        }
                        _ => (),
                    }
                }
                stack.push(name);
            }
            Event::End(_) => {
                if stack.pop()? == "object" {
                    *left = left.checked_sub(1)?;
                    out.push(Shape(id.take()?, pos.take(), image.take()));
                }
            }
            Event::Eof => return stack.is_empty().then_some(out),
            _ => (),
        }
    }
}
