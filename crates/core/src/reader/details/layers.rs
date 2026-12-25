//! Only equality of keyed identifiers and attributes survives the parser.
use super::{Tag, paragraphs::increasing};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Item {
    id: Tag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<Tag>,
    position: Option<Tag>,
    visible: bool,
    opacity: u8,
}
impl Item {
    pub fn new(id: &[u8], pos: Option<&[u8]>, visible: bool, opacity: u8) -> Self {
        Self {
            id: Sha256::digest(id).into(),
            name: None,
            position: pos.map(|v| Sha256::digest(v).into()),
            visible,
            opacity,
        }
    }
    pub fn protect(&mut self, f: impl Fn(&mut Tag)) {
        f(&mut self.id);
        if let Some(name) = &mut self.name {
            f(name);
        }
        if let Some(p) = &mut self.position {
            f(p);
        }
    }
}

pub(crate) fn compare(a: &[Item], b: &[Item], facts: &mut BTreeMap<String, i64>) {
    let old: HashMap<_, _> = a.iter().enumerate().map(|(i, v)| (v.id, (i, v))).collect();
    let mut seen = HashSet::new();
    if old.len() != a.len() || b.iter().any(|v| !seen.insert(v.id)) {
        return;
    }
    let mut order = Vec::new();
    let (mut visibility, mut opacity, mut shifted) = (0, 0, 0);
    let mut renamed = 0;
    let mut positions = true;
    for item in b {
        if let Some(&(index, previous)) = old.get(&item.id) {
            if previous.name.is_some() && item.name.is_some() && item.name != previous.name {
                renamed += 1;
            }
            order.push(index);
            visibility += i64::from(item.visible != previous.visible);
            opacity += i64::from(item.opacity != previous.opacity);
            positions &= item.position.is_some() && previous.position.is_some();
            shifted += i64::from(item.position != previous.position);
        }
    }
    if renamed > 0 {
        facts.insert("layers_renamed".into(), renamed);
    }
    let common = order.len();
    facts.insert("layers_added".into(), (b.len() - common) as i64);
    facts.insert("layers_removed".into(), (a.len() - common) as i64);
    facts.insert(
        "layer_moves".into(),
        (common - increasing(order).len()) as i64,
    );
    facts.insert("visibility_changes".into(), visibility);
    facts.insert("opacity_changes".into(), opacity);
    if positions && common > 0 {
        facts.insert("layer_position_changes".into(), shifted);
    }
}

// https://github.com/KDE/krita/blob/master/plugins/impex/libkra/kis_kra_savexml_visitor.cpp
pub(crate) fn kra(data: &[u8]) -> Option<Vec<Item>> {
    use crate::package::get;
    use quick_xml::{NsReader, events::Event};
    let mut xml = NsReader::from_reader(data);
    xml.config_mut().expand_empty_elements = true;
    let mut out = Vec::new();
    let mut stack = Vec::new();
    let mut root = false;
    loop {
        match xml.read_event().ok()? {
            Event::Start(e) => {
                let name = e.local_name();
                if name.as_ref() == "layers" && stack.len() == 2 && stack[1] == "IMAGE" {
                    if root {
                        return None;
                    }
                    root = true;
                }
                if name.as_ref() == "layer" {
                    if !root || stack.last().copied() != Some("layers") || out.len() >= 10000 {
                        return None;
                    }
                    let id = if let Ok(raw) = get(&e, "uuid") {
                        let id = raw.trim_matches(['{', '}']).to_ascii_lowercase();
                        if id.len() != 36
                            || !id.bytes().enumerate().all(|(i, c)| {
                                if matches!(i, 8 | 13 | 18 | 23) {
                                    c == b'-'
                                } else {
                                    c.is_ascii_hexdigit()
                                }
                            })
                            || id == "00000000-0000-0000-0000-000000000000"
                        {
                            return None;
                        }
                        id
                    } else {
                        let filename = get(&e, "filename").ok()?;
                        if filename.is_empty()
                            || filename.len() > 255
                            || filename.contains(['/', '\\'])
                        {
                            return None;
                        }
                        format!("file:{filename}")
                    };
                    let visible = match get(&e, "visible").ok()?.as_str() {
                        "1" => true,
                        "0" => false,
                        _ => return None,
                    };
                    let opacity = get(&e, "opacity").ok()?.parse().ok()?;
                    let kind = get(&e, "nodetype").ok()?;
                    if !kind.ends_with("layer") {
                        return None;
                    }
                    let mut item = Item::new(id.as_bytes(), None, visible, opacity);
                    item.name = get(&e, "name")
                        .ok()
                        .map(|s| Sha256::digest(s.as_bytes()).into());
                    out.push(item);
                }
                stack.push(match name.as_ref() {
                    "IMAGE" => "IMAGE",
                    "layers" => "layers",
                    "layer" => "layer",
                    _ => "",
                });
            }
            Event::End(_) => {
                stack.pop()?;
            }
            Event::Eof => return root.then_some(out),
            _ => (),
        }
    }
}
