//! Regression table for the local-only formats (.txt, .md, .png, .svg).
//! Synthetic inputs only. Results stay out of records and publications.
use hhh_core::local::{compare_bytes, inspect_bytes};
use serde_json::{Value, json};

fn changes(format: &str, a: &[u8], b: &[u8]) -> Value {
    compare_bytes(format, a, b).unwrap()["changes"].clone()
}

fn png(width: u32, height: u32, pixels: &[u8], fast: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, width, height);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    if fast {
        e.set_compression(png::Compression::Fastest);
    }
    let mut w = e.write_header().unwrap();
    w.write_image_data(pixels).unwrap();
    w.finish().unwrap();
    out
}

#[test]
fn same_bytes_same_size_and_moved_paragraph() {
    let text = "봄이 왔다.\n\n바람이 분다.\n\n끝.\n".as_bytes();
    let c = changes("txt", text, text);
    assert_eq!(
        (c["identical"].as_bool(), c["characters_added"].as_u64()),
        (Some(true), Some(0))
    );
    // Same length, different content: net zero but still an edit.
    let c = changes(
        "txt",
        text,
        "봄이 왔다.\n\n바람이 잔다.\n\n끝.\n".as_bytes(),
    );
    assert_eq!(
        (
            c["characters_added"].as_u64(),
            c["characters_removed"].as_u64()
        ),
        (Some(1), Some(1))
    );
    assert_eq!(c["paragraph_edits"], 1);
    let c = changes(
        "txt",
        text,
        "끝.\n\n봄이 왔다.\n\n바람이 분다.\n".as_bytes(),
    );
    assert_eq!(
        (
            c["paragraph_moves"].as_u64(),
            c["paragraphs_added"].as_u64()
        ),
        (Some(1), Some(0))
    );
    assert_eq!(c["edit_characters_added"], 0);
}

#[test]
fn repeated_dialogue_and_restored_text_are_not_paired() {
    let a = "가\n\n\"네.\"\n\n나\n\n\"네.\"\n\n다\n".as_bytes();
    let b = "가\n\n\"네.\"\n\n나\n\n다\n".as_bytes();
    assert_eq!(changes("txt", a, b)["paragraphs_undecided"], 1);
    // Restoring the same text is a change against the version in between only.
    let c = changes("txt", b, a);
    assert_eq!(c["paragraphs_undecided"], 1);
    assert_eq!(changes("txt", a, a)["identical"], true);
}

#[test]
fn text_inputs_that_are_not_utf8_text_are_explicit() {
    assert_eq!(
        inspect_bytes("txt", b"\x89PNG\r\n\x1a\n\0\0").unwrap_err(),
        "binary"
    );
    assert_eq!(
        inspect_bytes("md", &[0xb0, 0xa1, 0xb3, 0xaa]).unwrap_err(),
        "unsupported_encoding"
    );
    assert_eq!(
        inspect_bytes("txt", b"\xFE\xFF\0a").unwrap_err(),
        "unsupported_encoding"
    );
    let empty = inspect_bytes("txt", b"").unwrap();
    assert_eq!(empty["metrics"]["characters"], 0);
}

#[test]
fn markdown_heading_in_code_link_only_and_generated_readme() {
    let doc = b"# Guide\n\n```sh\n# install\n```\n\nSee [docs](https://a.invalid).\n";
    assert_eq!(inspect_bytes("md", doc).unwrap()["metrics"]["headings"], 1);
    let c = changes("md", doc, &doc.replace_bytes("a.invalid", "b.invalid"));
    assert_eq!(
        (
            c["formatting_only"].as_bool(),
            c["link_targets_changed"].as_u64()
        ),
        (Some(true), Some(1))
    );
    // A regenerated README with a new date line is an ordinary body edit.
    let a = b"# Tool\n\nGenerated 2026-01-01\n\n## Use\n\nrun it\n";
    let c = changes("md", a, &a.replace_bytes("01-01", "01-02"));
    assert_eq!(
        (c["sections_edited"].as_u64(), c["sections_moved"].as_u64()),
        (Some(1), Some(0))
    );
}

#[test]
fn composite_one_pixel_recompression_and_canvas() {
    let (w, h) = (256, 256);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        p.copy_from_slice(&[(i % 251) as u8, 7, 9, 255]);
    }
    let base = png(w, h, &pixels, false);
    let c = changes("png", &base, &png(w, h, &pixels, true));
    assert_eq!(
        (c["pixels_identical"].as_bool(), c["tiles_changed"].as_u64()),
        (Some(true), Some(0))
    );
    let mut one = pixels.clone();
    one[4 * (200 * w as usize + 3)] ^= 1;
    let c = changes("png", &base, &png(w, h, &one, false));
    assert_eq!(
        (c["tiles_changed"].as_u64(), c["tiles_total"].as_u64()),
        (Some(1), Some(16))
    );
    let c = changes(
        "png",
        &base,
        &png(w, h + 64, &vec![0; (w * (h + 64) * 4) as usize], false),
    );
    assert_eq!(c["size_changed"], true);
    assert!(c.get("tiles_changed").is_none());
}

#[test]
fn hostile_inputs_fail_alone_and_quickly() {
    let started = std::time::Instant::now();
    // A tiny header claiming a huge canvas.
    let mut huge = png(1, 1, &[0; 4], false);
    huge[16..24].copy_from_slice(&[0, 1, 0x86, 0xa0, 0, 1, 0x86, 0xa0]);
    assert!(inspect_bytes("png", &huge).is_err());
    // A ZIP archive (as in .kra) renamed to .png, and a damaged ZIP.
    let mut zip = b"PK\x03\x04".to_vec();
    zip.extend([0; 64]);
    assert_eq!(inspect_bytes("png", &zip).unwrap_err(), "damaged");
    assert_eq!(inspect_bytes("svg", &zip).unwrap_err(), "damaged");
    // External XML and scripts are never resolved.
    for svg in [
        "<?xml version=\"1.0\"?><!DOCTYPE svg SYSTEM \"http://example.invalid/svg.dtd\"><svg/>",
        "<svg><script href=\"http://example.invalid/x.js\"/></svg>",
        "<svg><foreignObject><iframe src=\"http://example.invalid\"/></foreignObject></svg>",
        "<svg><text>&ext;</text></svg>",
    ] {
        assert!(inspect_bytes("svg", svg.as_bytes()).is_err(), "{svg}");
    }
    // Attribute names are valid XML in any script; the handler check must
    // not slice them at a byte index.
    for svg in ["<svg 가나=\"1\"/>", "<svg a가=\"1\"/>", "<svg é=\"1\"/>"] {
        assert_eq!(
            inspect_bytes("svg", svg.as_bytes()).unwrap()["metrics"]["svg"],
            1,
            "{svg}"
        );
    }
    assert_eq!(
        inspect_bytes("svg", "<svg ON가=\"x()\"/>".as_bytes()).unwrap_err(),
        "script"
    );
    // A failure does not affect the next file.
    assert_eq!(
        inspect_bytes("svg", b"<svg><rect/></svg>").unwrap()["metrics"]["rect"],
        1
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn local_formats_never_enter_records_or_publications() {
    use hhh_core::{contract::validate_record, project_record::project, registry};
    for name in ["a.txt", "a.md", "a.png", "a.svg"] {
        let path = std::path::Path::new(name);
        assert!(registry::format(path).is_none());
        assert!(registry::local_format(path).is_some());
        let format = &name[2..];
        let row = json!({"analyzer":{"id":format!("hhh.{format}"),"version":"1.0.0"},"schema_version":"1.0",
            "observed_at":"2026-12-14T02:00:00+07:00","observation":{"format":format,"source":"local_snapshot",
            "state":"changed","metrics":{"characters":1},"changes":{"paragraph_moves":1},"limits":["local_comparison"]}});
        assert!(project(&row, false, "").is_err());
        assert!(validate_record(row.to_string().as_bytes()).is_err());
    }
    assert_eq!(registry::supported_formats().len(), 13);
    // Only counts and flags leave the analyser: no text, digests or names.
    let out = compare_bytes(
        "md",
        b"# PRIVATE\n\nsecret words\n",
        b"# PRIVATE\n\nsecret word\n",
    )
    .unwrap();
    let s = out.to_string();
    assert!(!s.contains("PRIVATE") && !s.contains("secret"), "{s}");
}

trait Replace {
    fn replace_bytes(&self, a: &str, b: &str) -> Vec<u8>;
}
impl Replace for [u8] {
    fn replace_bytes(&self, a: &str, b: &str) -> Vec<u8> {
        String::from_utf8(self.to_vec())
            .unwrap()
            .replace(a, b)
            .into_bytes()
    }
}

/// Peak resident memory of this process so far, in bytes.
#[cfg(target_os = "macos")]
fn peak() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage fills the provided struct.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    // macOS reports bytes.
    unsafe { usage.assume_init() }.ru_maxrss as u64
}

/// Run alone in release mode, one test per process: `cargo test --release
/// -p hhh-core --test local_formats -- --ignored --nocapture measure_<name>`.
/// The peak is taken after the first run: macOS keeps freed pages resident
/// until reclaimed, so later runs only show allocator retention.
#[cfg(target_os = "macos")]
fn measure(name: &str, format: &str, a: &[u8], b: &[u8]) {
    let before = peak();
    let mut first = 0;
    let (mut one, mut both) = (vec![], vec![]);
    for i in 0..21 {
        let t = std::time::Instant::now();
        inspect_bytes(format, b).unwrap();
        one.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = std::time::Instant::now();
        compare_bytes(format, a, b).unwrap();
        both.push(t.elapsed().as_secs_f64() * 1000.0);
        if i == 0 {
            first = peak() - before;
        }
    }
    let p = |times: &mut Vec<f64>, q: f64| {
        times.sort_by(f64::total_cmp);
        times[((times.len() - 1) as f64 * q).round() as usize]
    };
    println!(
        "{name} ({:.2}+{:.2} MiB in): one analysis p50={:.1} ms p95={:.1} ms; two analyses + compare p50={:.1} ms p95={:.1} ms (n=21); peak RSS +{:.1} MiB",
        a.len() as f64 / 1048576.0,
        b.len() as f64 / 1048576.0,
        p(&mut one, 0.5),
        p(&mut one, 0.95),
        p(&mut both, 0.5),
        p(&mut both, 0.95),
        first as f64 / 1048576.0,
    );
}

/// A drawing-like 4096x4096 RGBA image, encoded row by row.
#[cfg(target_os = "macos")]
fn drawing(mark: bool) -> Vec<u8> {
    let (w, h) = (4096u32, 4096u32);
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgba);
    let mut writer = e.write_header().unwrap();
    let mut stream = writer.stream_writer().unwrap();
    let mut row = vec![0u8; w as usize * 4];
    for y in 0..h {
        for x in 0..w {
            let stroke = (x + y / 3) % 97 < 3 || (x * 7 + y) % 211 < 2;
            let v = if stroke { 20 } else { 230 - (y / 64) as u8 };
            row[x as usize * 4..][..4].copy_from_slice(&[v, v, (x / 32) as u8, 255]);
        }
        if mark && y == 1000 {
            row[4000] ^= 1;
        }
        std::io::Write::write_all(&mut stream, &row).unwrap();
    }
    stream.finish().unwrap();
    writer.finish().unwrap();
    out
}

#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn measure_png_4096() {
    let (a, b) = (drawing(false), drawing(true));
    assert!(a.len() < 8 << 20, "{}", a.len());
    measure("png 4096x4096", "png", &a, &b);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore]
fn measure_markdown_1mb() {
    let mut doc = String::new();
    let mut n = 0;
    while doc.len() < 1 << 20 {
        n += 1;
        if n % 20 == 0 {
            doc.push_str(&format!("## 장 {n}\n\n"));
        }
        doc.push_str(&format!(
            "문단 {n}: 바람이 불고 *비가* 내렸다. The rain kept falling on day {n}.\n\n"
        ));
    }
    let edited = doc
        .replacen("문단 500:", "문단 오백:", 1)
        .replacen("## 장 40\n\n", "", 1)
        + "## 장 40\n\n";
    measure("markdown 1 MiB", "md", doc.as_bytes(), edited.as_bytes());
}
