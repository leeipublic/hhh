//! Collect boundaries from the actual filtered story reader. No additional
//! XML interpretation. Movement and edit candidates require unambiguous text.
use super::{File, LIMIT, Result, Snapshot, Tag, tag};
use crate::{docx, hwpx, text};
use std::{collections::HashMap, hash::Hash};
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

/// Paragraph alignment in one scope. Counts keep the old meaning for the
/// existing diagnostic: any ambiguous region makes the whole result unknown.
pub(super) fn align(a: &(Tag, Vec<Tag>), b: &(Tag, Vec<Tag>)) -> Option<Alignment> {
    if a.0 != b.0 {
        return None;
    }
    let found = alignment(&a.1, &b.1);
    (found.undecided == 0).then_some(found)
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
}

/// Unique-anchor alignment. A digest that occurs exactly once on each side
/// is an anchor. The longest in-order run of anchors stays in place and the
/// other anchors are moves, so inserting one paragraph at the front moves
/// nothing. Between two stable anchors, the same number of paragraphs on
/// both sides are edits. Anything else that exists on one side only, or
/// lies before the first or after the last stable anchor, is an addition or
/// a removal. A repeated digest leaves its region undecided.
pub(crate) fn alignment<T: Hash + Eq>(old: &[T], new: &[T]) -> Alignment {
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
        let repeated = a.iter().map(|&x| &old[x]).chain(b.iter().map(|&y| &new[y]));
        if repeated
            .into_iter()
            .any(|k| counts[k].0 > 1 || counts[k].1 > 1)
        {
            result.undecided += a.len().max(b.len());
        } else if a.len() == b.len() && n != 0 && n != last {
            result.edits += a.len();
            result
                .edited
                .extend(a.iter().copied().zip(b.iter().copied()));
        } else {
            result.removed += a.len();
            result.added += b.len();
        }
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
    fn increasing_returns_one_longest_chain() {
        assert_eq!(increasing([3, 0, 1, 2]), vec![1, 2, 3]);
        assert_eq!(increasing([]), Vec::<usize>::new());
        assert_eq!(increasing([2, 1]).len(), 1);
    }
}
