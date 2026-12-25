//! Straight-alpha RGBA8 or RGBA16 rows. Caller supplies a sample encoding
//! ID and a decoder that independently limits expansion. Digests persist
//! only after the caller keys them per project (see `protect`).
// Also compiled into tests by #[path]; not every helper is used there.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
const SIDE: usize = 64;
pub(crate) const PSD_PLANES8: u32 = 5;
pub(crate) const PSD_PLANES16: u32 = 6;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    collect::<4>(width, height, encoding, rows, cancel)
}

/// Big-endian RGBA16 rows, eight bytes per pixel.
pub fn tiles16<'a>(
    width: usize,
    height: usize,
    encoding: u32,
    rows: impl IntoIterator<Item = &'a [u8]>,
    cancel: impl Fn() -> bool,
) -> Option<TileSet> {
    collect::<8>(width, height, encoding, rows, cancel)
}

/// Incremental form for decoders that produce one row at a time.
pub struct Builder<const N: usize> {
    width: usize,
    height: usize,
    encoding: u32,
    top: usize,
    band: Vec<Sha256>,
    hashes: Vec<[u8; 32]>,
}
impl<const N: usize> Builder<N> {
    pub fn new(width: usize, height: usize, encoding: u32) -> Option<Self> {
        if encoding == 0
            || width == 0
            || height == 0
            || width > 16384
            || height > 16384
            || width.checked_mul(height)? > 16 * 1024 * 1024
        {
            return None;
        }
        Some(Self {
            width,
            height,
            encoding,
            top: 0,
            band: vec![],
            hashes: vec![],
        })
    }
    pub fn row(&mut self, row: &[u8]) -> Option<()> {
        if self.top >= self.height || row.len() != self.width * N {
            return None;
        }
        if self.top.is_multiple_of(SIDE) {
            let h = (self.height - self.top).min(SIDE);
            let (width, top, encoding) = (self.width, self.top, self.encoding);
            self.band = (0..width)
                .step_by(SIDE)
                .map(|left| {
                    let mut digest = Sha256::new();
                    digest.update(if N == 4 {
                        &b"hhh:inspect:rgba8:1"[..]
                    } else {
                        &b"hhh:inspect:rgba16:1"[..]
                    });
                    digest.update(encoding.to_be_bytes());
                    for n in [left, top, (width - left).min(SIDE), h] {
                        digest.update((n as u32).to_be_bytes());
                    }
                    digest
                })
                .collect();
        }
        for (part, digest) in row.chunks(SIDE * N).zip(&mut self.band) {
            for pixel in part.as_chunks::<N>().0 {
                // Colour under a fully transparent pixel is not visible.
                // A fourth PSD channel can be an arbitrary saved selection.
                digest.update(
                    if !matches!(self.encoding, PSD_PLANES8 | PSD_PLANES16)
                        && pixel[N - N / 4..].iter().all(|&b| b == 0)
                    {
                        &[0; N]
                    } else {
                        pixel
                    },
                );
            }
        }
        self.top += 1;
        if self.top.is_multiple_of(SIDE) || self.top == self.height {
            for digest in self.band.drain(..) {
                self.hashes.push(digest.finalize().into());
            }
        }
        Some(())
    }
    pub fn finish(self) -> Option<TileSet> {
        (self.top == self.height).then_some(TileSet {
            width: self.width,
            height: self.height,
            encoding: self.encoding,
            hashes: self.hashes,
        })
    }
}

fn collect<'a, const N: usize>(
    width: usize,
    height: usize,
    encoding: u32,
    rows: impl IntoIterator<Item = &'a [u8]>,
    cancel: impl Fn() -> bool,
) -> Option<TileSet> {
    let mut builder = Builder::<N>::new(width, height, encoding)?;
    let mut input = rows.into_iter();
    for _ in 0..height {
        if cancel() {
            return None;
        }
        builder.row(input.next()?)?;
    }
    if input.next().is_some() {
        return None;
    }
    builder.finish()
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

/// Row-major indices of the tiles that differ. None when the geometry or
/// encoding differs, or a stored set is malformed: never a partial answer.
pub fn changed(a: &TileSet, b: &TileSet) -> Option<Vec<u32>> {
    if a.dimensions() != b.dimensions()
        || a.encoding != b.encoding
        || a.hashes.len() != a.count()
        || b.hashes.len() != b.count()
    {
        return None;
    }
    Some(
        (0..a.hashes.len())
            .filter(|&i| a.hashes[i] != b.hashes[i])
            .map(|i| i as u32)
            .collect(),
    )
}

impl TileSet {
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }
    pub fn count(&self) -> usize {
        self.width.div_ceil(SIDE) * self.height.div_ceil(SIDE)
    }
    pub fn digests(&self) -> &[[u8; 32]] {
        &self.hashes
    }
    /// Replace each digest, e.g. with a per-project keyed digest before storage.
    pub fn protect(&mut self, mut f: impl FnMut(&mut [u8; 32])) {
        self.hashes.iter_mut().for_each(&mut f);
    }
}
