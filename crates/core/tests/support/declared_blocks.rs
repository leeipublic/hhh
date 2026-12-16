//! A deliberately small test-only grammar. Inputs are byte streams, never
//! project roots. Unknown syntax aborts the comparison rather than guessing.
use std::{
    collections::BTreeSet,
    io::{BufRead, Read},
};

type Result<T> = std::result::Result<T, &'static str>;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
const UNKNOWN: &str = "unsupported";

#[derive(Default, Debug, PartialEq, Eq)]
pub struct DeclaredCounts {
    nodes: u32,
    nodes_2d: u32,
    pub labels: u32,
    pub tracks: u32,
    pub items: u32,
}
impl DeclaredCounts {
    pub fn total(&self) -> u32 {
        self.nodes + self.nodes_2d + self.labels + self.tracks
    }
}

fn lines(mut src: impl BufRead, mut visit: impl FnMut(&str) -> Result<()>) -> Result<()> {
    let mut line = Vec::new();
    let mut bytes = 0;
    loop {
        line.clear();
        let n = src
            .by_ref()
            .take(65537)
            .read_until(b'\n', &mut line)
            .map_err(|_| "read")?;
        if n == 0 {
            return Ok(());
        }
        bytes += n;
        if n > 65536 || bytes > 8 * 1024 * 1024 {
            return Err(LIMIT);
        }
        let text = std::str::from_utf8(&line).map_err(|_| BAD)?;
        let text = if n == bytes {
            text.trim_start_matches('\u{feff}')
        } else {
            text
        };
        if text.contains('\0') {
            return Err(BAD);
        }
        if !text.trim().is_empty() {
            visit(text.trim())?;
        }
    }
}

// Only the fixture subset with double-quoted values is admitted. Preserve
// each quoted field as a token so quoted block markers have no effect.
fn tokens(text: &str, scene: bool) -> Result<Vec<&str>> {
    let mut quoted = false;
    let mut escaped = false;
    let mut fields = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if !quoted && (c.is_ascii_whitespace() || scene && c == ';') {
            if i > start {
                fields.push(&text[start..i]);
            }
            if c == ';' {
                return Ok(fields);
            }
            start = i + 1;
        }
    }
    if quoted || escaped {
        return Err(BAD);
    }
    if start < text.len() {
        fields.push(&text[start..]);
    }
    Ok(fields)
}

// Exactly one quoted value. A pair of adjacent strings or trailing syntax
// must not impersonate a name, property or path.
fn quoted(value: &str) -> bool {
    let Some(body) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return false;
    };
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c == '"' || (c == '\\' && chars.next().is_none()) {
            return false;
        }
    }
    true
}
fn attributes(fields: &[&str]) -> Result<()> {
    let mut keys = BTreeSet::new();
    for field in fields {
        let (name, value) = field.split_once('=').ok_or(BAD)?;
        if !keys.insert(name) || name.is_empty() || value.is_empty() {
            return Err(BAD);
        }
    }
    Ok(())
}
pub fn scan_project(src: impl BufRead) -> Result<DeclaredCounts> {
    let mut counts = DeclaredCounts::default();
    let mut depth = 0usize;
    let mut direct_track = false;
    let mut body = false;
    let mut started = false;
    lines(src, |line| {
        let fields = tokens(line, false)?;
        let first = fields.first().ok_or(BAD)?;
        if fields
            .iter()
            .skip(1)
            .any(|v| !quoted(v) && v.contains(['<', '>', '"']))
        {
            return Err(BAD);
        }
        if !started {
            if *first != "<REAPER_PROJECT" || fields.get(1) != Some(&"0.1") {
                return Err(UNKNOWN);
            }
            match &fields[2..] {
                [] => (),
                [version] if quoted(version) => (),
                [version, time] if quoted(version) && time.parse::<u64>().is_ok() => (),
                _ => return Err(UNKNOWN),
            }
            started = true;
            depth = 1;
        } else if depth == 0 || *first == "<REAPER_PROJECT" {
            return Err(BAD);
        } else if line == ">" {
            depth -= 1;
        } else if let Some(tag) = first.strip_prefix('<') {
            if tag.is_empty()
                || !tag
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                return Err(BAD);
            }
            if depth == 1 {
                if !matches!(
                    tag,
                    "TRACK" | "MASTERFXLIST" | "MASTERTRACK" | "FXCHAIN" | "NOTES"
                ) {
                    return Err(UNKNOWN);
                }
                if tag == "TRACK"
                    && fields.len() > 1
                    && !matches!(&fields[1..], [id] if id.starts_with('{') && id.ends_with('}') && id.len()>2)
                {
                    return Err(BAD);
                }
                body = true;
                direct_track = tag == "TRACK";
                counts.tracks += u32::from(direct_track);
            } else if depth == 2 && direct_track && tag == "ITEM" {
                counts.items += 1;
            }
            depth += 1;
            if depth > 128 {
                return Err(LIMIT);
            }
        } else if first.starts_with('>') {
            return Err(BAD);
        } else if depth == 1 {
            if !matches!(*first, "TEMPO" | "RIPPLE" | "PANLAW" | "SAMPLERATE") || fields.len() < 2 {
                return Err(UNKNOWN);
            }
            if !fields[1..]
                .iter()
                .all(|v| v.parse::<f64>().is_ok_and(f64::is_finite))
            {
                return Err(BAD);
            }
            body = true;
        }
        Ok(())
    })?;
    if !started || !body || depth != 0 {
        return Err(BAD);
    }
    Ok(counts)
}

pub fn scan_scene(src: impl BufRead) -> Result<DeclaredCounts> {
    let mut counts = DeclaredCounts::default();
    let mut started = false;
    let mut root = false;
    let mut external = BTreeSet::new();
    let mut scenes = BTreeSet::new();
    lines(src, |line| {
        let mut fields = tokens(line, true)?;
        let Some(last) = fields.last_mut() else {
            return Ok(());
        };
        if !line.starts_with('[') {
            // Only a single quoted property on one line is in this experiment.
            return match fields.as_slice() {
                [_, "=", value] if root && quoted(value) => Ok(()),
                _ => Err(UNKNOWN),
            };
        }
        *last = last.strip_suffix(']').ok_or(BAD)?;
        let (tag, attrs) = fields.split_first().ok_or(BAD)?;
        attributes(attrs)?;
        if !started {
            for attr in attrs {
                match attr.split_once('=').ok_or(BAD)? {
                    ("format", "2" | "3") => (),
                    ("load_steps", v) if v.parse::<u32>().is_ok() => (),
                    ("uid", v) if quoted(v) => (),
                    _ => return Err(UNKNOWN),
                }
            }
            if *tag != "[gd_scene" || !attrs.iter().any(|v| matches!(*v, "format=2" | "format=3")) {
                return Err(UNKNOWN);
            }
            started = true;
            return Ok(());
        }
        if *tag == "[ext_resource" && !root {
            let mut id = None;
            let mut kind = None;
            let mut path = false;
            for field in attrs {
                let (key, value) = field.split_once('=').ok_or(BAD)?;
                if !quoted(value) || value.len() <= 2 {
                    return Err(BAD);
                }
                match key {
                    "id" if value.len() <= 128 => id = Some(value),
                    "type" => kind = Some(value),
                    "path" => path = true,
                    "uid" => (),
                    _ => return Err(UNKNOWN),
                }
            }
            let id = id.ok_or(BAD)?;
            if !path || !external.insert(id.to_owned()) {
                return Err(BAD);
            }
            if kind.ok_or(BAD)? == "\"PackedScene\"" {
                scenes.insert(id.to_owned());
            }
            return Ok(());
        }
        if *tag != "[node" {
            return Err(UNKNOWN);
        }
        let mut kind = None;
        let mut named = false;
        let mut parent = false;
        let mut instance = false;
        for attr in attrs {
            let (key, value) = attr.split_once('=').ok_or(BAD)?;
            match key {
                "type" if kind.is_none() => kind = Some(value),
                "name" if !named && value.len() > 2 && quoted(value) => named = true,
                "parent" if !parent && value.len() > 2 && quoted(value) => parent = true,
                "instance" if !instance => {
                    let id = value
                        .strip_prefix("ExtResource(")
                        .and_then(|rest| rest.strip_suffix(')'))
                        .ok_or(BAD)?;
                    if !scenes.contains(id) {
                        return Err(BAD);
                    }
                    instance = true
                }
                "unique_id" if value.parse::<u32>().is_ok() => (),
                _ => return Err(UNKNOWN),
            }
        }
        if !named || parent != root || instance && kind.is_some() {
            return Err(BAD);
        }
        match kind {
            Some("\"Node\"") => counts.nodes += 1,
            Some("\"Node2D\"") => counts.nodes_2d += 1,
            Some("\"Label\"") => counts.labels += 1,
            None if root && instance => (),
            _ => return Err(UNKNOWN),
        }
        root = true;
        Ok(())
    })?;
    if !root {
        return Err(BAD);
    }
    Ok(counts)
}
