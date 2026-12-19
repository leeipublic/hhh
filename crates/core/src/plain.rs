//! Plain text and Markdown for local comparison. Strict UTF-8 only: a NUL
//! byte, a UTF-16 mark or invalid UTF-8 is an explicit outcome, never a
//! guess. CRLF and CR become LF before counting, so a save that only changed
//! line endings says so. Markdown links and images are never opened.
use crate::local::{Basis, Keyed, Result};
use crate::reader::details::alignment;
use crate::text::{MAX_GRAPHEMES, compare_text, short_tokens};
use serde_json::{Map, Value, json};
use std::{borrow::Cow, collections::HashMap, time::Instant};
use unicode_normalization::UnicodeNormalization;

const LIMIT: &str = "limited";
/// Paragraph and section lists beyond this size keep only their counts.
const MAX_BLOCKS: usize = 100_000;

pub(crate) fn read(
    bytes: &[u8],
    markdown: bool,
    key: &[u8; 32],
    deadline: Instant,
) -> Result<Basis> {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Err("unsupported_encoding");
    }
    let (bom, body) = match bytes.strip_prefix(b"\xEF\xBB\xBF") {
        Some(rest) => (true, rest),
        None => (false, bytes),
    };
    if body.contains(&0) {
        return Err("binary");
    }
    let raw = std::str::from_utf8(body).map_err(|_| "unsupported_encoding")?;
    let mut basis = Basis::new(if markdown { "md" } else { "txt" });
    basis.set("bom", bom);
    basis.set("endings", endings(raw.as_bytes()));
    let text: Cow<str> = if raw.contains('\r') {
        raw.replace("\r\n", "\n").replace('\r', "\n").into()
    } else {
        raw.into()
    };

    // Line starts are grapheme boundaries (LF always breaks), so per-line
    // tokens concatenate to the tokens of the whole text.
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut tokens = Vec::new();
    let mut starts = Vec::with_capacity(lines.len() + 1);
    for line in &lines {
        starts.push(tokens.len());
        tokens.extend(short_tokens(line, key, deadline).ok_or(LIMIT)?);
        if tokens.len() > MAX_GRAPHEMES {
            return Err(LIMIT);
        }
    }
    starts.push(tokens.len());
    basis.set("characters", tokens.len());
    basis.set("lines", lines.len());

    let shape = if markdown {
        markdown_blocks(&lines)
    } else {
        Shape {
            blocks: blank_blocks(&lines),
            ..Default::default()
        }
    };
    let mut blocks = shape.blocks;
    let mut unit = 0;
    if !markdown && blocks.len() == 1 && blocks[0].end - blocks[0].start > 1 {
        // No blank lines at all: one paragraph per line is the only structure.
        unit = 1;
        blocks = (blocks[0].start..blocks[0].end)
            .filter(|&l| !lines[l].trim().is_empty())
            .map(|l| Block::text(l, l + 1))
            .collect();
    }
    basis.set("paragraphs", blocks.len());
    basis.set("paragraph_unit", unit);
    let span = |b: &Block| {
        let end = starts[b.end] - usize::from(lines[b.end - 1].ends_with('\n'));
        (starts[b.start], end.max(starts[b.start]))
    };
    let paragraph = Keyed::new(key, b"paragraph");
    if blocks.len() <= MAX_BLOCKS {
        let (mut digests, mut first, mut last) = (vec![], vec![], vec![]);
        for b in &blocks {
            let (s, e) = span(b);
            digests.push(paragraph.numbers(&tokens[s..e]));
            first.push(s as u64);
            last.push(e as u64);
        }
        basis.lists.insert("paragraph", digests);
        basis.lists.insert("starts", first);
        basis.lists.insert("ends", last);
    }
    if markdown {
        let heads = blocks.iter().filter(|b| b.heading).count();
        basis.set("headings", heads);
        basis.set("code_blocks", blocks.iter().filter(|b| b.code).count());
        basis.set("links", shape.targets.len());
        basis.set("dialect", shape.dialect);
        let head = Keyed::new(key, b"section-head");
        let body = Keyed::new(key, b"section-body");
        let (mut names, mut bodies) = (vec![], vec![]);
        let mut current: Option<(u64, Vec<u64>)> = None;
        for b in &blocks {
            let (s, e) = span(b);
            let digest = paragraph.numbers(&tokens[s..e]);
            if b.heading || current.is_none() {
                if let Some((n, parts)) = current.take() {
                    names.push(n);
                    bodies.push(body.numbers(&parts));
                }
                let name = if b.heading {
                    head.numbers(&tokens[s..e])
                } else {
                    head.digest(&[b"preamble"])
                };
                current = Some((name, if b.heading { vec![] } else { vec![digest] }));
            } else if let Some((_, parts)) = &mut current {
                parts.push(digest);
            }
        }
        if let Some((n, parts)) = current {
            names.push(n);
            bodies.push(body.numbers(&parts));
        }
        basis.set("sections", names.len());
        if names.len() <= MAX_BLOCKS {
            basis.lists.insert("section_head", names);
            basis.lists.insert("section_body", bodies);
        }
        let rendered = shape.rendered.nfc().collect::<String>();
        basis.lists.insert(
            "rendered",
            vec![Keyed::new(key, b"rendered").digest(&[rendered.as_bytes()])],
        );
        let target = Keyed::new(key, b"link-target");
        let mut targets: Vec<u64> = shape
            .targets
            .iter()
            .map(|t| target.digest(&[t.as_bytes()]))
            .collect();
        targets.sort_unstable();
        basis.lists.insert("targets", targets);
    }
    basis.lists.insert("tokens", tokens);
    Ok(basis)
}

/// 0 none, 1 LF, 2 CRLF, 3 CR, 4 mixed.
fn endings(b: &[u8]) -> i64 {
    let (mut lf, mut crlf, mut cr) = (false, false, false);
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'\r' if b.get(i + 1) == Some(&b'\n') => crlf = true,
            b'\r' => cr = true,
            b'\n' if i == 0 || b[i - 1] != b'\r' => lf = true,
            _ => {}
        }
    }
    match (lf, crlf, cr) {
        (false, false, false) => 0,
        (true, false, false) => 1,
        (false, true, false) => 2,
        (false, false, true) => 3,
        _ => 4,
    }
}

#[derive(Clone, Copy)]
struct Block {
    start: usize,
    end: usize,
    heading: bool,
    code: bool,
}
impl Block {
    fn text(start: usize, end: usize) -> Self {
        Self {
            start,
            end,
            heading: false,
            code: false,
        }
    }
}
#[derive(Default)]
struct Shape {
    blocks: Vec<Block>,
    rendered: String,
    targets: Vec<String>,
    dialect: u32,
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn blank_blocks(lines: &[&str]) -> Vec<Block> {
    let mut out = vec![];
    let mut open = None;
    for (i, line) in lines.iter().enumerate() {
        match (blank(line), open) {
            (true, Some(s)) => {
                out.push(Block::text(s, i));
                open = None;
            }
            (false, None) => open = Some(i),
            _ => {}
        }
    }
    if let Some(s) = open {
        out.push(Block::text(s, lines.len()));
    }
    out
}

/// Up to three spaces of indentation, as CommonMark allows for block markers.
fn indent(line: &str) -> Option<&str> {
    let n = line.len() - line.trim_start_matches(' ').len();
    (n <= 3).then(|| &line[n..])
}
fn fence(line: &str) -> Option<(char, usize)> {
    let rest = indent(line)?;
    let c = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = rest.chars().take_while(|&x| x == c).count();
    (n >= 3 && !(c == '`' && rest[n..].contains('`'))).then_some((c, n))
}
fn atx(line: &str) -> Option<&str> {
    let rest = indent(line)?.trim_end_matches(['\n', '\r']);
    let n = rest.chars().take_while(|&c| c == '#').count();
    let after = &rest[n..];
    if !(1..=6).contains(&n) || !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    let text = after.trim();
    let closed = text.trim_end_matches('#');
    Some(if closed.is_empty() || closed.ends_with([' ', '\t']) {
        closed.trim_end()
    } else {
        text
    })
}
fn underline(line: &str) -> bool {
    let Some(rest) = indent(line) else {
        return false;
    };
    let rest = rest.trim_end();
    !rest.is_empty() && (rest.bytes().all(|c| c == b'=') || rest.bytes().all(|c| c == b'-'))
}

fn markdown_blocks(lines: &[&str]) -> Shape {
    let mut shape = Shape::default();
    let mut i = 0;
    let mut open: Option<usize> = None;
    let close = |shape: &mut Shape, open: &mut Option<usize>, end: usize| {
        if let Some(s) = open.take() {
            shape.blocks.push(Block::text(s, end));
        }
    };
    // Front matter is a dialect extension: kept as one block, never rendered.
    if lines.first().is_some_and(|l| l.trim_end() == "---")
        && let Some(n) = lines.iter().skip(1).position(|l| l.trim_end() == "---")
    {
        shape.dialect |= 1;
        shape.blocks.push(Block {
            code: true,
            ..Block::text(0, n + 2)
        });
        i = n + 2;
    }
    while i < lines.len() {
        let line = lines[i];
        if let Some((c, n)) = fence(line) {
            close(&mut shape, &mut open, i);
            let mut end = i + 1;
            while end < lines.len() {
                if let Some((d, m)) = fence(lines[end])
                    && d == c
                    && m >= n
                    && indent(lines[end]).is_some_and(|r| r.trim_start_matches(c).trim().is_empty())
                {
                    end += 1;
                    break;
                }
                end += 1;
            }
            for code in &lines[(i + 1).min(end)..end] {
                if fence(code).is_none() {
                    shape.rendered.push_str(code.trim_end());
                    shape.rendered.push('\n');
                }
            }
            shape.blocks.push(Block {
                code: true,
                ..Block::text(i, end)
            });
            i = end;
            continue;
        }
        if let Some(title) = atx(line) {
            close(&mut shape, &mut open, i);
            render(title, &mut shape);
            shape.blocks.push(Block {
                heading: true,
                ..Block::text(i, i + 1)
            });
            i += 1;
            continue;
        }
        if blank(line) {
            close(&mut shape, &mut open, i);
            i += 1;
            continue;
        }
        if let Some(s) = open
            && underline(line)
        {
            // Setext heading: the open paragraph and its underline.
            open = None;
            shape.blocks.push(Block {
                heading: true,
                ..Block::text(s, i + 1)
            });
            i += 1;
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with('|') {
            shape.dialect |= 2;
        }
        if trimmed.starts_with("[^") {
            shape.dialect |= 4;
        }
        if open.is_none() {
            open = Some(i);
        }
        render(line, &mut shape);
        i += 1;
    }
    close(&mut shape, &mut open, lines.len());
    shape
}

/// Approximate rendered text of one line outside code: markers, emphasis
/// and link targets removed. Used only to tell formatting from wording.
fn render(line: &str, shape: &mut Shape) {
    let mut rest = line.trim();
    if let Some(title) = atx(rest) {
        rest = title;
    }
    while let Some(r) = rest.strip_prefix('>') {
        rest = r.trim_start();
    }
    for marker in ["- ", "* ", "+ "] {
        if let Some(r) = rest.strip_prefix(marker) {
            rest = r;
            break;
        }
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && digits <= 9
        && let Some(r) = rest[digits..]
            .strip_prefix(". ")
            .or_else(|| rest[digits..].strip_prefix(") "))
    {
        rest = r;
    }
    for task in ["[ ] ", "[x] ", "[X] "] {
        if let Some(r) = rest.strip_prefix(task) {
            shape.dialect |= 8;
            rest = r;
        }
    }
    // A reference definition is a target, not text.
    if let Some(close) = rest.find("]:")
        && rest.starts_with('[')
        && !rest[1..close].contains(']')
    {
        shape.targets.push(rest[close + 2..].trim().to_owned());
        return;
    }
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '*' | '_' | '~' | '`' => continue,
            '!' if rest[at + 1..].starts_with('[') => continue,
            ']' if rest[at + 1..].starts_with('(') => {
                let inner = &rest[at + 2..];
                let end = inner.find(')').unwrap_or(inner.len());
                let target = inner[..end].split_whitespace().next().unwrap_or("");
                shape.targets.push(target.to_owned());
                let skip = at + 2 + end + 1;
                while chars.peek().is_some_and(|&(i, _)| i < skip) {
                    chars.next();
                }
            }
            '[' | ']' => continue,
            '<' if rest[at + 1..].starts_with("http") => {
                let inner = &rest[at + 1..];
                if let Some(end) = inner.find('>') {
                    shape.targets.push(inner[..end].to_owned());
                }
            }
            c if c.is_whitespace() => {
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
    }
    let out = out.trim_end();
    if !out.is_empty() {
        shape.rendered.push_str(out);
        shape.rendered.push('\n');
    }
}

pub(crate) fn compare(old: &Basis, new: &Basis, deadline: Instant) -> Map<String, Value> {
    let mut out = Map::new();
    let mut limits = vec![];
    let (a, b) = (old.list("tokens"), new.list("tokens"));
    let same_text = a == b;
    out.insert("text_identical".into(), json!(same_text));
    for (name, field) in [
        ("endings", "line_endings_changed"),
        ("bom", "byte_order_mark_changed"),
    ] {
        if old.value(name) != new.value(name) {
            out.insert(field.into(), json!(true));
        }
    }
    match compare_text(a, b, deadline) {
        Some((plus, minus)) => {
            out.insert("characters_added".into(), json!(plus));
            out.insert("characters_removed".into(), json!(minus));
        }
        None => limits.push("limited"),
    }
    let units = old.value("paragraph_unit") == new.value("paragraph_unit");
    let (p, q) = (old.list("paragraph"), new.list("paragraph"));
    if units
        && (!p.is_empty() || old.value("paragraphs") == Some(0))
        && (!q.is_empty() || new.value("paragraphs") == Some(0))
    {
        let found = alignment(p, q);
        out.insert("paragraph_moves".into(), json!(found.moves));
        out.insert("paragraph_edits".into(), json!(found.edits));
        out.insert("paragraphs_added".into(), json!(found.added));
        out.insert("paragraphs_removed".into(), json!(found.removed));
        if found.undecided > 0 {
            out.insert("paragraphs_undecided".into(), json!(found.undecided));
        }
        if found.moves > 0 {
            // Characters again with the moved paragraphs left out on both
            // sides, so a pure move reports no added or removed text.
            // Paragraph bodies only, so the blank lines that travel with a
            // moved paragraph are not counted as text either.
            let keep = |basis: &Basis, moved: Vec<usize>| {
                let (starts, ends, tokens) = (
                    basis.list("starts"),
                    basis.list("ends"),
                    basis.list("tokens"),
                );
                let mut skip = vec![false; starts.len()];
                for i in moved {
                    skip[i] = true;
                }
                (0..starts.len())
                    .filter(|&i| !skip[i])
                    .flat_map(|i| &tokens[starts[i] as usize..ends[i] as usize])
                    .copied()
                    .collect::<Vec<u64>>()
            };
            let x = keep(old, found.moved.iter().map(|m| m.0).collect());
            let y = keep(new, found.moved.iter().map(|m| m.1).collect());
            match compare_text(&x, &y, deadline) {
                Some((plus, minus)) => {
                    out.insert("edit_characters_added".into(), json!(plus));
                    out.insert("edit_characters_removed".into(), json!(minus));
                }
                None => limits.push("limited"),
            }
        }
    } else {
        limits.push("paragraph_alignment_unavailable");
    }
    if new.format == "md" {
        let (h, k) = (old.list("section_head"), new.list("section_head"));
        if !h.is_empty() && !k.is_empty() {
            let found = alignment(h, k);
            // Whole sections under repeated headings can still move as a unit.
            let whole = |b: &Basis| {
                b.list("section_head")
                    .iter()
                    .zip(b.list("section_body"))
                    .map(|(h, b)| h ^ b.rotate_left(32))
                    .collect::<Vec<u64>>()
            };
            let repeats =
                |names: &[u64], i: usize| names.iter().filter(|&&n| n == names[i]).count() > 1;
            let carried = alignment(&whole(old), &whole(new))
                .moved
                .iter()
                .filter(|&&(i, j)| repeats(h, i) || repeats(k, j))
                .count();
            out.insert("sections_moved".into(), json!(found.moves + carried));
            out.insert("sections_added".into(), json!(found.added));
            out.insert("sections_removed".into(), json!(found.removed));
            out.insert("sections_renamed".into(), json!(found.edits));
            if found.undecided > 0 {
                out.insert("sections_undecided".into(), json!(found.undecided));
            }
            // Body edits under a heading that exists exactly once on both sides.
            let index = |names: &[u64]| {
                let mut m: HashMap<u64, Option<usize>> = HashMap::new();
                for (i, n) in names.iter().enumerate() {
                    m.entry(*n).and_modify(|v| *v = None).or_insert(Some(i));
                }
                m
            };
            let (before, after) = (index(h), index(k));
            let edited = after
                .iter()
                .filter_map(|(n, j)| Some((before.get(n).copied()??, (*j)?)))
                .filter(|&(i, j)| {
                    old.list("section_body").get(i) != new.list("section_body").get(j)
                })
                .count();
            out.insert("sections_edited".into(), json!(edited));
            // A repeated heading whose section changed cannot be paired.
            let pairs = |b: &Basis| {
                let mut m: HashMap<(u64, u64), usize> = HashMap::new();
                for p in b.list("section_head").iter().zip(b.list("section_body")) {
                    *m.entry((*p.0, *p.1)).or_default() += 1;
                }
                m
            };
            let (was, now) = (pairs(old), pairs(new));
            let repeated = |n: &u64| {
                before.get(n).is_some_and(Option::is_none)
                    || after.get(n).is_some_and(Option::is_none)
            };
            let unpaired: usize = now
                .iter()
                .filter(|((head, _), _)| repeated(head))
                .map(|(p, n)| n.saturating_sub(was.get(p).copied().unwrap_or(0)))
                .sum();
            if unpaired > 0 {
                let total = unpaired
                    + out
                        .get("sections_undecided")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                out.insert("sections_undecided".into(), json!(total));
            }
        }
        let rendered_same = old.list("rendered") == new.list("rendered");
        out.insert("formatting_only".into(), json!(!same_text && rendered_same));
        let (s, t) = (old.list("targets"), new.list("targets"));
        let mut changed = 0;
        let (mut i, mut j) = (0, 0);
        while j < t.len() {
            if i < s.len() && s[i] < t[j] {
                i += 1;
            } else if i < s.len() && s[i] == t[j] {
                i += 1;
                j += 1;
            } else {
                changed += 1;
                j += 1;
            }
        }
        out.insert("link_targets_changed".into(), json!(changed));
    }
    if !limits.is_empty() {
        out.insert("limits".into(), json!(limits));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn diff(format: &str, a: &str, b: &str) -> Value {
        crate::local::compare_bytes(format, a.as_bytes(), b.as_bytes()).unwrap()["changes"].clone()
    }

    #[test]
    fn strict_utf8_rejects_binary_and_unknown_encodings() {
        let key = [3; 32];
        let later = Instant::now() + Duration::from_secs(5);
        assert_eq!(read(b"ab\0c", false, &key, later).unwrap_err(), "binary");
        assert_eq!(
            read(b"\xFF\xFEa\0", false, &key, later).unwrap_err(),
            "unsupported_encoding"
        );
        // EUC-KR bytes for a Korean word are not UTF-8.
        assert_eq!(
            read(b"\xc7\xd1\xb1\xdb", false, &key, later).unwrap_err(),
            "unsupported_encoding"
        );
        let b = read("\u{feff}가각\r\n".as_bytes(), false, &key, later).unwrap();
        assert_eq!(
            (b.value("characters"), b.value("bom"), b.value("endings")),
            (Some(3), Some(1), Some(2))
        );
    }

    #[test]
    fn graphemes_hangul_and_emoji_count_once() {
        // Decomposed Hangul and a family emoji are one user-perceived character each.
        let v =
            crate::local::inspect_bytes("txt", "\u{1100}\u{1161}\u{11a8}👨‍👩‍👧".as_bytes()).unwrap();
        assert_eq!(v["metrics"]["characters"], 2);
        let c = diff(
            "txt",
            "한글",
            "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}",
        );
        assert_eq!(
            (
                c["characters_added"].as_u64(),
                c["text_identical"].as_bool()
            ),
            (Some(0), Some(true))
        );
    }

    #[test]
    fn line_endings_only_and_same_length_replacement() {
        let c = diff("txt", "a\nb\n\nc\n", "a\r\nb\r\n\r\nc\r\n");
        assert_eq!(c["text_identical"], true);
        assert_eq!(c["line_endings_changed"], true);
        assert_eq!(c["characters_added"], 0);
        let c = diff("txt", "첫째\n\n둘째\n\n셋째", "첫째\n\n둘재\n\n셋째");
        assert_eq!(
            (
                c["characters_added"].as_u64(),
                c["characters_removed"].as_u64()
            ),
            (Some(1), Some(1))
        );
        assert_eq!(c["paragraph_edits"], 1);
        assert_eq!(c["text_identical"], false);
    }

    #[test]
    fn a_paragraph_moved_to_the_front_is_not_an_edit() {
        let c = diff(
            "txt",
            "A one\n\nB two\n\nC three\n\nD four",
            "D four\n\nA one\n\nB two\n\nC three",
        );
        assert_eq!(
            (c["paragraph_moves"].as_u64(), c["paragraph_edits"].as_u64()),
            (Some(1), Some(0))
        );
        assert_eq!(
            (
                c["edit_characters_added"].as_u64(),
                c["edit_characters_removed"].as_u64()
            ),
            (Some(0), Some(0))
        );
        let c = diff("txt", "A\n\nB\n\nC", "X\n\nA\n\nB\n\nC");
        assert_eq!(
            (
                c["paragraph_moves"].as_u64(),
                c["paragraphs_added"].as_u64()
            ),
            (Some(0), Some(1))
        );
        // Lines without blank separators are compared line by line.
        let c = diff("txt", "a\nb\nc\nd", "d\na\nb\nc");
        assert_eq!(c["paragraph_moves"], 1);
    }

    #[test]
    fn repeated_lines_stay_undecided_until_seen() {
        let c = diff("txt", "A\n\n대사\n\nB\n\n대사\n\nC", "A\n\n대사\n\nB\n\nC");
        assert_eq!(c["paragraphs_undecided"], 1);
        let c = diff(
            "txt",
            "A\n\n대사\n\nB\n\n대사\n\nC",
            "A\n\n대사\n\nB\n\n대사\n\nC",
        );
        assert!(c.get("paragraphs_undecided").is_none());
    }

    #[test]
    fn markdown_sections_code_and_formatting() {
        let doc = "# One\n\nalpha\n\n## Two\n\nbeta\n\n```\n# not a heading\n\nstill code\n```\n\n## Three\n\ngamma\n";
        let v = crate::local::inspect_bytes("md", doc.as_bytes()).unwrap();
        assert_eq!(v["metrics"]["headings"], 3);
        assert_eq!(v["metrics"]["code_blocks"], 1);
        let moved = "# One\n\nalpha\n\n## Three\n\ngamma\n\n## Two\n\nbeta\n\n```\n# not a heading\n\nstill code\n```\n";
        let c = diff("md", doc, moved);
        assert_eq!(
            (c["sections_moved"].as_u64(), c["sections_edited"].as_u64()),
            (Some(1), Some(0))
        );
        let edited = doc.replace("beta", "betA");
        let c = diff("md", doc, &edited);
        assert_eq!(
            (c["sections_moved"].as_u64(), c["sections_edited"].as_u64()),
            (Some(0), Some(1))
        );
        assert_eq!(c["formatting_only"], false);
        let c = diff("md", doc, &doc.replace("alpha", "*alpha*"));
        assert_eq!(c["formatting_only"], true);
        let c = diff(
            "md",
            "See [here](http://a.example).",
            "See [here](http://b.example).",
        );
        assert_eq!(
            (
                c["formatting_only"].as_bool(),
                c["link_targets_changed"].as_u64()
            ),
            (Some(true), Some(1))
        );
        // Setext headings and repeated titles.
        let s = crate::local::inspect_bytes("md", b"Title\n=====\n\ntext\n\nSub\n---\n\nmore\n")
            .unwrap();
        assert_eq!(s["metrics"]["headings"], 2);
        let c = diff("md", "# A\n\nx\n\n# A\n\ny\n", "# A\n\ny\n\n# A\n\nx\n");
        assert_eq!(c["sections_moved"], 1);
        let c = diff("md", "# A\n\nx\n\n# A\n\ny\n", "# A\n\nx\n\n# A\n\nz\n");
        assert_eq!(
            (
                c["sections_undecided"].as_u64(),
                c["sections_edited"].as_u64()
            ),
            (Some(1), Some(0))
        );
    }
}
