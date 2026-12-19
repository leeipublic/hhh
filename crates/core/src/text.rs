//! Rule 1.0.0: NFC, extended graphemes, shortest insert/delete script.
//! Tokens stay on this device. Only compare tokens created with the same project key.
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;
pub(crate) type Tokens = Vec<[u8; 32]>;
pub const MAX_GRAPHEMES: usize = 1_000_000;

const LIMIT: Duration = Duration::from_secs(30);

pub fn count(input: &str) -> Option<usize> {
    // Default extended grapheme boundaries are invariant under canonical normalization.
    let n = input.graphemes(true).take(MAX_GRAPHEMES + 1).count();
    (n <= MAX_GRAPHEMES).then_some(n)
}

pub(crate) fn tokens(input: &str, key: &[u8; 32], deadline: Instant) -> Option<Tokens> {
    let mut output = Vec::new();
    each_token(input, key, deadline, |token| output.push(token))?;
    Some(output)
}

/// The first eight bytes of each keyed token. For local-only bases where a
/// full token per grapheme would cost four times the space.
pub(crate) fn short_tokens(input: &str, key: &[u8; 32], deadline: Instant) -> Option<Vec<u64>> {
    let mut output = Vec::new();
    each_token(input, key, deadline, |token: [u8; 32]| {
        output.push(u64::from_le_bytes(
            token[..8].try_into().expect("eight bytes"),
        ))
    })?;
    Some(output)
}

fn each_token(
    input: &str,
    key: &[u8; 32],
    deadline: Instant,
    mut push: impl FnMut([u8; 32]),
) -> Option<()> {
    if crate::reader::cancelled() {
        return None;
    }
    let mac = Hmac::<Sha256>::new_from_slice(key).ok()?;
    let mut normalized = String::new();
    for (n, g) in input.graphemes(true).enumerate() {
        // A single degenerate combining sequence must not allocate an
        // unbounded normalization buffer before the next cancellation check.
        if n == MAX_GRAPHEMES
            || g.len() > 64 * 1024
            || n.is_multiple_of(256) && (crate::reader::cancelled() || Instant::now() >= deadline)
        {
            return None;
        }
        let mut state = mac.clone();
        if g.is_ascii() {
            // ASCII is already in NFC.
            state.update(g.as_bytes());
        } else {
            normalized.clear();
            normalized.extend(g.nfc());
            state.update(normalized.as_bytes());
        }
        push(state.finalize().into_bytes().into());
    }
    Some(())
}
pub fn delta(old: &str, new: &str) -> Option<(u32, u32)> {
    if old.is_empty() {
        return Some((count(new)? as u32, 0));
    }
    if new.is_empty() {
        return Some((0, count(old)? as u32));
    }
    let mut key = [0; 32];
    getrandom::fill(&mut key).ok()?;
    let deadline = Instant::now() + LIMIT;
    compare_text(
        &tokens(old, &key, deadline)?,
        &tokens(new, &key, deadline)?,
        deadline,
    )
}
/// Myers frontier. Bound memory by the input length, not the number of edits squared.
/// A timeout means "unknown", never an approximate or zero count.
pub(crate) fn compare_text<T: PartialEq>(
    old: &[T],
    new: &[T],
    deadline: Instant,
) -> Option<(u32, u32)> {
    if crate::reader::cancelled() || old.len().max(new.len()) > MAX_GRAPHEMES {
        return None;
    }

    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[prefix..], &new[prefix..]);
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (n, m) = ((old.len() - suffix) as isize, (new.len() - suffix) as isize);
    if n == 0 || m == 0 {
        return Some((m as u32, n as u32));
    }
    let offset = n + m + 1;
    let mut frontier = vec![0isize; (2 * offset + 1) as usize];
    for d in 0..=n + m {
        if crate::reader::cancelled() || Instant::now() >= deadline {
            return None;
        }
        for k in ((-d + 2 * (d - m).max(0))..=(d - 2 * (d - n).max(0))).step_by(2) {
            let i = (offset + k) as usize;
            let mut x = if k == -d || (k != d && frontier[i - 1] < frontier[i + 1]) {
                frontier[i + 1]
            } else {
                frontier[i - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && old[x as usize] == new[y as usize] {
                x += 1;
                y += 1
            }
            frontier[i] = x;
            if x == n && y == m {
                let lcs = (n + m - d) / 2;
                return Some(((m - lcs) as u32, (n - lcs) as u32));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicBool};
    #[test]
    fn cancellation_is_scoped_and_pathological_graphemes_are_not_partially_counted() {
        let stop = Arc::new(AtomicBool::new(true));
        let run = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + LIMIT;
        let read = |text: &str| tokens(text, &[0; 32], deadline);
        crate::reader::with_cancellation(&stop, || {
            assert!(read("ab").is_none());
            assert!(compare_text::<u64>(&[], &[], deadline).is_none());
            crate::reader::with_cancellation(&run, || assert_eq!(read("ab").unwrap().len(), 2));
            assert!(read("ab").is_none());
            assert!(
                std::thread::spawn(crate::reader::cancelled)
                    .join()
                    .is_ok_and(|v| !v)
            );
        });
        assert_eq!(read("ab").unwrap().len(), 2);
        assert!(read(&format!("a{}", "\u{301}".repeat(32768))).is_none());
    }
}
