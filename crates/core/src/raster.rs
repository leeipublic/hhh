//! Shared bounded PNG decode for KRA composites and local PNG files. Rows
//! are streamed unless the image is interlaced, so memory does not grow with
//! the canvas. An animated PNG is its own outcome. Compressed data is never
//! fingerprinted: recompression and metadata-only saves keep the same pixels.
use crate::local::{Basis, Keyed};
use crate::reader::details::tiles::{self, Builder, TileSet};
use png::{BitDepth, ColorType, Decoder, Limits, Transformations};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{io::Cursor, time::Instant};

pub(crate) const MAX_PIXELS: u64 = 40_000_000;
const MIB: usize = 1024 * 1024;
const BAD: &str = "damaged";
const LIMIT: &str = "limited";
/// Receives a whole decoded 8-bit RGB or RGBA image: width, height, channels, samples.
pub(crate) type Frame<'a> = &'a mut dyn FnMut(u32, u32, usize, &[u8]);

/// Tile encodings: 8-bit canonical rows (as the KRA diagnostic always
/// used) and normalised RGBA16 rows.
const RGBA8: u32 = 1;
const RGBA16: u32 = 3;
enum Rows {
    Eight(Builder<4>),
    Sixteen(Builder<8>),
}

pub(crate) struct Options {
    /// Hash exactly as the KRA composite digest always has (no domain, the
    /// colour under transparent pixels included), so stored digests still match.
    pub legacy: bool,
    pub tiles: bool,
    /// Largest decoded frame accepted at all.
    pub frame: usize,
    /// Largest frame that may be held in memory (interlaced images only).
    pub buffer: usize,
    pub color: bool,
}

pub(crate) struct Decoded {
    pub width: u32,
    pub height: u32,
    pub pixels: [u8; 32],
    pub tiles: Option<TileSet>,
    pub color_type: u8,
    pub bit_depth: u8,
    pub interlaced: bool,
    /// Digest of the colour space tags (iCCP, sRGB, gAMA, cHRM).
    pub color: [u8; 32],
}

/// `frame` receives the whole decoded 8-bit RGB or RGBA image before
/// normalisation. Asking for it keeps the full frame in memory.
pub(crate) fn decode(
    bytes: &[u8],
    options: &Options,
    deadline: Instant,
    frame: Option<Frame>,
) -> Result<Decoded, &'static str> {
    let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), Limits { bytes: 8 * MIB });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(!options.color);
    decoder.set_transformations(Transformations::EXPAND);
    let info = decoder.read_header_info().map_err(|_| BAD)?;
    let (width, height) = info.size();
    if width > 100_000 || height > 100_000 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(LIMIT);
    }
    let mut reader = decoder.read_info().map_err(|_| BAD)?;
    if reader.info().animation_control.is_some() {
        return Err("animated_png");
    }
    let (color_type, bit_depth) = (reader.info().color_type, reader.info().bit_depth);
    let interlaced = reader.info().interlaced;
    let color = tags(reader.info());
    let length = reader.output_buffer_size().ok_or(LIMIT)?;
    let whole = interlaced || frame.is_some();
    if length > options.frame || whole && length > options.buffer {
        return Err(LIMIT);
    }
    let (output, depth) = reader.output_color_type();
    let stride = match depth {
        BitDepth::Eight => 1,
        BitDepth::Sixteen => 2,
        _ => return Err(BAD),
    };
    let channels = output.samples();
    let line_size = width as usize * stride * channels;
    if reader.output_line_size(width) != Some(line_size) || output == ColorType::Indexed {
        return Err(BAD);
    }

    // Canonical rows: RGBA8 for 8-bit sources, RGBA16 (network order) for
    // 16-bit ones, unpremultiplied. The legacy digest always uses RGBA16 with
    // 8-bit samples replicated, exactly as stored KRA digests were made.
    let eight = stride == 1;
    let mut hash = Sha256::new();
    if !options.legacy {
        hash.update(if eight {
            &b"hhh:local:png:rgba8:1"[..]
        } else {
            &b"hhh:local:png:rgba16:1"[..]
        });
    }
    hash.update(width.to_be_bytes());
    hash.update(height.to_be_bytes());
    let mut builder = match (options.tiles, eight) {
        (false, _) => None,
        (true, true) => Builder::<4>::new(width as usize, height as usize, RGBA8).map(Rows::Eight),
        (true, false) => {
            Builder::<8>::new(width as usize, height as usize, RGBA16).map(Rows::Sixteen)
        }
    };
    // Without tiles the canonical rows are hashed directly.
    let direct = options.legacy || builder.is_none();
    let mut wide = Vec::with_capacity(width as usize * 8);
    let mut narrow = Vec::with_capacity(width as usize * 4);
    let mut rows = 0;
    let mut visit = |row: &[u8]| -> Result<(), &'static str> {
        if row.len() != line_size || rows >= height {
            return Err(BAD);
        }
        if rows % 64 == 0 && (Instant::now() >= deadline || crate::reader::cancelled()) {
            return Err(LIMIT);
        }
        rows += 1;
        if options.legacy || !eight {
            wide.clear();
            for pixel in row.chunks_exact(channels * stride) {
                let sample = |index: usize| {
                    let i = index * stride;
                    [pixel[i], pixel[i + stride - 1]]
                };
                let opaque = [255, 255];
                let rgba = match output {
                    ColorType::Rgba => [sample(0), sample(1), sample(2), sample(3)],
                    ColorType::Rgb => [sample(0), sample(1), sample(2), opaque],
                    ColorType::Grayscale => [sample(0), sample(0), sample(0), opaque],
                    ColorType::GrayscaleAlpha => [sample(0), sample(0), sample(0), sample(1)],
                    ColorType::Indexed => return Err(BAD),
                };
                if !options.legacy && rgba[3] == [0, 0] {
                    wide.extend_from_slice(&[0; 8]);
                } else {
                    wide.extend_from_slice(rgba.as_flattened());
                }
            }
        }
        let canonical: &[u8] = if !eight {
            &wide
        } else if output == ColorType::Rgba && !direct {
            // Tiles hide colour under transparent pixels themselves.
            row
        } else {
            narrow.clear();
            for pixel in row.chunks_exact(channels) {
                let rgba = match output {
                    ColorType::Rgba => [pixel[0], pixel[1], pixel[2], pixel[3]],
                    ColorType::Rgb => [pixel[0], pixel[1], pixel[2], 255],
                    ColorType::Grayscale => [pixel[0], pixel[0], pixel[0], 255],
                    ColorType::GrayscaleAlpha => [pixel[0], pixel[0], pixel[0], pixel[1]],
                    ColorType::Indexed => return Err(BAD),
                };
                narrow.extend_from_slice(if rgba[3] == 0 { &[0; 4] } else { &rgba });
            }
            &narrow
        };
        if options.legacy {
            hash.update(&wide);
        } else if direct {
            hash.update(canonical);
        }
        match &mut builder {
            Some(Rows::Eight(b)) => b.row(canonical).ok_or(BAD)?,
            Some(Rows::Sixteen(b)) => b.row(canonical).ok_or(BAD)?,
            None => (),
        }
        Ok(())
    };
    if whole {
        let mut decoded = vec![0; length];
        let out = reader.next_frame(&mut decoded).map_err(|_| BAD)?;
        if out.width != width || out.height != height || out.line_size != line_size {
            return Err(BAD);
        }
        if let Some(f) = frame
            && matches!(output, ColorType::Rgba | ColorType::Rgb)
            && stride == 1
        {
            f(width, height, channels, &decoded);
        }
        for row in decoded.chunks_exact(line_size) {
            visit(row)?;
        }
    } else {
        while let Some(row) = reader.next_row().map_err(|_| BAD)? {
            visit(row.data())?;
        }
    }
    reader.finish().map_err(|_| BAD)?;
    if rows != height {
        return Err(BAD);
    }
    let tiles = match builder {
        Some(Rows::Eight(b)) => Some(b.finish().ok_or(BAD)?),
        Some(Rows::Sixteen(b)) => Some(b.finish().ok_or(BAD)?),
        None => None,
    };
    if !direct && let Some(t) = &tiles {
        // The tiles already cover every canonical pixel once: hash their
        // digests instead of hashing the canvas a second time.
        for d in t.digests() {
            hash.update(d);
        }
    }
    Ok(Decoded {
        width,
        height,
        pixels: hash.finalize().into(),
        tiles,
        color_type: color_type as u8,
        bit_depth: bit_depth as u8,
        interlaced,
        color,
    })
}

fn tags(info: &png::Info) -> [u8; 32] {
    let mut h = Sha256::new();
    if let Some(icc) = &info.icc_profile {
        h.update(b"iccp");
        h.update((icc.len() as u64).to_be_bytes());
        h.update(icc);
    }
    if let Some(intent) = info.srgb {
        h.update([b's', intent as u8]);
    }
    if let Some(g) = info.gama_chunk {
        h.update(b"gama");
        h.update(g.into_scaled().to_be_bytes());
    }
    if let Some(c) = info.chrm_chunk {
        h.update(b"chrm");
        for (x, y) in [c.white, c.red, c.green, c.blue] {
            h.update(x.into_scaled().to_be_bytes());
            h.update(y.into_scaled().to_be_bytes());
        }
    }
    h.finalize().into()
}

/// Local PNG basis: geometry, keyed pixel and colour-tag digests, keyed tiles.
pub(crate) fn png(
    bytes: &[u8],
    key: &[u8; 32],
    deadline: Instant,
) -> Result<crate::local::Basis, &'static str> {
    let options = Options {
        legacy: false,
        tiles: true,
        frame: usize::MAX,
        buffer: 64 * MIB,
        color: true,
    };
    let d = decode(bytes, &options, deadline, None)?;
    let mut basis = Basis::new("png");
    basis.set("width", d.width);
    basis.set("height", d.height);
    basis.set("color_type", d.color_type);
    basis.set("bit_depth", d.bit_depth);
    basis.set("interlaced", d.interlaced);
    let keyed = Keyed::new(key, b"png");
    basis
        .lists
        .insert("pixels", vec![keyed.digest(&[b"pixels", &d.pixels])]);
    basis
        .lists
        .insert("color", vec![keyed.digest(&[b"color", &d.color])]);
    if let Some(t) = d.tiles {
        let tile = Keyed::new(key, b"png-tile");
        let out = t.digests().iter().map(|h| tile.digest(&[h])).collect();
        basis.lists.insert("tiles", out);
    }
    Ok(basis)
}

pub(crate) fn compare(old: &Basis, new: &Basis) -> Map<String, Value> {
    let mut out = Map::new();
    let geometry = |b: &Basis| (b.value("width"), b.value("height"));
    let encoding = |b: &Basis| (b.value("color_type"), b.value("bit_depth"));
    if geometry(old) != geometry(new) {
        out.insert("size_changed".into(), json!(true));
    }
    if encoding(old) != encoding(new) || old.list("color") != new.list("color") {
        out.insert("color_changed".into(), json!(true));
    }
    let same = old.list("pixels") == new.list("pixels");
    out.insert("pixels_identical".into(), json!(same));
    let (a, b) = (old.list("tiles"), new.list("tiles"));
    if geometry(old) == geometry(new) && !a.is_empty() && a.len() == b.len() {
        let n = a.iter().zip(b).filter(|(x, y)| x != y).count();
        out.insert("tiles_changed".into(), json!(n));
        out.insert("tiles_total".into(), json!(a.len()));
    }
    out
}

/// Changed tile indices between two stored sets, for PSD and KRA local detail.
pub(crate) fn tile_changes(a: &TileSet, b: &TileSet) -> Option<Value> {
    let changed = tiles::changed(a, b)?;
    Some(json!({"tiles_changed":changed.len(),"tiles_total":a.count()}))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Encode an RGBA8 image with the given options. Test helper only.
    pub(crate) fn encode(
        width: u32,
        height: u32,
        pixels: &[u8],
        configure: impl FnOnce(&mut png::Encoder<&mut Vec<u8>>),
    ) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, width, height);
        e.set_color(ColorType::Rgba);
        e.set_depth(BitDepth::Eight);
        configure(&mut e);
        let mut w = e.write_header().unwrap();
        w.write_image_data(pixels).unwrap();
        w.finish().unwrap();
        out
    }

    fn diff(a: &[u8], b: &[u8]) -> Value {
        crate::local::compare_bytes("png", a, b).unwrap()["changes"].clone()
    }

    #[test]
    fn pixels_tiles_size_and_animation_are_separate_outcomes() {
        let (w, h) = (130, 70);
        let mut pixels = vec![200u8; (w * h * 4) as usize];
        let base = encode(w, h, &pixels, |_| {});
        // Recompression and a text chunk keep the decoded pixels.
        let other = encode(w, h, &pixels, |e| {
            e.set_compression(png::Compression::Fastest);
            e.add_text_chunk("Comment".into(), "PRIVATE".into())
                .unwrap();
        });
        assert_ne!(base, other);
        let c = diff(&base, &other);
        assert_eq!(
            (c["pixels_identical"].as_bool(), c["tiles_changed"].as_u64()),
            (Some(true), Some(0))
        );
        assert_eq!(c["tiles_total"], 6);
        assert!(c.get("color_changed").is_none());
        // One pixel changes one tile.
        pixels[(65 * w as usize + 129) * 4] = 1;
        let c = diff(&base, &encode(w, h, &pixels, |_| {}));
        assert_eq!(
            (c["pixels_identical"].as_bool(), c["tiles_changed"].as_u64()),
            (Some(false), Some(1))
        );
        // A larger canvas is a size change, never a tile count.
        let c = diff(
            &base,
            &encode(w + 1, h, &vec![200; ((w + 1) * h * 4) as usize], |_| {}),
        );
        assert_eq!(c["size_changed"], true);
        assert!(c.get("tiles_changed").is_none());
        // A colour profile tag alone.
        let tagged = encode(w, h, &vec![200u8; (w * h * 4) as usize], |e| {
            e.set_source_srgb(png::SrgbRenderingIntent::Perceptual)
        });
        let c = diff(&base, &tagged);
        assert_eq!(
            (
                c["color_changed"].as_bool(),
                c["pixels_identical"].as_bool()
            ),
            (Some(true), Some(true))
        );
        // Animated PNG is rejected as its own outcome.
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, 2, 2);
        e.set_color(ColorType::Rgba);
        e.set_animated(2, 0).unwrap();
        let mut writer = e.write_header().unwrap();
        writer.write_image_data(&[0; 16]).unwrap();
        writer.write_image_data(&[1; 16]).unwrap();
        writer.finish().unwrap();
        assert_eq!(
            crate::local::inspect_bytes("png", &out).unwrap_err(),
            "animated_png"
        );
        assert_eq!(
            crate::local::inspect_bytes("png", &base[..base.len() / 2]).unwrap_err(),
            "damaged"
        );
    }

    #[test]
    fn hidden_colour_and_palette_order_do_not_change_pixels() {
        let clear = encode(2, 1, &[9, 9, 9, 0, 1, 2, 3, 255], |_| {});
        let other = encode(2, 1, &[0, 0, 0, 0, 1, 2, 3, 255], |_| {});
        assert_eq!(diff(&clear, &other)["pixels_identical"], true);
        let indexed = |palette: Vec<u8>, data: &[u8]| {
            let mut out = Vec::new();
            let mut e = png::Encoder::new(&mut out, 2, 1);
            e.set_color(ColorType::Indexed);
            e.set_depth(BitDepth::Eight);
            e.set_palette(palette);
            let mut w = e.write_header().unwrap();
            w.write_image_data(data).unwrap();
            w.finish().unwrap();
            out
        };
        let a = indexed(vec![255, 0, 0, 0, 0, 255], &[0, 1]);
        let b = indexed(vec![0, 0, 255, 255, 0, 0], &[1, 0]);
        let c = diff(&a, &b);
        assert_eq!(c["pixels_identical"], true);
        let changed = indexed(vec![255, 0, 0, 0, 255, 0], &[0, 1]);
        assert_eq!(diff(&a, &changed)["pixels_identical"], false);
        // RGB and RGBA with the same opaque pixels are identical pixels but a colour change.
        let rgba = encode(2, 1, &[1, 2, 3, 255, 4, 5, 6, 255], |_| {});
        let rgb = encode(2, 1, &[1, 2, 3, 4, 5, 6], |e| e.set_color(ColorType::Rgb));
        let c = diff(&rgba, &rgb);
        assert_eq!(
            (
                c["pixels_identical"].as_bool(),
                c["color_changed"].as_bool()
            ),
            (Some(true), Some(true))
        );
    }
}
