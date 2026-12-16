//! Straight-alpha RGBA8 only. Caller supplies a sample encoding ID
//! and a decoder that independently limits expansion. No persisted digests.
use sha2::{Digest, Sha256};
const SIDE: usize = 64;
pub struct TileSet {
    width: usize,
    height: usize,
    encoding: u32,
    hashes: Vec<[u8; 32]>,
}

pub fn tiles<'a>(
    width: usize,
    height: usize,
    encoding: u32,
    rows: impl IntoIterator<Item = &'a [u8]>,
    cancel: impl Fn() -> bool,
) -> Option<TileSet> {
    if encoding == 0
        || width == 0
        || height == 0
        || width > 16384
        || height > 16384
        || width.checked_mul(height)? > 16 * 1024 * 1024
    {
        return None;
    }
    let mut input = rows.into_iter();
    let mut hashes = vec![];
    for top in (0..height).step_by(SIDE) {
        let h = (height - top).min(SIDE);
        let mut band: Vec<_> = (0..width)
            .step_by(SIDE)
            .map(|left| {
                let mut digest = Sha256::new();
                digest.update(b"hhh:inspect:rgba8:1");
                digest.update(encoding.to_be_bytes());
                for n in [left, top, (width - left).min(SIDE), h] {
                    digest.update((n as u32).to_be_bytes());
                }
                digest
            })
            .collect();
        for _ in 0..h {
            if cancel() {
                return None;
            }
            let row = input.next()?;
            if row.len() != width * 4 {
                return None;
            }
            for (part, digest) in row.chunks(SIDE * 4).zip(&mut band) {
                for rgba in part.as_chunks::<4>().0 {
                    digest.update(if rgba[3] == 0 { &[0; 4] } else { rgba });
                }
            }
        }
        for hash in band {
            hashes.push(hash.finalize().into());
        }
    }
    if input.next().is_some() {
        return None;
    }
    Some(TileSet {
        width,
        height,
        encoding,
        hashes,
    })
}

pub fn upper_bound(a: &TileSet, b: &TileSet) -> Option<(usize, usize)> {
    if a.dimensions() != b.dimensions() || a.encoding != b.encoding {
        return None;
    }
    let columns = a.width.div_ceil(SIDE);
    let mut area = 0;
    for (i, (x, y)) in a.hashes.iter().zip(&b.hashes).enumerate() {
        if x != y {
            area += (a.width - (i % columns) * SIDE).min(SIDE)
                * (a.height - (i / columns) * SIDE).min(SIDE);
        }
    }
    Some((area, a.width * a.height))
}

impl TileSet {
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }
}
