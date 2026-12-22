//! Follow the HWPX spine and extract the main text and table cells in order.
//! https://tech.hancom.com/hwpxformat/
//! https://tech.hancom.com/python-hwpx-parsing-2/
use crate::package::{Package, get, safe};
use quick_xml::{
    XmlVersion,
    escape::resolve_xml_entity,
    events::{BytesStart, Event},
    name::{Namespace, NamespaceResolver, ResolveResult::Bound},
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    time::Instant,
};

type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const UNKNOWN: &str = "unsupported";
const OPF: &str = "http://www.idpf.org/2007/opf/";
const SEC: &str = "http://www.hancom.co.kr/hwpml/2011/section";
const HP: &str = "http://www.hancom.co.kr/hwpml/2011/paragraph";

/// The returned IDs and text are transient input to the keyed comparator.
/// Neither field is suitable for export, logging or direct storage.
pub fn read_hwpx(file: &File) -> Result<Vec<(String, String)>> {
    with_layout(file, None)
}

pub(crate) fn with_layout(
    mut file: &File,
    layout: Option<&mut crate::reader::details::Layout>,
) -> Result<Vec<(String, String)>> {
    if crate::reader::cancelled() {
        return Err(LIMIT);
    }
    let initial = file.stream_position().map_err(|_| BAD)?;
    let result = sections(file, layout);
    file.seek(SeekFrom::Start(initial)).map_err(|_| BAD)?;
    result
}

fn sections(
    file: &File,
    mut layout: Option<&mut crate::reader::details::Layout>,
) -> Result<Vec<(String, String)>> {
    let mut archive = Package::open(file)?;
    let mut index = Index::default();
    let mut remaining = 16 * 1024 * 1024;
    archive.read("Contents/content.hpf", |input, deadline| {
        parse(
            input,
            deadline,
            Some(&mut index),
            &mut String::new(),
            &mut remaining,
            None,
        )
    })?;
    let mut output = Vec::new();
    for id in index.spine {
        // Remove the reference exactly once, even for non-body entries.
        let path = index.items.remove(&id).ok_or(BAD)?;
        if path == "Contents/header.xml" {
            continue;
        }
        if !section_path(&path) {
            return Err(UNKNOWN);
        }
        if let Some(l) = layout.as_deref_mut() {
            l.section();
        }
        let mut body = String::new();
        archive.read(&path, |input, deadline| {
            parse(
                input,
                deadline,
                None,
                &mut body,
                &mut remaining,
                layout.as_deref_mut(),
            )
        })?;
        output.push((id, body));
    }
    if output.is_empty() || index.items.values().any(|p| section_path(p)) {
        return Err(BAD);
    }
    Ok(output)
}

fn section_path(path: &str) -> bool {
    path.strip_prefix("Contents/section")
        .and_then(|tail| tail.strip_suffix(".xml"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|v| v.is_ascii_digit()))
}

#[derive(Default)]
struct Index {
    items: HashMap<String, String>,
    paths: HashSet<String>,
    spine: Vec<String>,
    has_manifest: bool,
    has_spine: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Package,
    Manifest,
    Spine,
    Section,
    Paragraph,
    Run,
    Text,
    Mark,
    Table,
    Row,
    Cell,
    CellBody,
    Ignore,
}

impl Index {
    fn open(
        &mut self,
        parent: Option<Scope>,
        ns: &NamespaceResolver,
        tag: &BytesStart<'_>,
    ) -> Result<Scope> {
        use Scope::*;
        let (space, name) = ns.resolve_element(tag.name());
        if !matches!(
            space,
            Bound(Namespace(OPF | "http://www.idpf.org/2007/opf"))
        ) {
            return Err(BAD);
        }
        Ok(match (parent, name.as_ref()) {
            (None, "package") => Package,
            (Some(Package), "metadata") => Ignore,
            (Some(Package), "manifest") if !self.has_manifest => {
                self.has_manifest = true;
                Manifest
            }
            (Some(Package), "spine") if !self.has_spine => {
                self.has_spine = true;
                Spine
            }
            (Some(Manifest), "item") => {
                if self.items.len() >= 10_000 {
                    return Err(LIMIT);
                }
                let id = get(tag, "id")?;
                let mut path = get(tag, "href")?;
                if !path.contains('/') && (path == "header.xml" || path.starts_with("section")) {
                    path = format!("Contents/{path}");
                }
                if !safe(&path)
                    || !self.paths.insert(path.to_ascii_lowercase())
                    || self.items.insert(id, path).is_some()
                {
                    return Err(BAD);
                }
                Mark
            }
            (Some(Spine), "itemref") => {
                if self.spine.len() >= 10_000 {
                    return Err(LIMIT);
                }
                self.spine.push(get(tag, "idref")?);
                Mark
            }
            _ => return Err(BAD),
        })
    }
}

fn body_scope(
    parent: Option<Scope>,
    ns: &NamespaceResolver,
    tag: &BytesStart<'_>,
    body: &mut String,
    remaining: &mut usize,
) -> Result<Scope> {
    use Scope::*;
    let (space, name) = ns.resolve_element(tag.name());
    let name = name.as_ref();
    if parent.is_none() {
        return if space == Bound(Namespace(SEC)) && name == "sec" {
            Ok(Section)
        } else {
            Err(BAD)
        };
    }
    if space != Bound(Namespace(HP)) {
        return Err(UNKNOWN);
    }
    if matches!(
        name,
        "insertBegin" | "insertEnd" | "deleteBegin" | "deleteEnd" | "switch"
    ) {
        return Err(UNKNOWN);
    }
    Ok(match (parent, name) {
        (Some(Section | CellBody), "p") => Paragraph,
        (Some(Paragraph), "run") => Run,
        (Some(Run), "t") => Text,
        (Some(Run), "tbl") => Table,
        (Some(Table), "tr") => Row,
        (Some(Row), "tc") => Cell,
        (Some(Cell), "subList") => CellBody,
        (Some(Text), _) => {
            let text = match name {
                "tab" => "\t",
                "lineBreak" => "\n",
                "nbSpace" => "\u{a0}",
                "fwSpace" => "\u{3000}",
                "hyphen" => "\u{ad}",
                "markpenBegin" | "markpenEnd" | "titleMark" => "",
                _ => return Err(UNKNOWN),
            };
            append(body, text, remaining)?;
            Mark
        }
        (Some(Mark | Section), _) | (_, "p" | "run" | "t" | "tbl" | "tr" | "tc" | "subList") => {
            return Err(BAD);
        }
        // A control can contain notes, headers or field instructions. A
        // displayed field result in the next hp:t is still counted once.
        _ => Ignore,
    })
}

fn append(body: &mut String, text: &str, remaining: &mut usize) -> Result<()> {
    *remaining = remaining.checked_sub(text.len()).ok_or(LIMIT)?;
    body.push_str(text);
    Ok(())
}

fn parse(
    input: &mut dyn Read,
    deadline: Instant,
    mut index: Option<&mut Index>,
    body: &mut String,
    remaining: &mut usize,
    mut layout: Option<&mut crate::reader::details::Layout>,
) -> Result<()> {
    let limited = std::cell::Cell::new(false);
    let mut xml = crate::package::xml_reader(input, deadline, &limited);
    let mut stack = Vec::new();
    let mut found = false;
    let mut paragraph = false;
    let mut buf = Vec::new();
    loop {
        let parent = stack.last().copied();
        match crate::package::event(&mut xml, &mut buf)? {
            Event::Start(tag) => {
                if stack.len() >= 128 || tag.len() > 64 * 1024 {
                    return Err(LIMIT);
                }
                if parent.is_none() && found {
                    return Err(BAD);
                }
                found = true;
                // A tracked range may start inside a control and continue in the main story.
                let (space, name) = xml.resolver().resolve_element(tag.name());
                if index.is_none()
                    && space == Bound(Namespace(HP))
                    && matches!(
                        name.as_ref(),
                        "insertBegin" | "insertEnd" | "deleteBegin" | "deleteEnd"
                    )
                {
                    return Err(UNKNOWN);
                }
                let scope = if parent == Some(Scope::Ignore) {
                    Scope::Ignore
                } else if let Some(manifest) = index.as_mut() {
                    manifest.open(parent, xml.resolver(), &tag)?
                } else {
                    body_scope(parent, xml.resolver(), &tag, body, remaining)?
                };
                if let Some(layout) = layout.as_deref_mut() {
                    match scope {
                        Scope::Paragraph => layout.mark(body.len()),
                        Scope::Table => layout.table = true,
                        _ => (),
                    }
                }
                paragraph |= scope == Scope::Paragraph;
                stack.push(scope);
            }
            Event::End(_) => {
                stack.pop().ok_or(BAD)?;
            }
            Event::Text(t) if parent == Some(Scope::Text) => {
                append(body, &t.xml_content(XmlVersion::Explicit1_0), remaining)?
            }
            Event::CData(t) if parent == Some(Scope::Text) => {
                append(body, &t.xml_content(XmlVersion::Explicit1_0), remaining)?
            }
            Event::Text(t) if parent != Some(Scope::Ignore) && !t.trim().is_empty() => {
                return Err(BAD);
            }
            Event::CData(_) if parent != Some(Scope::Ignore) => return Err(BAD),
            Event::GeneralRef(r) => {
                let mut utf8 = [0; 4];
                let value = match r.resolve_char_ref().map_err(|_| BAD)? {
                    Some(c) => c.encode_utf8(&mut utf8),
                    None => resolve_xml_entity(&r).ok_or(BAD)?,
                };
                if parent == Some(Scope::Text) {
                    append(body, value, remaining)?
                } else if parent != Some(Scope::Ignore) {
                    return Err(BAD);
                }
            }
            Event::DocType(_) => return Err(UNKNOWN),
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() || !found || (index.is_none() && !paragraph) {
        return Err(BAD);
    }
    Ok(())
}

// One block of length and one opaque section ID precede each run of encrypted
// grapheme tokens. Never permit matches across a section boundary.
use crate::text::{MAX_GRAPHEMES, Tokens, compare_text, tokens};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::time::Duration;

pub(crate) fn capture(
    file: &File,
    key: &[u8; 32],
    extra: &mut crate::store::detail::Extras,
) -> Result<(usize, Tokens)> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut out = vec![];
    let mut count = 0;
    let mut layout = crate::reader::details::Layout::default();
    let parts = with_layout(file, Some(&mut layout))?;
    for (id, body) in &parts {
        let values = tokens(body, key, deadline).ok_or(LIMIT)?;
        count += values.len();
        if count > MAX_GRAPHEMES {
            return Err(LIMIT);
        }
        let mut header = [0u8; 32];
        header[..4].copy_from_slice(&(values.len() as u32).to_le_bytes());
        let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| BAD)?;
        mac.update(b"hwpx:section:1:");
        mac.update(id.as_bytes());
        out.push(header);
        out.push(mac.finalize().into_bytes().into());
        out.extend(values);
    }
    extra.paragraphs = layout.collect(key, &parts);
    Ok((count, out))
}
fn unpack(mut blocks: &[[u8; 32]]) -> Option<std::collections::BTreeMap<[u8; 32], Tokens>> {
    let mut out = std::collections::BTreeMap::new();
    while !blocks.is_empty() {
        let header = blocks.first()?;
        if header[4..].iter().any(|v| *v != 0) {
            return None;
        }
        let n = u32::from_le_bytes(header[..4].try_into().ok()?) as usize;
        let id = *blocks.get(1)?;
        if out.insert(id, blocks.get(2..2 + n)?.to_vec()).is_some() {
            return None;
        }
        blocks = &blocks[2 + n..];
    }
    (!out.is_empty()).then_some(out)
}
pub(crate) fn compare(a: &[[u8; 32]], b: &[[u8; 32]]) -> Option<serde_json::Value> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let old = unpack(a)?;
    let new = unpack(b)?;
    if old.len() != new.len() {
        return None;
    }
    let (mut added, mut removed) = (0, 0);
    for (id, current) in new {
        let (plus, minus) = compare_text(old.get(&id)?, &current, deadline)?;
        added += plus;
        removed += minus;
    }
    Some(serde_json::json!({"characters_added":added,"characters_removed":removed}))
}
