//! Collect boundaries from the actual filtered story reader. No additional
//! XML interpretation. Movement and edit candidates require unambiguous text.
use super::{File, LIMIT, Result, Snapshot, Tag, tag};
use crate::{docx, hwpx, text};
use std::collections::{HashMap, HashSet};
#[derive(Default)]
pub(crate) struct Layout {
    pub table: bool,
    starts: Vec<usize>,
}
impl Layout {
    pub fn mark(&mut self, offset: usize) {
        if self.starts.len() <= 10000 {
            self.starts.push(offset);
        }
    }
}

pub(super) fn read(file: &File, ext: &str, key: &Tag, out: &mut Snapshot) -> Result<()> {
    let mut layout = Layout::default();
    let mut parts = if ext == "docx" {
        let doc = docx::with_layout(file, Some(&mut layout)).map_err(|e| match e {
            docx::Fault::Damaged => "damaged",
            docx::Fault::Limited => LIMIT,
            docx::Fault::Encrypted => "encrypted",
            docx::Fault::Unsupported => "unsupported",
        })?;
        vec![(String::new(), doc.body)]
    } else {
        hwpx::with_layout(file, Some(&mut layout))?
    };
    let mut characters = 0;
    for (_, body) in &parts {
        characters += text::count(body).ok_or(LIMIT)?;
        if characters > text::MAX_GRAPHEMES {
            return Err(LIMIT);
        }
    }
    out.count("characters", characters as u32);
    if layout.starts.len() > 10000 {
        out.limit(LIMIT);
        return Ok(());
    }
    out.count("paragraphs", layout.starts.len() as u32);
    if layout.table || parts.len() != 1 || layout.starts.is_empty() {
        out.limit("paragraph_alignment_unavailable");
        return Ok(());
    }
    let (part, body) = parts.pop().ok_or("damaged")?;
    if layout.starts[0] != 0 {
        return Err("damaged");
    }
    let scope = tag(key, 0, &part);
    layout.starts.push(body.len());
    let mut ordered = Vec::new();
    for pair in layout.starts.windows(2) {
        let paragraph = body.get(pair[0]..pair[1]).ok_or("damaged")?;
        if paragraph.trim().is_empty() {
            out.limit("paragraph_alignment_unavailable");
            return Ok(());
        }
        ordered.push(tag(&scope, 1, paragraph));
    }
    out.paragraphs = Some((scope, ordered));
    Ok(())
}

pub(super) fn align(a: &(Tag, Vec<Tag>), b: &(Tag, Vec<Tag>)) -> Option<(usize, usize)> {
    if a.0 != b.0 || a.1.len() != b.1.len() {
        return None;
    }
    let (old, new) = (&a.1, &b.1);
    let indices: HashMap<_, _> = old.iter().enumerate().map(|(i, k)| (k, i)).collect();
    if indices.len() != old.len() {
        return None;
    }
    let mut seen = HashSet::new();
    let mut used = HashSet::new();
    let mut tails = Vec::new();
    let mut edits = 0;
    for (i, digest) in new.iter().enumerate() {
        if !seen.insert(digest) {
            return None;
        }
        let j = if let Some(&j) = indices.get(digest) {
            j
        } else {
            // No stable document ID. Require both unchanged neighbours.
            if i == 0 || i + 1 == new.len() || old[i - 1] != new[i - 1] || old[i + 1] != new[i + 1]
            {
                return None;
            }
            edits += 1;
            i
        };
        if !used.insert(j) {
            return None;
        }
        let k = tails.partition_point(|&n| n < j);
        if k == tails.len() {
            tails.push(j);
        } else {
            tails[k] = j;
        }
    }
    Some((edits, new.len() - tails.len()))
}
