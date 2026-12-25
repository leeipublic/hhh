//! Collect boundaries from the actual filtered story reader. No additional
//! XML interpretation. Movement and edit candidates require unambiguous text.
use super::{File, LIMIT, Result, Snapshot, Tag, tag};
use crate::{docx, hwpx, text};
use std::{
    collections::HashMap,
    hash::Hash,
    ops::Range,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
#[derive(Default)]
pub(crate) struct Layout {
    pub table: bool,
    pub bold_runs: u32,
    starts: Vec<usize>,
    sections: Vec<usize>,
}
impl Layout {
    pub fn section(&mut self) {
        if self.sections.len() <= 10000 {
            self.sections.push(self.starts.len());
        }
    }
    pub fn collect(&self, key: &Tag, parts: &[(String, String)]) -> Option<Paragraphs> {
        if self.table
            || self.starts.len() > 10000
            || self.starts.is_empty()
            || parts.len() != self.sections.len().max(1)
        {
            return None;
        }
        let mut out = Vec::new();
        let mut offset = 0usize;
        let mut exact = true;
        for (i, (name, body)) in parts.iter().enumerate() {
            let a = self.sections.get(i).copied().unwrap_or(0);
            let b = self
                .sections
                .get(i + 1)
                .copied()
                .unwrap_or(self.starts.len());
            let starts = self.starts.get(a..b)?;
            if starts.first() != Some(&0) {
                return None;
            }
            let scope = tag(key, 0, name);
            let mut ordered = Vec::new();
            // HWPX stores a length and a section identifier before each body.
            if !self.sections.is_empty() {
                offset += 2;
            }
            let mut spans = Vec::new();
            let mut boundaries = body.grapheme_indices(true).peekable();
            for (pos, &start) in starts.iter().enumerate() {
                let end = starts.get(pos + 1).copied().unwrap_or(body.len());
                let paragraph = body.get(start..end)?;
                let first = offset;
                while boundaries.peek().is_some_and(|(i, _)| *i < end) {
                    boundaries.next();
                    offset += 1;
                }
                // A combining sequence may straddle two paragraph tags.
                exact &= boundaries.peek().map_or(body.len(), |p| p.0) == end;
                if !paragraph.trim().is_empty() {
                    spans.push(first..offset);
                    ordered.push(tag(&scope, 1, paragraph));
                } else if !paragraph.is_empty() {
                    // Whitespace can be real content, but is not a stable anchor.
                    exact = false;
                }
            }
            out.push((scope, ordered, spans));
        }
        out.sort_unstable_by_key(|v| v.0);
        let (sections, spans): (Vec<_>, Vec<_>) =
            out.into_iter().map(|(s, o, r)| ((s, o), r)).unzip();
        Some(Paragraphs(
            sections,
            exact.then(|| spans.into_iter().flatten().collect()),
        ))
    }
    pub fn mark(&mut self, offset: usize) {
        if self.starts.len() <= 10000 {
            self.starts.push(offset);
        }
    }
}

pub(super) fn read(
    file: &File,
    ext: &str,
    key: &Tag,
    out: &mut Snapshot,
    comparing: bool,
) -> Result<()> {
    let mut layout = Layout::default();
    let parts = if ext == "docx" {
        let doc = docx::with_layout(file, Some(&mut layout)).map_err(|e| match e {
            docx::Fault::Damaged => "damaged",
            docx::Fault::Limited => LIMIT,
            docx::Fault::Encrypted => "encrypted",
            docx::Fault::Unsupported => "unsupported",
        })?;
        out.bold_runs = Some(layout.bold_runs);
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
    out.paragraphs = layout.collect(key, &parts);
    if comparing && out.paragraphs.as_ref().is_some_and(|p| p.1.is_some()) {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut values = Vec::new();
        for (_, body) in &parts {
            if ext == "hwpx" {
                values.extend([[0; 32]; 2]);
            }
            let Some(tokens) = text::tokens(body, key, deadline) else {
                return Ok(());
            };
            values.extend(tokens);
        }
        out.body_tokens = Some(values);
    }
    if out.paragraphs.is_none() {
        out.limit("paragraph_alignment_unavailable");
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct Paragraphs(
    pub(super) Vec<(Tag, Vec<Tag>)>,
    #[serde(skip)] pub Option<Vec<Range<usize>>>,
);

// Never align across HWPX section boundaries or reuse an ambiguous anchor.
pub(crate) fn align(a: &Paragraphs, b: &Paragraphs) -> Option<Alignment> {
    if a.0.len() != b.0.len() {
        return None;
    }
    let mut total = Alignment::default();
    let (mut left_offset, mut right_offset) = (0, 0);
    for ((left, x), (right, y)) in a.0.iter().zip(&b.0) {
        if left != right {
            return None;
        }
        let found = align_gaps(x, y, true);
        if found.undecided != 0 {
            return None;
        }
        total.moves += found.moves;
        total.edits += found.edits;
        total.uncertain_characters |= found.uncertain_characters;
        total.added += found.added;
        total.removed += found.removed;
        total.edited.extend(
            found
                .edited
                .into_iter()
                .map(|(i, j)| (i + left_offset, j + right_offset)),
        );
        total
            .inserted
            .extend(found.inserted.into_iter().map(|i| i + right_offset));
        total
            .deleted
            .extend(found.deleted.into_iter().map(|i| i + left_offset));
        left_offset += x.len();
        right_offset += y.len();
    }
    Some(total)
}

/// Paragraph changes between two ordered digest lists.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Alignment {
    /// Unique paragraphs that kept their text but left the stable order.
    pub moves: usize,
    /// One-to-one replacements between the same unchanged neighbours.
    pub edits: usize,
    pub added: usize,
    pub removed: usize,
    /// Paragraphs in regions with repeated text, where no pairing is certain.
    pub undecided: usize,
    /// Old and new positions of the moved paragraphs.
    pub moved: Vec<(usize, usize)>,
    /// Old and new positions of the edited pairs.
    pub edited: Vec<(usize, usize)>,
    uncertain_characters: bool,
    inserted: Vec<usize>,
    deleted: Vec<usize>,
}

impl Alignment {
    /// Sum only confirmed paragraph bodies. No cross-section or cross-paragraph
    /// matching, and no partial total if even one edit cannot be measured.
    pub fn edit_counts(
        &self,
        a: &Paragraphs,
        b: &Paragraphs,
        old: Option<&[Tag]>,
        new: Option<&[Tag]>,
    ) -> Option<(i64, i64)> {
        // Two unmatched sides can be a replacement at the document edge,
        // or a paragraph moved and edited. Neither side is a confirmed total.
        if self.uncertain_characters || self.added != 0 && self.removed != 0 {
            return None;
        }
        let (x, y) = (a.1.as_ref()?, b.1.as_ref()?);
        let (mut plus, mut minus) = (0i64, 0i64);
        for &i in &self.inserted {
            plus += y.get(i)?.len() as i64;
        }
        for &i in &self.deleted {
            minus += x.get(i)?.len() as i64;
        }
        let deadline = Instant::now() + Duration::from_millis(15);
        for &(i, j) in &self.edited {
            let before = old?.get(x.get(i)?.clone())?;
            let after = new?.get(y.get(j)?.clone())?;
            let (p, m) = text::compare_text(before, after, deadline)?;
            plus += i64::from(p);
            minus += i64::from(m);
        }
        Some((plus, minus))
    }
}

/// Unique-anchor alignment. A digest that occurs exactly once on each side
/// is an anchor. The longest in-order run of anchors stays in place and the
/// other anchors are moves, so inserting one paragraph at the front moves
/// nothing. Between two stable anchors, the same number of paragraphs on
/// both sides are edits. Anything else that exists on one side only, or
/// lies before the first or after the last stable anchor, is an addition or
/// a removal. A repeated digest leaves its region undecided.
pub(crate) fn alignment<T: Hash + Eq>(old: &[T], new: &[T]) -> Alignment {
    align_gaps(old, new, false)
}

fn align_gaps<T: Hash + Eq>(old: &[T], new: &[T], single: bool) -> Alignment {
    let mut counts: HashMap<&T, (usize, usize, usize)> = HashMap::new();
    for (i, k) in old.iter().enumerate() {
        let c = counts.entry(k).or_default();
        c.0 += 1;
        c.2 = i;
    }
    for k in new {
        counts.entry(k).or_default().1 += 1;
    }
    let anchors: Vec<(usize, usize)> = new
        .iter()
        .enumerate()
        .filter_map(|(j, k)| {
            let &(a, b, i) = counts.get(k)?;
            (a == 1 && b == 1).then_some((i, j))
        })
        .collect();
    let stable = increasing(anchors.iter().map(|&(i, _)| i));
    let mut result = Alignment::default();
    let mut unmatched_old = std::collections::HashSet::new();
    let mut unmatched_new = std::collections::HashSet::new();
    let mut kept = Vec::with_capacity(stable.len() + 1);
    let mut skip_old = vec![false; old.len()];
    let mut skip_new = vec![false; new.len()];
    for (n, &(i, j)) in anchors.iter().enumerate() {
        skip_old[i] = true;
        skip_new[j] = true;
        if stable.binary_search(&n).is_ok() {
            kept.push((i, j));
        } else {
            result.moved.push((i, j));
        }
    }
    result.moves = result.moved.len();
    kept.push((old.len(), new.len()));
    let last = kept.len() - 1;
    let (mut from_old, mut from_new) = (0, 0);
    for (n, (i, j)) in kept.into_iter().enumerate() {
        let a: Vec<usize> = (from_old..i).filter(|&x| !skip_old[x]).collect();
        let b: Vec<usize> = (from_new..j).filter(|&x| !skip_new[x]).collect();
        (from_old, from_new) = (i + 1, j + 1);
        let same = |(x, y): (&usize, &usize)| old[*x] == new[*y];
        let prefix = a.iter().zip(&b).take_while(|&p| same(p)).count();
        let (a, b) = (&a[prefix..], &b[prefix..]);
        let suffix = a
            .iter()
            .rev()
            .zip(b.iter().rev())
            .take_while(|&p| same(p))
            .count();
        let (a, b) = (&a[..a.len() - suffix], &b[..b.len() - suffix]);
        if single {
            // Across separate gaps these could be moved repeated paragraphs.
            unmatched_old.extend(a.iter().map(|&x| &old[x]));
            unmatched_new.extend(b.iter().map(|&y| &new[y]));
        }
        let repeated = a.iter().map(|&x| &old[x]).chain(b.iter().map(|&y| &new[y]));
        // For a paragraph, identical neighbours can leave just one
        // substitution or a pure insertion/deletion. A repeated copy
        // cannot identify a move, but the edit count is still determined.
        let simple = single
            && result.moves == 0
            && (a.is_empty() || b.is_empty() || (a.len() == 1 && b.len() == 1));
        if simple
            && ((!a.is_empty() && !b.is_empty() && (n == 0 || n == last))
                || repeated.clone().any(|k| counts[k].0 > 1 || counts[k].1 > 1))
        {
            result.uncertain_characters = true;
        }
        if !simple
            && ((single && !a.is_empty() && !b.is_empty() && (a.len() != 1 || b.len() != 1))
                || repeated
                    .into_iter()
                    .any(|k| counts[k].0 > 1 || counts[k].1 > 1))
        {
            result.undecided += a.len().max(b.len());
        } else if a.len() == b.len() && (simple || n != 0 && n != last) {
            result.edits += a.len();
            result
                .edited
                .extend(a.iter().copied().zip(b.iter().copied()));
        } else {
            if single {
                result.deleted.extend_from_slice(a);
                result.inserted.extend_from_slice(b);
            }
            result.removed += a.len();
            result.added += b.len();
        }
    }
    if !unmatched_old.is_disjoint(&unmatched_new) {
        result.undecided += 1;
    }
    result
}

/// Positions (into `values`) of one longest strictly increasing subsequence.
pub(crate) fn increasing(values: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let values: Vec<usize> = values.into_iter().collect();
    let mut tails: Vec<usize> = Vec::new();
    let mut previous = vec![usize::MAX; values.len()];
    for (n, &v) in values.iter().enumerate() {
        let k = tails.partition_point(|&t| values[t] < v);
        if k > 0 {
            previous[n] = tails[k - 1];
        }
        if k == tails.len() {
            tails.push(n);
        } else {
            tails[k] = n;
        }
    }
    let mut out = vec![0; tails.len()];
    let mut at = tails.last().copied();
    for slot in out.iter_mut().rev() {
        let n = at.expect("chain length");
        *slot = n;
        at = (previous[n] != usize::MAX).then_some(previous[n]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(old: &str, new: &str) -> Alignment {
        let split = |s: &str| s.chars().collect::<Vec<_>>();
        alignment(&split(old), &split(new))
    }

    #[test]
    fn moves_inside_a_replacement_gap_do_not_make_edits_certain() {
        let doc = |s: &str| {
            Paragraphs(
                vec![([0; 32], s.bytes().map(|ch| [ch; 32]).collect())],
                None,
            )
        };
        assert!(align(&doc("AxMyBCD"), &doc("AuvBCDM")).is_none());
    }
    #[test]
    fn inserting_at_the_front_moves_nothing() {
        let found = run("ABCD", "XABCD");
        assert_eq!((found.moves, found.added, found.edits), (0, 1, 0));
        assert_eq!(run("ABCD", "BCD").removed, 1);
    }

    #[test]
    fn moves_edits_and_repeats_are_separate() {
        let moved = run("ABCD", "DABC");
        assert_eq!((moved.moves, moved.edits, moved.undecided), (1, 0, 0));
        assert_eq!(moved.moved, vec![(3, 0)]);
        let edited = run("ABC", "AXC");
        assert_eq!((edited.edits, edited.added, edited.removed), (1, 0, 0));
        // Same-length replacement next to a move.
        let both = run("ABCDE", "EAXCD");
        assert_eq!((both.moves, both.edits), (1, 1));
        // A repeated line between stable anchors leaves only that region open.
        let repeated = run("A*B*C", "A*B**C");
        assert_eq!((repeated.undecided, repeated.moves), (1, 0));
        assert_eq!(run("A*B*C", "A*B*C"), Alignment::default());
        assert_eq!(run("A*B*C", "A*B*CD").added, 1);
        // Uneven replacement and replacement at an edge are not paired.
        let uneven = run("AXC", "AYZC");
        assert_eq!((uneven.removed, uneven.added, uneven.edits), (1, 2, 0));
        let edge = run("XBC", "YBC");
        assert_eq!((edge.removed, edge.added, edge.edits), (1, 1, 0));
        let swapped = run("AB", "BA");
        assert_eq!(swapped.moves, 1);
        assert_eq!(run("", "AB").added, 2);
    }

    #[test]
    fn single_paragraph_replacements_and_contiguous_repeats() {
        for (old, new) in [("a", "b"), ("abc", "xbc"), ("abbc", "axbc")] {
            let delta = align_gaps(old.as_bytes(), new.as_bytes(), true);
            assert_eq!((delta.edits, delta.undecided), (1, 0));
        }
        assert!(align_gaps(b"aaxbb", b"abxba", true).undecided > 0);
        assert!(align_gaps(b"aab", b"aba", true).undecided > 0);
        let inserted = align_gaps(b"abbc", b"abbbc", true);
        assert_eq!((inserted.added, inserted.moves), (1, 0));
    }
    #[test]
    fn increasing_returns_one_longest_chain() {
        assert_eq!(increasing([3, 0, 1, 2]), vec![1, 2, 3]);
        assert_eq!(increasing([]), Vec::<usize>::new());
        assert_eq!(increasing([2, 1]).len(), 1);
    }
}
