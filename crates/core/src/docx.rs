//! Local-only WordprocessingML reader. No relationship targets are opened or executed.
use quick_xml::{
    XmlVersion,
    escape::resolve_xml_entity,
    events::{BytesStart, Event},
    name::{Namespace, NamespaceResolver, ResolveResult},
};
use std::{
    fs::File,
    io::{BufReader, Read, Seek},
    time::{Duration, Instant},
};
use zip::{result::ZipError, unstable::read::ZipIterable};

#[derive(Debug, Default)]
pub struct Snapshot {
    pub body: String,
    pub insertions: u32,
    pub deletions: u32,
    /// As recorded by the editor, not observation dates.
    pub dates: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    Damaged,
    Unsupported,
    Limited,
    Encrypted,
}

const MAX_XML: u64 = 256 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
const MAX_DEPTH: usize = 256;
const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";

fn zip_error(error: ZipError) -> Fault {
    match error {
        ZipError::InvalidPassword | ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => {
            Fault::Encrypted
        }
        ZipError::UnsupportedArchive(_)
        | ZipError::CompressionMethodNotSupported(_)
        | ZipError::FileNotFound => Fault::Unsupported,
        _ => Fault::Damaged,
    }
}

pub fn read_docx(handle: &File) -> Result<Snapshot, Fault> {
    with_layout(handle, None)
}

pub(crate) fn with_layout(
    mut handle: &File,
    mut layout: Option<&mut crate::reader::details::Layout>,
) -> Result<Snapshot, Fault> {
    let deadline = Instant::now() + Duration::from_secs(30);
    if crate::reader::cancelled() {
        return Err(Fault::Limited);
    }
    handle.rewind().map_err(|_| Fault::Damaged)?;
    let mut magic = [0; 8];
    handle.read_exact(&mut magic).map_err(|_| Fault::Damaged)?;
    // Password-protected Office documents use a compound file instead of ZIP.
    // A legacy Office document alone is insufficient evidence of encryption.
    if magic == [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] {
        let mut prefix = Vec::new();
        handle
            .take(1024 * 1024)
            .read_to_end(&mut prefix)
            .map_err(|_| Fault::Damaged)?;
        let marker = b"E\0n\0c\0r\0y\0p\0t\0e\0d\0P\0a\0c\0k\0a\0g\0e\0";
        return Err(if prefix.windows(marker.len()).any(|w| w == marker) {
            Fault::Encrypted
        } else {
            Fault::Unsupported
        });
    }
    if !magic.starts_with(b"PK") {
        return Err(Fault::Unsupported);
    }
    let limited = std::cell::Cell::new(false);
    let failure = |error| {
        if limited.get() {
            Fault::Limited
        } else {
            zip_error(error)
        }
    };
    let mut zip = ZipIterable::try_new(
        crate::package::directory(handle, deadline, &limited),
        Default::default(),
    )
    .map_err(failure)?
    .enforce_header_consistency(true);
    if zip.len() > MAX_ENTRIES {
        return Err(Fault::Limited);
    }
    // Walk metadata once. Neither filenames nor relationship targets become OS paths.
    let mut types = None;
    let mut rels = None;
    let mut document = None;
    let mut remaining = MAX_XML;
    for entry in zip.files().map_err(failure)? {
        if limited.get() || crate::package::expired(deadline) {
            return Err(Fault::Limited);
        }
        let entry = entry.map_err(failure)?;
        let slot = match entry.name_raw() {
            b"[Content_Types].xml" => &mut types,
            b"_rels/.rels" => &mut rels,
            b"word/document.xml" => &mut document,
            _ => continue,
        };
        if !entry.is_file() || slot.is_some() {
            return Err(Fault::Damaged);
        }
        if entry.encrypted() {
            return Err(Fault::Encrypted);
        }
        if entry.compressed_size() > 65 * 1024 * 1024 || entry.size() > 64 * 1024 * 1024 {
            return Err(Fault::Limited);
        }
        remaining = remaining.checked_sub(entry.size()).ok_or(Fault::Limited)?;
        *slot = Some(entry);
    }
    if limited.get() || crate::package::expired(deadline) {
        return Err(Fault::Limited);
    }
    let mut reader = BufReader::new(handle);
    let mut story = Story::default();
    for (part, entry) in [
        (Part::Types, types),
        (Part::Relationships, rels),
        (Part::Body, document),
    ] {
        let entry = entry.ok_or(Fault::Unsupported)?;
        let size = entry.size();
        let mut compressed = crate::package::part(&mut reader, deadline, &limited);
        let mut input = entry
            .with_reader(&mut compressed, Default::default())
            .map_err(failure)?
            .take(size + 1);
        let result = parse(
            &mut input,
            deadline,
            part,
            &mut story,
            layout.as_deref_mut(),
        );
        if limited.get() || crate::package::expired(deadline) {
            return Err(Fault::Limited);
        }
        result?;
        if input.limit() != 1 {
            return Err(Fault::Damaged);
        }
    }
    Ok(story.snapshot)
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Types,
    Relationships,
    Body,
}

const TYPES_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const RELS_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const MAIN_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
const MAIN_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const STRICT_REL: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";

fn manifest_element(
    part: Part,
    ns: &NamespaceResolver,
    elem: &BytesStart<'_>,
    depth: usize,
) -> Result<bool, Fault> {
    let (namespace, name) = ns.resolve_element(elem.name());
    let get = |key| -> Result<Option<String>, Fault> {
        elem.try_get_attribute(key)
            .map_err(|_| Fault::Damaged)?
            .map(|attr| {
                attr.normalized_value(XmlVersion::Explicit1_0)
                    .map(|v| v.into_owned())
                    .map_err(|_| Fault::Damaged)
            })
            .transpose()
    };
    use ResolveResult::Bound;
    match (part, depth, namespace, name.as_ref()) {
        (Part::Types, 0, Bound(Namespace(TYPES_NS)), "Types")
        | (Part::Relationships, 0, Bound(Namespace(RELS_NS)), "Relationships")
        | (Part::Types, 1, Bound(Namespace(TYPES_NS)), "Default") => Ok(false),
        (Part::Types, 1, Bound(Namespace(TYPES_NS)), "Override") => {
            if get("PartName")?.as_deref() != Some("/word/document.xml") {
                return Ok(false);
            }
            if get("ContentType")?.as_deref() != Some(MAIN_TYPE) {
                return Err(Fault::Unsupported);
            }
            Ok(true)
        }
        (Part::Relationships, 1, Bound(Namespace(RELS_NS)), "Relationship") => {
            if !matches!(get("Type")?.as_deref(), Some(MAIN_REL | STRICT_REL)) {
                return Ok(false);
            }
            if !matches!(get("TargetMode")?.as_deref(), None | Some("Internal"))
                || !matches!(
                    get("Target")?.as_deref(),
                    Some("word/document.xml" | "/word/document.xml")
                )
            {
                return Err(Fault::Unsupported);
            }
            Ok(true)
        }
        _ => Err(Fault::Damaged),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Document,
    Flow,
    Paragraph,
    Run,
    RunProperties,
    Text,
    Ignore,
}

struct Mark {
    depth: usize,
    deletion: bool,
    date: Option<String>,
    has_text: bool,
}

#[derive(Default)]
struct Story {
    snapshot: Snapshot,
    stack: Vec<Scope>,
    found_body: bool,
    mark: Option<Mark>,
    // A field may contain another field. Only its cached result is visible.
    fields: Vec<bool>,
}

fn word(ns: ResolveResult<'_>) -> bool {
    matches!(ns, ResolveResult::Bound(Namespace(WORD | STRICT)))
}

fn attribute(
    ns: &NamespaceResolver,
    elem: &BytesStart<'_>,
    key: &str,
) -> Result<Option<String>, Fault> {
    for attr in elem.attributes() {
        let attr = attr.map_err(|_| Fault::Damaged)?;
        let (namespace, name) = ns.resolve_attribute(attr.key);
        if name.as_ref() == key && word(namespace) {
            return attr
                .normalized_value(XmlVersion::Explicit1_0)
                .map(|v| Some(v.into_owned()))
                .map_err(|_| Fault::Damaged);
        }
    }
    Ok(None)
}

impl Story {
    fn open(&mut self, ns: &NamespaceResolver, elem: &BytesStart<'_>) -> Result<Scope, Fault> {
        use Scope::*;
        let (namespace, name) = ns.resolve_element(elem.name());
        let name = name.as_ref();
        let Some(&parent) = self.stack.last() else {
            if self.found_body || !word(namespace) || name != "document" {
                return Err(Fault::Damaged);
            }
            return Ok(Document);
        };
        if parent == Ignore {
            return Ok(Ignore);
        }
        if matches!(namespace, ResolveResult::Unknown(_)) {
            return Err(Fault::Damaged);
        }
        if matches!(name, "conflictIns" | "conflictDel" | "AlternateContent") {
            return Err(Fault::Unsupported);
        }
        if !word(namespace) {
            return Ok(Ignore);
        }
        if parent == Document {
            if name != "body" {
                return Ok(Ignore);
            }
            if self.found_body {
                return Err(Fault::Damaged);
            }
            self.found_body = true;
            return Ok(Flow);
        }
        Ok(match name {
            "body" | "document" => return Err(Fault::Damaged),
            "altChunk" => return Err(Fault::Unsupported),
            "p" => Paragraph,
            "r" if parent == Paragraph => Run,
            "rPr" if parent == Run => RunProperties,
            _ if parent == RunProperties => Ignore,
            "t" if parent == Run => Text,
            "delText" if parent == Run && self.mark.as_ref().is_some_and(|m| m.deletion) => Text,
            "ins" | "del" if parent == Paragraph => {
                if self.mark.is_some() {
                    return Err(Fault::Unsupported);
                }
                self.mark = Some(Mark {
                    depth: self.stack.len(),
                    deletion: name == "del",
                    date: attribute(ns, elem, "date")?,
                    has_text: false,
                });
                Paragraph
            }
            // Formatting, table row and paragraph property marks do not wrap text.
            "tr" | "tc" | "tbl" | "sdt" | "sdtContent" | "smartTag" | "customXml" | "hyperlink"
            | "fldSimple" | "dir" | "bdo" | "moveTo" => parent,
            "fldChar" if parent == Run => {
                if !self.mark.as_ref().is_some_and(|m| m.deletion) {
                    match attribute(ns, elem, "fldCharType")?.as_deref() {
                        Some("begin") if self.fields.len() >= MAX_DEPTH => {
                            return Err(Fault::Limited);
                        }
                        Some("begin") => self.fields.push(false),
                        Some("separate") => *self.fields.last_mut().ok_or(Fault::Damaged)? = true,
                        Some("end") => {
                            self.fields.pop().ok_or(Fault::Damaged)?;
                        }
                        _ => return Err(Fault::Unsupported),
                    }
                }
                Ignore
            }
            "tab" | "br" | "cr" if parent == Run => {
                if name != "br"
                    || matches!(
                        attribute(ns, elem, "type")?.as_deref(),
                        None | Some("textWrapping")
                    )
                {
                    self.append(if name == "tab" { "\t" } else { "\n" })?;
                }
                Ignore
            }
            // Skip the whole subtree, including drawings, text boxes, properties,
            // field instructions, and moved-from runs.
            _ => Ignore,
        })
    }

    fn append(&mut self, text: &str) -> Result<(), Fault> {
        if self.fields.contains(&false) || text.is_empty() {
            return Ok(());
        }
        if let Some(mark) = &mut self.mark {
            mark.has_text = true;
            if mark.deletion {
                return Ok(());
            }
        }
        if self.snapshot.body.len() + text.len() > 16 * 1024 * 1024 {
            return Err(Fault::Limited);
        }
        self.snapshot.body.push_str(text);
        Ok(())
    }

    fn close(&mut self) -> Result<(), Fault> {
        self.stack.pop().ok_or(Fault::Damaged)?;
        if self
            .mark
            .as_ref()
            .is_some_and(|m| m.depth == self.stack.len())
            && let Some(mark) = self.mark.take()
            && mark.has_text
        {
            if mark.deletion {
                self.snapshot.deletions += 1;
            } else {
                self.snapshot.insertions += 1;
            }
            if let Some(date) = mark.date {
                if date.len() > 128 || self.snapshot.dates.len() >= 100_000 {
                    return Err(Fault::Limited);
                }
                self.snapshot.dates.push(date);
            }
        }
        Ok(())
    }
}

fn parse(
    input: impl Read,
    deadline: Instant,
    part: Part,
    story: &mut Story,
    mut layout: Option<&mut crate::reader::details::Layout>,
) -> Result<(), Fault> {
    let limited = std::cell::Cell::new(false);
    let mut xml = crate::package::xml_reader(input, deadline, &limited);
    let mut main_found = false;
    let mut buf = Vec::new();
    loop {
        let in_text = story.stack.last() == Some(&Scope::Text);
        match crate::package::event(&mut xml, &mut buf).map_err(|err| {
            if err == "limited" {
                Fault::Limited
            } else {
                Fault::Damaged
            }
        })? {
            Event::Start(elem) => {
                if story.stack.len() >= MAX_DEPTH || elem.len() > 64 * 1024 {
                    return Err(Fault::Limited);
                }
                let scope = if part == Part::Body {
                    story.open(xml.resolver(), &elem)?
                } else {
                    let depth = story.stack.len();
                    if main_found && depth == 0 {
                        return Err(Fault::Damaged);
                    }
                    if manifest_element(part, xml.resolver(), &elem, depth)? {
                        if main_found {
                            return Err(Fault::Damaged);
                        }
                        main_found = true;
                    }
                    Scope::Ignore
                };
                if let Some(layout) = layout.as_deref_mut() {
                    if story.stack.last() == Some(&Scope::RunProperties)
                        && elem.local_name().as_ref() == "b"
                        && word(xml.resolver().resolve_element(elem.name()).0)
                        && matches!(
                            attribute(xml.resolver(), &elem, "val")?.as_deref(),
                            None | Some("1" | "on" | "true")
                        )
                    {
                        layout.bold_runs += 1;
                    }
                    match elem.local_name().as_ref() {
                        "p" if scope == Scope::Paragraph => layout.mark(story.snapshot.body.len()),
                        "tbl" if scope != Scope::Ignore => layout.table = true,
                        _ => (),
                    }
                }
                story.stack.push(scope);
            }
            Event::End(_) => story.close()?,
            Event::Text(t) if in_text => story.append(&t.xml_content(XmlVersion::Explicit1_0))?,
            Event::CData(t) if in_text => story.append(&t.xml_content(XmlVersion::Explicit1_0))?,
            Event::Text(t) if story.stack.is_empty() && !t.trim().is_empty() => {
                return Err(Fault::Damaged);
            }
            Event::GeneralRef(r) => {
                let mut encoded = [0; 4];
                let value = match r.resolve_char_ref().map_err(|_| Fault::Damaged)? {
                    Some(c) => c.encode_utf8(&mut encoded),
                    None => resolve_xml_entity(&r).ok_or(Fault::Damaged)?,
                };
                if in_text {
                    story.append(value)?;
                }
            }
            Event::DocType(_) => return Err(Fault::Unsupported),
            Event::Eof => break,
            _ => {}
        }
    }
    if part != Part::Body && !main_found {
        return Err(Fault::Unsupported);
    }
    if !story.stack.is_empty()
        || (part == Part::Body && !story.found_body)
        || !story.fields.is_empty()
    {
        return Err(Fault::Damaged);
    }
    Ok(())
}

#[cfg(test)]
mod limits {
    use super::*;

    #[test]
    fn body_cannot_grow_past_the_byte_budget() {
        let mut story = Story::default();
        let block = "a".repeat(1024 * 1024);
        for _ in 0..16 {
            story.append(&block).unwrap();
        }
        assert_eq!(story.append("가"), Err(Fault::Limited));
        assert_eq!(story.snapshot.body.len(), 16 * 1024 * 1024);
    }
}
