#[path = "support/work_samples.rs"]
mod samples;
use hhh_core::{reader::details::inspect, scope::Scope};
use samples::*;
use serde_json::Value;

fn compare(ext: &str, a: &[u8], b: &[u8]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let old = format!("old.{ext}");
    let new = format!("new.{ext}");
    std::fs::write(root.join(&old), a).unwrap();
    std::fs::write(root.join(&new), b).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let report = inspect(&scope, new.as_ref(), Some(old.as_ref())).unwrap();
    assert!(!report.to_string().contains("PRIVATE"));
    report
}
#[test]
fn timeline_moves_lengths_and_invalid_ranges() {
    let s = 254016000000;
    let old = premiere(8, 0, 2 * s);
    let moved = compare("prproj", &old, &premiere(9, s, 2 * s));
    assert_eq!(moved["changes"]["clips_moved"], 1, "{moved}");
    assert_eq!(moved["changes"]["clip_lengths_changed"], 0);
    assert_eq!(moved["metrics"]["sequence_elements"], 0);
    let broken = String::from_utf8(old.clone())
        .unwrap()
        .replace("ObjectRef=\"1\"", "ObjectRef=\"2\"");
    assert!(compare("prproj", &old, broken.as_bytes())["changes"]["clips_moved"].is_null());
    let r = compare("prproj", &old, &premiere(8, 0, s));
    assert_eq!(r["changes"]["clip_lengths_changed"], 1);
    assert_eq!(r["changes"]["video_duration_ms"], -1000);
    assert_eq!(r["changes"]["source_ranges_changed"], 1);
    assert!(compare("prproj", &old, &premiere(8, s, -s))["changes"]["clips_moved"].is_null());
}
#[test]
fn layer_identity_visibility_and_opacity() {
    let old = clip(256, 1, "PRIVATE");
    let r = compare("clip", &old, &clip(128, 2, "PRIVATE after"));
    assert_eq!(r["changes"]["opacity_changes"], 1, "{r}");
    assert_eq!(r["changes"]["visibility_changes"], 1);
    assert_eq!(r["changes"]["layers_renamed"], 1);
    assert_eq!(r["metrics"]["layers"], 1);
    assert_eq!(
        compare("clip", &old, &clip(256, 3, "PRIVATE"))["changes"]["visibility_changes"],
        0
    );
    assert!(compare("clip", &old, &clip(257, 1, "bad"))["changes"]["opacity_changes"].is_null());
}
#[test]
fn blender_uses_typed_fields_and_ignores_addresses() {
    let old = blend(0., 5);
    let d = compare("blend", &old, &blend(1., 8));
    assert_eq!(d["changes"]["objects_moved"], 1, "{d}");
    assert_eq!(
        compare("blend", &old, &blend(0., 8))["changes"]["objects_moved"],
        0
    );
    assert!(compare("blend", &old, &blend(f32::NAN, 8))["changes"]["objects_moved"].is_null());
}

#[test]
fn cad_counts_validated_records_only() {
    let a = cad(1);
    let mut b = cad(7);
    let r = compare("dwg", &a, &b);
    assert_eq!(r["changes"]["cad_texts"], -1, "{r}");
    assert_eq!(r["changes"]["cad_inserts"], 1);
    for i in [137, 171, 176] {
        b[i] ^= 1;
        assert!(compare("dwg", &a, &b)["metrics"]["cad_texts"].is_null());
        b[i] ^= 1;
    }
}

#[test]
fn ai_counts_only_painted_page_content() {
    let a = ai("q 0 0 9 9 re W n 1 0 0 rg 0 0 m 1 1 l S Q BT (PRIVATE 0 0 5 4 re f) Tj ET");
    let b = ai("q 0 1 0 rg 0 0 m 5 4 l S 0 0 m 1 2 3 4 5 6 c f Q BT (PRIVATE changed) Tj ET");
    let r = compare("ai", &a, &b);
    assert_eq!(r["metrics"]["painted_paths"], 2, "{r}");
    assert_eq!(r["changes"]["painted_paths"], 1);
    assert_eq!(r["changes"]["curve_segments"], 1);
    assert_eq!(r["changes"]["text_runs"], 0);
    assert_eq!(r["changes"]["text_runs_different"], 1);
    assert_eq!(r["changes"]["path_differences"], 2);
    assert_eq!(compare("ai", &a, &a)["changes"]["path_differences"], 0);
    for invalid in [
        "q 0 0 m f",
        "1 0 l S",
        "BT (bad) Tj",
        "0 0 m 2 c f",
        "BI ID 0 0 m f EI",
    ] {
        assert!(compare("ai", &a, &ai(invalid))["metrics"]["painted_paths"].is_null());
    }
}

#[test]
fn ac1032_preserves_geometry_and_rejects_broken_directory() {
    let old = modern_dwg(1.);
    assert_eq!(&old[..6], b"AC1032");
    let mut new = modern_dwg(3.);
    let d = compare("dwg", &old, &new);
    assert_eq!(d["metrics"]["cad_lines"], 1, "{d}");
    assert_eq!(d["metrics"]["cad_circles"], 1);
    assert_eq!(d["changes"]["radii_changed"], 1);
    assert_eq!(d["changes"]["centers_changed"], 0);
    assert_eq!(d["changes"]["endpoints_changed"], 0);
    new.truncate(210);
    assert!(compare("dwg", &old, &new)["metrics"]["cad_lines"].is_null());
}

#[test]
fn blend_compression_does_not_count_as_a_transform() {
    use std::io::Write;
    let old = blend(0., 9);
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&old).unwrap();
    let gzip = z.finish().unwrap();
    let same = compare("blend", &old, &gzip);
    assert_eq!(same["changes"]["objects_moved"], 0, "{same}");
    let mut compressed = compressed_blend(1.);
    let d = compare("blend", &gzip, &compressed);
    assert_eq!(d["changes"]["objects_moved"], 1, "{d}");
    compressed.pop();
    assert!(compare("blend", &old, &compressed)["metrics"]["object_blocks"].is_null());
    let a = zstd::encode_all(&old[..50], 1).unwrap();
    let b = zstd::encode_all(&old[50..], 1).unwrap();
    assert_eq!(
        compare("blend", &old, &[a, b].concat())["changes"]["objects_moved"],
        0
    );
}

#[test]
fn large_blend_headers_support_compressed_files_and_checked_sizes() {
    let mut d = b"BLENDER17-01v0503".to_vec();
    let old = blend(1., 5);
    let mut rest = &old[12..];
    while !rest.is_empty() {
        let n = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        d.extend(&rest[..4]);
        d.extend(&rest[16..20]);
        d.extend(&rest[8..16]);
        d.extend((n as u64).to_le_bytes());
        d.extend(&rest[20..24]);
        d.extend([0; 4]);
        d.extend(&rest[24..24 + n]);
        rest = &rest[24 + n..];
    }
    let new = zstd::encode_all(d.as_slice(), 1).unwrap();
    assert_eq!(
        compare("blend", &blend(0., 1), &new)["changes"]["objects_moved"],
        1
    );
    d[33..41].fill(255);
    assert!(compare("blend", &old, &d)["metrics"]["object_blocks"].is_null());
}
