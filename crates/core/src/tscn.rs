//! Count direct Godot scene declarations without resolving resources or running scripts.
//! https://docs.godotengine.org/en/stable/engine_details/file_formats/tscn.html
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SECTIONS: usize = 10_000;

pub fn read_tscn(file: &File) -> Result<u32> {
    Ok(declarations(file)?.nodes)
}

#[derive(Default)]
pub(crate) struct Declarations {
    pub nodes: u32,
    pub labels: u32,
    pub nodes_2d: u32,
    pub instances: u32,
    pub external: u32,
    detail: Option<Nodes>,
}
pub(crate) fn declarations(mut file: &File) -> Result<Declarations> {
    let original = file.stream_position().map_err(|_| BAD)?;
    let result = inspect(file, None, false);
    file.seek(SeekFrom::Start(original)).map_err(|_| BAD)?;
    result
}

pub(crate) type DeclaredPaths = Vec<(String, Option<String>)>;
pub(crate) fn paths(file: &File) -> Result<(u32, DeclaredPaths)> {
    let mut paths = Vec::new();
    let count = inspect(file, Some(&mut paths), false)?;
    Ok((count.external, paths))
}
// Keep only keyed equality tags, never paths, scripts or node names.
type Tag = [u8; 32];
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Positions {
    scene: Option<Tag>,
    nodes: Vec<(Tag, Option<Tag>)>,
}
impl Positions {
    pub(crate) fn protect(&mut self, protect: impl Fn(&mut Tag)) {
        if let Some(scene) = &mut self.scene {
            protect(scene);
        }
        for (id, pos) in &mut self.nodes {
            protect(id);
            if let Some(p) = pos {
                protect(p);
            }
        }
    }
    pub(crate) fn moved(&self, new: &Self) -> Option<usize> {
        if self.scene != new.scene {
            return None;
        }
        let old: BTreeMap<_, _> = self.nodes.iter().copied().collect();
        Some(
            new.nodes
                .iter()
                .filter(|(id, pos)| old.get(id).is_some_and(|p| p != pos))
                .count(),
        )
    }
}
pub(crate) fn tracked(mut file: &File) -> Result<(u32, Option<Positions>)> {
    let original = file.stream_position().map_err(|_| BAD)?;
    let data = diagnostic(file);
    file.seek(SeekFrom::Start(original)).map_err(|_| BAD)?;
    let data = data?;
    let positions = data.detail.map(|d| Positions {
        scene: d.scene,
        nodes: d
            .values
            .into_iter()
            .map(|(id, n)| (Sha256::digest(id.to_be_bytes()).into(), n.position))
            .collect(),
    });
    Ok((data.nodes, positions))
}
pub(crate) fn diagnostic(file: &File) -> Result<Declarations> {
    inspect(file, None, true)
}
fn inspect(
    mut file: &File,
    mut refs: Option<&mut DeclaredPaths>,
    detailed: bool,
) -> Result<Declarations> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let size = file.metadata().map_err(|_| BAD)?.len();
    if size > MAX_BYTES {
        return Err(LIMIT);
    }
    file.rewind().map_err(|_| BAD)?;
    // The file can grow while open. Enforce the byte limit on the read itself.
    let mut bytes = Vec::with_capacity(size as usize + 1);
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BAD)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(LIMIT);
    }
    if bytes.len() as u64 != size || bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
        return Err(BAD);
    }
    let mut scene = Parser(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes));
    let mut sections = 0;
    let mut counts = Declarations {
        detail: detailed.then(Nodes::default),
        ..Default::default()
    };
    loop {
        scene.skip();
        if Instant::now() >= deadline {
            return Err(LIMIT);
        }
        if scene.0.is_empty() {
            return if counts.nodes > 0 {
                Ok(counts)
            } else {
                Err(BAD)
            };
        }
        if scene.take(b'[') {
            sections += 1;
            if sections > MAX_SECTIONS {
                return Err(LIMIT);
            }
            if scene.section(
                sections == 1,
                counts.nodes == 0,
                &mut counts,
                refs.as_deref_mut(),
            )? {
                counts.nodes += 1;
            }
        } else {
            if sections == 0 {
                return Err(BAD);
            }
            let key = scene.key()?;
            let start = scene.0;
            scene.value()?;
            if let Some(info) = &mut counts.detail
                && let Some(node) = info.current.and_then(|id| info.values.get_mut(&id))
            {
                let raw = &start[..start.len() - scene.0.len()];
                let tag = Sha256::digest(raw.trim_ascii());
                node.properties.update(Sha256::digest(key));
                node.properties.update(tag);
                if matches!(key, b"position" | b"global_position") {
                    node.position = Some(tag.into());
                }
            }
        }
    }
}

struct Parser<'a>(&'a [u8]);

impl<'a> Parser<'a> {
    fn take(&mut self, c: u8) -> bool {
        if self.0.first() != Some(&c) {
            return false;
        }
        self.0 = &self.0[1..];
        true
    }

    fn skip(&mut self) {
        loop {
            self.0 = self.0.trim_ascii_start();
            if !self.take(b';') {
                return;
            }
            self.0 = self
                .0
                .iter()
                .position(|&c| c == b'\n')
                .map_or(&[][..], |i| &self.0[i + 1..]);
        }
    }

    fn atom(&mut self) -> Result<&'a [u8]> {
        let start = self.0;
        while let Some((&c, rest)) = self.0.split_first() {
            if c.is_ascii_whitespace() || b"=;[]{}()\"".contains(&c) {
                break;
            }
            self.0 = rest;
        }
        let len = start.len() - self.0.len();
        if len == 0 {
            return Err(BAD);
        }
        Ok(&start[..len])
    }

    // Quoted strings can span lines. Escaped quotes, section-looking text
    // and semicolons inside them cannot start a new declaration.
    fn quoted(&mut self) -> Result<&'a [u8]> {
        if !self.take(b'"') {
            return Err(BAD);
        }
        let start = self.0;
        loop {
            if self.take(b'"') {
                return Ok(&start[..start.len() - self.0.len() - 1]);
            }
            self.take(b'\\');
            self.0 = self.0.get(1..).ok_or(BAD)?;
        }
    }

    fn key(&mut self) -> Result<&'a [u8]> {
        let key = if self.0.starts_with(b"\"") {
            self.quoted()?
        } else {
            self.atom()?
        };
        self.skip();
        if !self.take(b'=') {
            return Err(BAD);
        }
        self.skip();
        Ok(key)
    }

    // Consume arrays, dictionaries and constructor arguments as a single
    // value. The fixed stack bounds nesting and avoids recursive evaluation.
    fn group(&mut self) -> Result<()> {
        let mut stack = [0; 128];
        let mut depth = 0;
        loop {
            self.skip();
            let (&c, rest) = self.0.split_first().ok_or(BAD)?;
            if c == b'"' {
                self.quoted()?;
                continue;
            }
            self.0 = rest;
            match c {
                b'[' | b'(' | b'{' => {
                    *stack.get_mut(depth).ok_or(LIMIT)? = match c {
                        b'[' => b']',
                        b'(' => b')',
                        _ => b'}',
                    };
                    depth += 1;
                }
                b']' | b')' | b'}' => {
                    depth = depth.checked_sub(1).ok_or(BAD)?;
                    if stack[depth] != c {
                        return Err(BAD);
                    }
                    if depth == 0 {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
    }

    fn value(&mut self) -> Result<()> {
        if matches!(self.0.first(), Some(b'&' | b'^')) {
            self.0 = &self.0[1..];
        }
        match self.0.first() {
            Some(b'"') => {
                self.quoted()?;
            }
            Some(b'[' | b'{') => self.group()?,
            _ => {
                let name = self.atom()?;
                self.skip();
                if matches!(name, b"Array" | b"Dictionary") && self.0.starts_with(b"[") {
                    self.group()?;
                    self.skip();
                }
                if self.0.starts_with(b"(") {
                    self.group()?;
                }
            }
        }
        Ok(())
    }

    fn instance(&mut self) -> Result<()> {
        if !matches!(self.atom()?, b"ExtResource" | b"SubResource") {
            return Err(BAD);
        }
        self.skip();
        if !self.take(b'(') {
            return Err(BAD);
        }
        self.skip();
        if self.0.starts_with(b"\"") {
            if self.quoted()?.trim_ascii().is_empty() {
                return Err(BAD);
            }
        } else if !self.atom()?.iter().all(u8::is_ascii_digit) {
            return Err(BAD);
        }
        self.skip();
        if !self.take(b')') {
            return Err(BAD);
        }
        Ok(())
    }

    fn section(
        &mut self,
        first: bool,
        root: bool,
        counts: &mut Declarations,
        refs: Option<&mut DeclaredPaths>,
    ) -> Result<bool> {
        self.skip();
        let tag = self.atom()?;
        if first != (tag == b"gd_scene") {
            return Err(BAD);
        }
        if !matches!(
            tag,
            b"gd_scene" | b"node" | b"ext_resource" | b"sub_resource" | b"connection" | b"editable"
        ) {
            return Err("unsupported");
        }
        if tag == b"ext_resource" {
            counts.external += 1;
        }
        let collect = tag == b"ext_resource" && refs.is_some() && counts.external <= 256;
        let (mut path, mut id, mut kind) = (None, None, None);
        let declaration = self.0;
        let mut node = Node::default();
        let mut uid = None;
        if let Some(info) = &mut counts.detail {
            info.current = None;
        }
        let mut name = false;
        let mut parent = false;
        let mut direct = false;
        loop {
            self.skip();
            if self.take(b']') {
                break;
            }
            let key = self.key()?;
            match (tag, key) {
                (b"ext_resource", b"path" | b"id" | b"type") if collect => {
                    let target = match key {
                        b"path" => &mut path,
                        b"id" => &mut id,
                        _ => &mut kind,
                    };
                    if target.is_some() {
                        return Err(BAD);
                    }
                    if !self.0.starts_with(b"\"") {
                        return Err("unsupported");
                    }
                    let raw = self.quoted()?;
                    if raw.len() > 4096 {
                        return Err(LIMIT);
                    }
                    *target = Some(std::str::from_utf8(raw).map_err(|_| BAD)?);
                }
                (b"gd_scene", b"uid") if counts.detail.is_some() => {
                    let value = self.quoted()?;
                    if value.is_empty() || counts.detail.as_ref().is_some_and(|d| d.scene.is_some())
                    {
                        counts.detail = None;
                    } else if let Some(d) = &mut counts.detail {
                        d.scene = Some(Sha256::digest(value).into());
                    }
                }
                (b"gd_scene", b"format") => {
                    if !matches!(self.atom()?, b"1" | b"2" | b"3") {
                        return Err("unsupported");
                    }
                }
                (b"node", b"unique_id") if counts.detail.is_some() => {
                    let start = self.0;
                    self.value()?;
                    let data = &start[..start.len() - self.0.len()];
                    if uid.is_some() {
                        counts.detail = None;
                    }
                    uid = std::str::from_utf8(data.trim_ascii())
                        .ok()
                        .and_then(|s| s.parse::<u32>().ok())
                        .filter(|v| *v > 0);
                    if uid.is_none() {
                        counts.detail = None;
                    }
                }
                (b"node", b"name" | b"parent" | b"type" | b"instance_placeholder") => {
                    let field = match key {
                        b"name" => &mut name,
                        b"parent" => &mut parent,
                        _ => &mut direct,
                    };
                    let value = self.quoted()?.trim_ascii();
                    if counts.detail.is_some() {
                        if key == b"name" {
                            node.name = Sha256::digest(value).into();
                        }
                        if key == b"parent" {
                            node.parent = Some(Sha256::digest(value).into());
                        }
                    }
                    if *field || value.is_empty() {
                        return Err(BAD);
                    }
                    if key == b"instance_placeholder"
                        && (root
                            || !(value.ends_with(b".tscn")
                                || value.ends_with(b".scn")
                                || value.starts_with(b"uid://") && value.len() > 6))
                    {
                        return Err(BAD);
                    }
                    if key == b"type" {
                        counts.labels += u32::from(value == b"Label");
                        counts.nodes_2d += u32::from(value == b"Node2D");
                    }
                    *field = true;
                }
                (b"node", b"instance") => {
                    if direct {
                        return Err(BAD);
                    }
                    self.instance()?;
                    counts.instances += 1;
                    direct = true;
                }
                _ => self.value()?,
            }
        }
        if tag == b"connection"
            && let Some(d) = &mut counts.detail
        {
            // Compare declarations only. Reformatting or renaming an
            // endpoint can replace the declaration without rewiring it.
            let raw = &declaration[..declaration.len() - self.0.len()];
            let hash = Sha256::digest(raw).into();
            if d.connections.len() >= 32768 || !d.connections.insert(hash) {
                counts.detail = None;
            }
        }
        if collect && let Some(index) = refs {
            let id = id
                .filter(|v| !v.is_empty() && !v.contains('\\'))
                .ok_or(BAD)?;
            let relative = path
                .filter(|_| kind == Some("PackedScene"))
                .and_then(|v| v.strip_prefix("res://"));
            index.push((id.to_owned(), relative.map(str::to_owned)));
        }
        // The first node must declare the root. A child with no type or
        // instantiation only overrides attributes inherited from another scene.
        if tag == b"node" && (!name || parent == root || (root && !direct)) {
            return Err(BAD);
        }
        if direct && let Some(info) = &mut counts.detail {
            if let Some(uid) = uid
                && info.values.insert(uid, node).is_none()
            {
                info.current = Some(uid);
            } else {
                counts.detail = None;
            }
        }
        Ok(direct)
    }
}

#[derive(Default)]
struct Nodes {
    scene: Option<[u8; 32]>,
    connections: std::collections::BTreeSet<[u8; 32]>,
    current: Option<u32>,
    values: BTreeMap<u32, Node>,
}
#[derive(Default)]
struct Node {
    name: [u8; 32],
    parent: Option<[u8; 32]>,
    properties: Sha256,
    position: Option<[u8; 32]>,
}
impl Declarations {
    // Node IDs are scoped to the selected scene.
    pub(crate) fn compare(&self, next: &Self, out: &mut BTreeMap<&'static str, i64>) {
        let (Some(a), Some(b)) = (&self.detail, &next.detail) else {
            return;
        };
        if a.scene != b.scene {
            return;
        }
        let (mut common, mut edited, mut renamed, mut parents, mut position) = (0, 0, 0, 0, 0);
        for (id, before) in &a.values {
            if let Some(after) = b.values.get(id) {
                common += 1;
                let name = before.name != after.name;
                let parent = before.parent != after.parent;
                let properties =
                    before.properties.clone().finalize() != after.properties.clone().finalize();
                edited += i64::from(name || parent || properties);
                renamed += i64::from(name);
                parents += i64::from(parent);
                position += i64::from(before.position != after.position);
            }
        }
        out.insert(
            "connection_declarations_added",
            b.connections.difference(&a.connections).count() as i64,
        );
        out.insert(
            "connection_declarations_removed",
            a.connections.difference(&b.connections).count() as i64,
        );
        out.insert("nodes_added", (b.values.len() - common) as i64);
        out.insert("nodes_removed", (a.values.len() - common) as i64);
        out.insert("nodes_changed", edited);
        out.insert("nodes_renamed", renamed);
        out.insert("nodes_repositioned", position);
        out.insert("parent_paths_changed", parents);
    }
}
