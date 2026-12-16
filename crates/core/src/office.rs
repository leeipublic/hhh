//! Bounded, read-only OOXML relationship traversal. Only explicit list
//! children count. Never resolve OS paths, URLs, formulas or linked content.
use crate::package::{Package, get, safe};
use quick_xml::{
    NsReader, XmlVersion,
    events::{BytesStart, Event},
    name::{Namespace, NamespaceResolver, ResolveResult::Bound},
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Seek, SeekFrom},
    time::Instant,
};

type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const UNSUPPORTED: &str = "unsupported";
const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

const MAX_ENTRIES: usize = 10_000;

pub(crate) struct Format {
    pub main: &'static str,
    pub root: &'static str,
    pub list: &'static str,
    pub item: &'static str,
    pub number: &'static str,
    pub namespace: [&'static str; 2],
    pub media: &'static str,
    pub kind: &'static str,
    pub allow_empty: bool,
    pub parts: &'static [Part],
}

pub(crate) struct Part {
    pub role: &'static str,
    pub root: &'static str,
    pub count: bool,
}

impl Package<'_> {
    fn xml(
        &mut self,
        path: &str,
        mut visit: impl FnMut(usize, &NamespaceResolver, &BytesStart<'_>) -> Result<()>,
    ) -> Result<()> {
        self.read(path, |input, deadline| {
            let mut xml = NsReader::from_reader(BufReader::new(input));
            xml.config_mut().expand_empty_elements = true;
            xml.config_mut().check_comments = true;
            let mut depth = 0usize;
            let mut root = false;
            let mut buffer = Vec::new();
            loop {
                if Instant::now() >= deadline {
                    return Err(LIMIT);
                }
                buffer.clear();
                match xml.read_event_into(&mut buffer).map_err(|_| BAD)? {
                    Event::Start(tag) => {
                        if depth >= 128 || tag.len() > 64 * 1024 {
                            return Err(LIMIT);
                        }
                        if depth == 0 {
                            if root {
                                return Err(BAD);
                            }
                            root = true;
                        }
                        visit(depth, xml.resolver(), &tag)?;
                        depth += 1;
                    }
                    Event::End(_) => depth = depth.checked_sub(1).ok_or(BAD)?,
                    Event::Text(t) if depth == 0 && !t.trim().is_empty() => return Err(BAD),
                    Event::GeneralRef(r)
                        if r.resolve_char_ref().map_err(|_| BAD)?.is_none()
                            && quick_xml::escape::resolve_xml_entity(&r).is_none() =>
                    {
                        return Err(BAD);
                    }
                    Event::DocType(_) => return Err(UNSUPPORTED),
                    Event::Eof => break,
                    _ => {}
                }
            }
            if depth != 0 || !root {
                return Err(BAD);
            }
            Ok(())
        })
    }

    fn types(&mut self) -> Result<HashMap<String, String>> {
        let mut types = HashMap::new();
        self.xml("[Content_Types].xml", |depth, ns, e| {
            let (space, name) = ns.resolve_element(e.name());
            match (depth, space, name.as_ref()) {
                (0, Bound(Namespace(TYPES)), "Types") | (1, Bound(Namespace(TYPES)), "Default") => {
                    Ok(())
                }
                (1, Bound(Namespace(TYPES)), "Override") => {
                    let part = get(e, "PartName")?;
                    let key = part.strip_prefix('/').ok_or(BAD)?;
                    if types.len() >= MAX_ENTRIES {
                        return Err(LIMIT);
                    }
                    if !safe(key)
                        || types
                            .insert(key.to_owned(), get(e, "ContentType")?)
                            .is_some()
                    {
                        return Err(BAD);
                    }
                    Ok(())
                }
                _ => Err(BAD),
            }
        })?;
        Ok(types)
    }

    fn relations(&mut self, path: &str, prefix: &str) -> Result<HashMap<String, Link>> {
        let mut links = HashMap::new();
        self.xml(path, |depth, ns, e| {
            let (space, name) = ns.resolve_element(e.name());
            match (depth, space, name.as_ref()) {
                (0, Bound(Namespace(PACKAGE)), "Relationships") => Ok(()),
                (1, Bound(Namespace(PACKAGE)), "Relationship") => {
                    if links.len() >= MAX_ENTRIES {
                        return Err(LIMIT);
                    }
                    if e.try_get_attribute("TargetMode")
                        .map_err(|_| BAD)?
                        .is_some_and(|v| v.value != "Internal")
                    {
                        return Err(UNSUPPORTED);
                    }
                    let raw = get(e, "Target")?;
                    let target = match raw.strip_prefix('/') {
                        Some(absolute) => absolute.to_owned(),
                        None => format!("{prefix}{raw}"),
                    };
                    if !safe(&target) {
                        return Err(UNSUPPORTED);
                    }
                    let link = Link {
                        target,
                        kind: get(e, "Type")?,
                    };
                    if links.insert(get(e, "Id")?, link).is_some() {
                        return Err(BAD);
                    }
                    Ok(())
                }
                _ => Err(BAD),
            }
        })?;
        Ok(links)
    }

    fn listed(&mut self, format: &Format) -> Result<Vec<(u32, String)>> {
        let mut found = false;
        let mut active = false;
        let mut ids = Vec::new();
        let mut numbers = HashSet::new();
        self.xml(format.main, |depth, ns, e| {
            let (space, name) = ns.resolve_element(e.name());
            let known = matches!(space,Bound(Namespace(uri)) if format.namespace.contains(&uri));
            let name = name.as_ref();
            match depth {
                0 if !known || name != format.root => return Err(BAD),
                1 => {
                    active = known && name == format.list;
                    if active && found {
                        return Err(BAD);
                    }
                    found |= active;
                }
                2 if active => {
                    if !known || name != format.item {
                        return Err(BAD);
                    }
                    if ids.len() >= MAX_ENTRIES {
                        return Err(LIMIT);
                    }
                    let number = get(e, format.number)?.parse::<u32>().map_err(|_| BAD)?;
                    if number == 0 || !numbers.insert(number) {
                        return Err(BAD);
                    }
                    let mut id = None;
                    for attr in e.attributes() {
                        let a = attr.map_err(|_| BAD)?;
                        let (space, name) = ns.resolve_attribute(a.key);
                        if name.as_ref() == "id" && matches!(space, Bound(Namespace(REL | STRICT)))
                        {
                            if id.is_some() {
                                return Err(BAD);
                            }
                            id = Some(
                                a.normalized_value(XmlVersion::Explicit1_0)
                                    .map_err(|_| BAD)?
                                    .into_owned(),
                            );
                        }
                    }
                    ids.push((number, id.ok_or(BAD)?));
                }
                _ if known && (name == format.item || name == format.list) => return Err(BAD),
                _ => {}
            }
            Ok(())
        })?;
        if ids.is_empty() && !format.allow_empty {
            return Err(BAD);
        }
        Ok(ids)
    }
}

struct Link {
    target: String,
    kind: String,
}
impl Link {
    fn is(&self, role: &str) -> bool {
        self.kind
            .rsplit_once('/')
            .is_some_and(|(base, key)| matches!(base, REL | STRICT) && key == role)
    }
}

pub(crate) fn read(mut file: &File, format: &Format) -> Result<u32> {
    let initial = file.stream_position().map_err(|_| BAD)?;
    let result = manifest(file, format).map(|m| m.parts.len() as u32);
    file.seek(SeekFrom::Start(initial)).map_err(|_| BAD)?;
    result
}
pub(crate) struct Manifest {
    pub parts: Vec<(u32, String)>,
    pub strings: Vec<String>,
}
pub(crate) fn manifest(file: &File, format: &Format) -> Result<Manifest> {
    let mut package = Package::open(file)?;
    let types = package.types()?;
    let media = format!(
        "application/vnd.openxmlformats-officedocument.{}",
        format.media
    );
    if types.get(format.main) != Some(&format!("{media}.{}.main+xml", format.kind)) {
        return Err(UNSUPPORTED);
    }
    let top = package.relations("_rels/.rels", "")?;
    let mut documents = top.values().filter(|l| l.is("officeDocument"));
    if documents.next().ok_or(BAD)?.target != format.main || documents.next().is_some() {
        return Err(BAD);
    }
    let (dir, filename) = format.main.split_once('/').ok_or(BAD)?;
    let mut links =
        package.relations(&format!("{dir}/_rels/{filename}.rels"), &format!("{dir}/"))?;
    let mut parts = Vec::new();
    for (number, id) in package.listed(format)? {
        // Removing each ID and each ZIP part also rejects aliased references.
        let link = links.remove(&id).ok_or(BAD)?;
        let part = format
            .parts
            .iter()
            .find(|part| link.is(part.role))
            .ok_or(BAD)?;
        if types.get(&link.target) != Some(&format!("{media}.{}+xml", part.role)) {
            return Err(BAD);
        }
        package.xml(&link.target, |depth, ns, e| {
            if depth == 0 {
                let (space, name) = ns.resolve_element(e.name());
                if !matches!(space,Bound(Namespace(uri)) if format.namespace.contains(&uri))
                    || name.as_ref() != part.root
                {
                    return Err(BAD);
                }
            }
            Ok(())
        })?;
        if part.count {
            parts.push((number, link.target));
        }
    }
    // A missing list cannot turn a file containing slide references into zero.
    if links
        .values()
        .any(|l| format.parts.iter().any(|p| l.is(p.role)))
    {
        return Err(BAD);
    }
    let strings = links
        .into_values()
        .filter(|l| l.is("sharedStrings"))
        .map(|l| l.target)
        .collect();
    Ok(Manifest { parts, strings })
}
