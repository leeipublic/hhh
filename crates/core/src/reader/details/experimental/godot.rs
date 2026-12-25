//! Restricted, line-oriented diagnostics. Never evaluate scripts or resources.
use super::*;
use std::io::{Read, Seek};

#[derive(Default, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Source {
    #[serde(with = "super::pairs")]
    values: BTreeMap<Tag, Tag>,
    #[serde(with = "super::pairs")]
    signatures: BTreeMap<Tag, Tag>,
    #[serde(
        default,
        with = "super::pairs",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    globals: BTreeMap<Tag, Tag>,
    #[serde(default)]
    globals_measured: bool,
}
impl Source {
    pub(super) fn protect(&mut self, f: impl Fn(Tag) -> Tag) {
        for map in [&mut self.values, &mut self.signatures, &mut self.globals] {
            *map = std::mem::take(map)
                .into_iter()
                .map(|(k, v)| (f(k), f(v)))
                .collect();
        }
    }
    fn add(&mut self, key: &Tag, name: &str, value: &str) -> Result<()> {
        if name.is_empty()
            || self.values.len() >= 32768
            || self
                .values
                .insert(tag(key, 81, name), tag(key, 82, value))
                .is_some()
        {
            return Err(BAD);
        }
        Ok(())
    }
    pub(super) fn compare(&self, other: &Self, ext: &str, out: &mut BTreeMap<&'static str, i64>) {
        let changed = |a: &BTreeMap<Tag, Tag>, b: &BTreeMap<Tag, Tag>| {
            a.iter()
                .filter(|(k, v)| b.get(*k).is_some_and(|x| x != *v))
                .count() as i64
        };
        let common = self
            .values
            .keys()
            .filter(|k| other.values.contains_key(*k))
            .count();
        let script = ext == "gd";
        if script && self.globals_measured && other.globals_measured {
            let common = self
                .globals
                .keys()
                .filter(|k| other.globals.contains_key(*k))
                .count();
            out.insert("properties_changed", changed(&self.globals, &other.globals));
            out.insert("properties_added", (other.globals.len() - common) as i64);
            out.insert("properties_removed", (self.globals.len() - common) as i64);
        }
        if script {
            out.insert(
                "function_signatures_changed",
                changed(&self.signatures, &other.signatures),
            );
        }
        out.insert(
            if script {
                "function_bodies_changed"
            } else {
                "properties_changed"
            },
            changed(&self.values, &other.values),
        );
        out.insert(
            if script {
                "functions_added"
            } else {
                "properties_added"
            },
            (other.values.len() - common) as i64,
        );
        out.insert(
            if script {
                "functions_removed"
            } else {
                "properties_removed"
            },
            (self.values.len() - common) as i64,
        );
    }
}
// Join only bracket-delimited continuations. Keep the first line's indentation
// so a closing delimiter in column zero cannot terminate a function body.
fn statements(text: &str) -> Result<String> {
    let mut output = String::with_capacity(text.len());
    let mut stack = Vec::new();
    for line in text.lines() {
        let continuation = !stack.is_empty();
        let mut quote = None;
        let mut chars = line.char_indices();
        let mut end = line.len();
        while let Some((i, c)) = chars.next() {
            if let Some(q) = quote {
                if c == '\\' {
                    chars.next().ok_or(BAD)?;
                } else if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '#' => {
                    end = i;
                    break;
                }
                '\'' | '"' => {
                    let tail = &line[i..];
                    if tail.starts_with("\"\"\"") || tail.starts_with("'''") {
                        return Err("unsupported");
                    }
                    quote = Some(c);
                }
                '(' => stack.push(')'),
                '{' => stack.push('}'),
                '[' => stack.push(']'),
                ')' | '}' | ']' => {
                    if stack.pop() != Some(c) {
                        return Err(BAD);
                    }
                }
                '\\' => return Err("unsupported"),
                _ => (),
            }
            if stack.len() > 128 {
                return Err(LIMIT);
            }
        }
        if quote.is_some() {
            return Err(BAD);
        }
        let code = line[..end].trim_end();
        if code.is_empty() {
            continue;
        }
        if continuation {
            output.push(' ');
            output.push_str(code.trim_start());
        } else {
            output.push_str(code);
        }
        if stack.is_empty() {
            output.push('\n');
        }
    }
    if !stack.is_empty() {
        return Err(BAD);
    }
    Ok(output)
}

fn functions(text: &str, key: &Tag, src: &mut Source) -> Result<()> {
    let mut name = None;
    let mut body = String::new();
    if text.contains('\0') {
        return Err(BAD);
    }
    let logical = statements(text)?;
    for line in logical.lines() {
        if line.starts_with([' ', '\t']) {
            if name.is_some() {
                body.push_str(line.trim_end());
                body.push('\n');
            }
            continue;
        }
        if let Some(n) = name.take() {
            src.add(key, n, &body)?;
            body.clear();
        }
        // Only direct top-level declarations, never comments, strings
        // or local variables inside a function.
        let decl = line
            .strip_prefix("@export ")
            .or_else(|| line.strip_prefix("static "))
            .unwrap_or(line)
            .trim_start();
        if let Some(rest) = decl
            .strip_prefix("var ")
            .or_else(|| decl.strip_prefix("const "))
        {
            let id = rest
                .trim_start()
                .split([':', '=', ' ', '\t'])
                .next()
                .ok_or(BAD)?;
            if id.is_empty()
                || !id.chars().all(|c| c.is_alphanumeric() || c == '_')
                || src.globals.len() >= 32768
                || src
                    .globals
                    .insert(tag(key, 84, id), tag(key, 85, line))
                    .is_some()
            {
                return Err(BAD);
            }
            continue;
        }
        let Some(def) = line
            .strip_prefix("static ")
            .unwrap_or(line)
            .strip_prefix("func ")
        else {
            continue;
        };
        let (n, params) = def.split_once('(').ok_or(BAD)?;
        let n = n.trim();
        if !params.contains(')')
            || !params.trim_end().ends_with(':')
            || !n.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return Err("unsupported");
        }
        src.signatures.insert(tag(key, 81, n), tag(key, 83, line));
        name = Some(n);
    }
    if let Some(n) = name {
        src.add(key, n, &body)?;
    }
    if src.values.is_empty() && src.globals.is_empty() {
        return Err("unsupported");
    }
    Ok(())
}
fn resources(text: &str, key: &Tag, src: &mut Source) -> Result<u64> {
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with(';'));
    let header = lines.next().ok_or(BAD)?;
    if !header.starts_with("[gd_resource ")
        || !header.ends_with(']')
        || !header
            .trim_end_matches(']')
            .split_whitespace()
            .any(|s| matches!(s, "format=3" | "format=2"))
    {
        return Err("unsupported");
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut section = None;
    let mut root = false;
    for line in lines {
        if line.starts_with('[') {
            if root || !line.ends_with(']') {
                return Err(BAD);
            }
            if line.starts_with("[ext_resource ") {
                section = None;
                continue;
            }
            let id = if line == "[resource]" {
                root = true;
                "@root"
            } else if line.starts_with("[sub_resource ") {
                line.split_once(" id=\"")
                    .and_then(|(_, s)| s.split_once('"'))
                    .map(|(s, _)| s)
                    .or_else(|| {
                        line.split_once(" id=")?
                            .1
                            .trim_end_matches(']')
                            .split_whitespace()
                            .next()
                            .filter(|s| s.parse::<u32>().is_ok())
                    })
                    .filter(|s| !s.is_empty() && s.len() < 129 && !s.contains(['@', ':']))
                    .ok_or(BAD)?
            } else {
                return Err("unsupported");
            };
            if !ids.insert(id) {
                return Err(BAD);
            }
            section = Some(id);
        } else {
            let id = section.ok_or(BAD)?;
            let (name, val) = line.split_once('=').ok_or(BAD)?;
            if val.trim().is_empty() || name.trim().is_empty() {
                return Err(BAD);
            }
            src.add(key, &format!("{id}:{}", name.trim()), val.trim())?;
        }
    }
    if !root {
        return Err(BAD);
    }
    Ok(ids.len() as u64)
}
pub(super) fn read(mut file: &File, ext: &str, key: &Tag, sample: &mut Sample) -> Result<()> {
    const MAX: u64 = 8 * 1024 * 1024;
    let mut text = String::new();
    file.rewind().map_err(|_| BAD)?;
    file.take(MAX + 1)
        .read_to_string(&mut text)
        .map_err(|_| BAD)?;
    if text.len() as u64 > MAX {
        return Err(LIMIT);
    }
    let mut src = Source::default();
    if ext == "gd" {
        functions(&text, key, &mut src)?;
        src.globals_measured = true;
        sample.counts.insert("functions", src.values.len() as u64);
    } else {
        sample
            .counts
            .insert("resources", resources(&text, key, &mut src)?);
        sample.counts.insert("properties", src.values.len() as u64);
    }
    sample.source = Some(src);
    Ok(())
}
