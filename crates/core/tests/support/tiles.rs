//! Independent small-image oracle. Count pixels directly, without hashing,
//! planar decoding, or sharing the production tile walk and edge arithmetic.
use std::collections::BTreeSet;

pub fn oracle(width: usize, height: usize, left: &[u8], right: &[u8]) -> (usize, usize) {
    assert_eq!(left.len(), width * height * 4);
    assert_eq!(right.len(), left.len());
    let cell = |i: usize| (i % width / 64, i / width / 64);
    let mut changed = 0;
    let mut touched = BTreeSet::new();
    for (i, (a, b)) in left
        .as_chunks::<4>()
        .0
        .iter()
        .zip(right.as_chunks::<4>().0.iter())
        .enumerate()
    {
        if a != b && (a[3] != 0 || b[3] != 0) {
            changed += 1;
            touched.insert(cell(i));
        }
    }
    let area = (0..width * height)
        .filter(|i| touched.contains(&cell(*i)))
        .count();
    assert!(changed <= area && area <= width * height);
    (changed, area)
}
