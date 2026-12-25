//! https://developer.sketch.com/file-format/
//! https://docs.krita.org/en/general_concepts/file_formats/file_ora.html
use super::*;
use crate::package::{Package, get, safe};
use std::{
    io::Read,
    time::{Duration, Instant},
};
type Items = BTreeMap<Tag, Item>;
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Item {
    position: Tag,
    parent: Tag,
    size: Option<Tag>,
    style: Option<Tag>,
    pixels: Option<Tag>,
    hidden: bool,
}
#[derive(Default, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Drawing {
    #[serde(with = "super::pairs")]
    items: Items,
    merged: Option<Tag>,
    ora: bool,
}
impl Drawing {
    pub(super) fn protect(&mut self, f: impl Fn(Tag) -> Tag + Copy) {
        self.merged = self.merged.map(f);
        self.items = std::mem::take(&mut self.items)
            .into_iter()
            .map(|(id, mut i)| {
                i.position = f(i.position);
                i.parent = f(i.parent);
                i.size = i.size.map(f);
                i.style = i.style.map(f);
                i.pixels = i.pixels.map(f);
                (f(id), i)
            })
            .collect();
    }
    pub fn compare(&self, b: &Self, out: &mut BTreeMap<&'static str, i64>) {
        if self.ora
            && let (Some(old), Some(new)) = (self.merged, b.merged)
        {
            out.insert("composite_changed", i64::from(old != new));
        }
        let mut edits = [0i64; 7];
        if self.ora && self.items.keys().ne(b.items.keys()) {
            return;
        }
        let mut common = 0;
        for (id, old) in &self.items {
            if let Some(new) = b.items.get(id) {
                common += 1;
                for (v, changed) in edits.iter_mut().zip([
                    old.position != new.position,
                    old.parent != new.parent,
                    old.size != new.size,
                    old.style != new.style,
                    old.hidden != new.hidden,
                    old.pixels != new.pixels,
                    old.hidden && new.hidden && old.pixels != new.pixels,
                ]) {
                    *v += i64::from(changed);
                }
            }
        }
        if !self.ora {
            out.insert("objects_added", (b.items.len() - common) as i64);
            out.insert("objects_removed", (self.items.len() - common) as i64);
        }
        for (name, count) in [
            "objects_moved",
            "parents_changed",
            "sizes_changed",
            "styles_changed",
            "visibility_changes",
            "images_changed",
            "hidden_images_changed",
        ]
        .into_iter()
        .zip(edits)
        .take(if self.ora { 7 } else { 5 })
        {
            if self.ora && matches!(name, "sizes_changed" | "styles_changed") {
                continue;
            }
            out.insert(name, count);
        }
    }
}
fn bytes(pkg: &mut Package, path: &str) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    pkg.read(path, |r, _| {
        r.take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut data)
            .map_err(|_| BAD)?;
        if data.len() > 16 * 1024 * 1024 {
            return Err(LIMIT);
        }
        Ok(())
    })?;
    Ok(data)
}
fn png(pkg: &mut Package, path: &str, left: &mut u64, end: Instant) -> Result<Tag> {
    use crate::raster::{Options, decode};
    let raw = bytes(pkg, path)?;
    let wh = raw.get(16..24).ok_or(BAD)?;
    let w = u32::from_be_bytes(wh[..4].try_into().map_err(|_| BAD)?);
    let h = u32::from_be_bytes(wh[4..].try_into().map_err(|_| BAD)?);
    *left = left.checked_sub(u64::from(w) * u64::from(h)).ok_or(LIMIT)?;
    let decoded = decode(
        &raw,
        &Options {
            legacy: false,
            tiles: false,
            frame: 128 << 20,
            buffer: 32 << 20,
            color: true,
        },
        end,
        None,
    )?;
    use sha2::{Digest, Sha256};
    Ok(Sha256::new()
        .chain_update(wh)
        .chain_update(decoded.color)
        .chain_update(decoded.pixels)
        .finalize()
        .into())
}
fn ora(pkg: &mut Package, key: &Tag, s: &mut Sample) -> Result<Drawing> {
    use quick_xml::{Reader, events::Event};
    let end = Instant::now() + Duration::from_secs(30);
    if bytes(pkg, "mimetype")? != b"image/openraster" {
        return Err("unsupported");
    }
    let xml = bytes(pkg, "stack.xml")?;
    let mut reader = Reader::from_reader(&xml[..]);
    reader.config_mut().expand_empty_elements = true;
    let mut d = Drawing {
        ora: true,
        ..Default::default()
    };
    let mut stack = Vec::new();
    let mut left = 32 * 1024 * 1024;
    let (mut root, mut groups) = (false, 0u64);
    loop {
        match reader.read_event().map_err(|_| BAD)? {
            Event::Start(e) => {
                if stack.len() >= 64 || groups + d.items.len() as u64 >= 10000 {
                    return Err(LIMIT);
                }
                let prop = |name: &str| -> Result<Option<String>> {
                    e.try_get_attribute(name)
                        .map_err(|_| BAD)?
                        .map(|_| get(&e, name))
                        .transpose()
                };
                let hidden = match prop("visibility")?.as_deref() {
                    Some("hidden") => true,
                    None | Some("visible") => false,
                    _ => return Err(BAD),
                };
                let (parent, inherited, kind) =
                    stack.last().copied().unwrap_or(([0; 32], false, 0));
                let hidden = hidden || inherited;
                match e.name().as_ref() {
                    "image" if stack.is_empty() && !root => {
                        for k in ["w", "h"] {
                            if get(&e, k)?.parse::<u32>().map_err(|_| BAD)? == 0 {
                                return Err(BAD);
                            }
                        }
                        root = true;
                        stack.push((parent, false, 1));
                    }
                    "stack" if matches!(kind, 1 | 2) => {
                        groups += 1;
                        stack.push((tag(key, 1, &groups.to_string()), hidden, 2));
                    }
                    "layer" if kind == 2 => {
                        let path = get(&e, "src")?;
                        if !safe(&path) || !path.ends_with(".png") || !path.starts_with("data/") {
                            return Err(BAD);
                        }
                        let coord = |name: &str| {
                            prop(name)?
                                .as_deref()
                                .unwrap_or("0")
                                .parse::<i32>()
                                .map_err(|_| BAD)
                        };
                        let position = tag(key, 2, &format!("{},{}", coord("x")?, coord("y")?));
                        let pixels = Some(png(pkg, &path, &mut left, end)?);
                        let item = Item {
                            position,
                            parent,
                            pixels,
                            hidden,
                            size: None,
                            style: None,
                        };
                        if d.items.insert(tag(key, 3, &path), item).is_some() {
                            return Err(BAD);
                        }
                        stack.push((parent, hidden, 3));
                    }
                    _ => return Err("unsupported"),
                }
            }
            Event::End(_) => {
                stack.pop().ok_or(BAD)?;
            }
            Event::Eof => break,
            Event::Text(t) if t.trim().is_empty() => (),
            Event::Comment(_) | Event::Decl(_) => (),
            _ => return Err(BAD),
        }
    }
    if !stack.is_empty() || !root || groups == 0 {
        return Err(BAD);
    }
    if pkg.contains("mergedimage.png") {
        d.merged = Some(png(pkg, "mergedimage.png", &mut left, end)?);
    }
    s.counts.insert("groups", groups - 1);
    s.counts.insert("layers", d.items.len() as u64);
    Ok(d)
}
fn objects(key: &Tag, items: &mut Items, parent: Tag, layers: &Value, depth: u32) -> Result<()> {
    if depth > 64 {
        return Err(LIMIT);
    }
    for v in layers.as_array().ok_or(BAD)? {
        if items.len() >= 10000 {
            return Err(LIMIT);
        }
        let identifier = v["do_objectID"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(BAD)?;
        let id = tag(key, 1, identifier);
        let frame = |a: &str, b: &str| -> Result<Tag> {
            let f = &v["frame"];
            Ok(tag(
                key,
                2,
                &format!(
                    "{},{}",
                    f[a].as_f64().ok_or(BAD)?,
                    f[b].as_f64().ok_or(BAD)?
                ),
            ))
        };
        let item = Item {
            parent,
            position: frame("x", "y")?,
            size: Some(frame("width", "height")?),
            style: Some(tag(key, 3, &v["style"].to_string())),
            pixels: None,
            hidden: v["isVisible"] == false,
        };
        if items.insert(id, item).is_some() {
            return Err(BAD);
        }
        if let Some(children) = v.get("layers") {
            objects(key, items, id, children, depth + 1)?;
        }
    }
    Ok(())
}
fn sketch(pkg: &mut Package, key: &Tag, s: &mut Sample) -> Result<Drawing> {
    let mut json = |p: &str| serde_json::from_slice::<Value>(&bytes(pkg, p)?).map_err(|_| BAD);
    let meta = json("meta.json")?;
    if !matches!(meta["version"].as_u64(), Some(136 | 137)) || meta["compatibilityVersion"] != 99 {
        return Err("unsupported");
    }
    let document = json("document.json")?;
    if document["_class"] != "document" {
        return Err(BAD);
    }
    let pages = document["pages"].as_array().ok_or(BAD)?;
    let mut d = Drawing::default();
    for page in pages {
        let path = page["_ref"].as_str().ok_or(BAD)?;
        if page["_class"] != "MSJSONFileReference" || !safe(path) || !path.starts_with("pages/") {
            return Err(BAD);
        }
        let data = json(&format!("{path}.json"))?;
        let id = data["do_objectID"].as_str().ok_or(BAD)?;
        if data["_class"] != "page" || path != format!("pages/{id}") {
            return Err(BAD);
        }
        objects(key, &mut d.items, tag(key, 0, id), &data["layers"], 0)?;
    }
    s.counts.insert("pages", pages.len() as u64);
    s.counts.insert("objects", d.items.len() as u64);
    Ok(d)
}
pub(super) fn read(file: &File, ext: &str, key: &Tag, s: &mut Sample) -> Result<()> {
    let mut pkg = Package::selected(file, |n| {
        n == "mimetype" || n.ends_with(".json") || n.ends_with(".png")
    })?;
    s.drawing = Some(if ext == "ora" {
        ora(&mut pkg, key, s)?
    } else {
        sketch(&mut pkg, key, s)?
    });
    Ok(())
}
