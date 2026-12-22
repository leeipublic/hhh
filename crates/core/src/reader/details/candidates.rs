//! Explicit, local predecessor review. No global discovery, saved decisions,
//! made-up chronology, template matching or automatic lineage changes.
use super::{Input, LIMIT, Result, Scope, format, paragraphs, read};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

fn ordinal(path: &Path) -> Option<(&str, u32)> {
    let (stem, n) = path.file_stem()?.to_str()?.rsplit_once("-v")?;
    if stem.trim().is_empty()
        || n.is_empty()
        || n.len() > 9
        || !n.bytes().all(|n| n.is_ascii_digit())
    {
        return None;
    }
    let value = n.parse().ok()?;
    (value != 0).then_some((stem, value))
}

fn edited_position(a: &paragraphs::Paragraphs, b: &paragraphs::Paragraphs) -> Option<usize> {
    let found = paragraphs::align(a, b)?;
    let ([a], [b]) = (a.0.as_slice(), b.0.as_slice()) else {
        return None;
    };
    if a.1.len() < 5 || (found.edits, found.moves, found.added, found.removed) != (1, 0, 0, 0) {
        return None;
    }
    a.1.iter().zip(&b.1).position(|(x, y)| x != y)
}

/// Returns a one-based index into the selected alternatives. Version numbers
/// are user hints. No inference from file timestamps or unselected files.
pub fn suggest(scope: &Scope, current: &Path, alternatives: &[PathBuf]) -> Result<Value> {
    if alternatives.len() > 32 {
        return Err(LIMIT);
    }
    let abstain =
        |reason: &str| Ok(json!({"candidate_position":null,"reason":reason,"experimental":true}));
    let Some(ext @ ("docx" | "hwpx")) = format(current) else {
        return Err("unsupported");
    };
    let Some((stem, n)) = ordinal(current) else {
        return abstain("version_label_unavailable");
    };
    if n < 3 {
        return abstain("insufficient_history");
    }
    let mut slots = HashMap::new();
    for (i, p) in alternatives.iter().enumerate() {
        let Some((group, v)) = ordinal(p) else {
            return abstain("version_label_unavailable");
        };
        if p.parent() != current.parent() || format(p) != Some(ext) || group != stem {
            return abstain("mixed_group");
        }
        if v >= n || slots.insert(v, (i + 1, p)).is_some() {
            return abstain("ambiguous_order");
        }
    }
    let (Some(&(_, first)), Some(&(index, second))) = (slots.get(&(n - 2)), slots.get(&(n - 1)))
    else {
        return abstain("insufficient_history");
    };
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "unavailable")?;
    let mut inputs = Vec::new();
    let mut stories = Vec::new();
    for p in [first.as_path(), second.as_path(), current] {
        let input = Input::open(scope, p)?;
        if inputs
            .iter()
            .any(|v: &Input| v.handle.identity == input.handle.identity || v.digest == input.digest)
        {
            return abstain("repeated_input");
        }
        let Some(story) = read(&input.handle.file, ext, &key, false)?.paragraphs else {
            return abstain("story_unavailable");
        };
        inputs.push(input);
        stories.push(story);
    }
    for input in &inputs {
        input.verify(scope)?;
    }
    let (Some(i), Some(j)) = (
        edited_position(&stories[0], &stories[1]),
        edited_position(&stories[1], &stories[2]),
    ) else {
        return abstain("weak_structure");
    };
    if i.abs_diff(j) < 2 {
        return abstain("repeated_region");
    }
    Ok(
        json!({"candidate_position":index,"reason":"consecutive_labels_and_separate_edits","experimental":true}),
    )
}
