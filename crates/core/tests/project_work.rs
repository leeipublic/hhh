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

#[test]
fn illustrator_postscript_reads_only_declared_layer_paths() {
    let artwork = |name: &str, x: i32| {
        format!(
            "%!PS-Adobe-3.0\r%%EndComments\r1 2 m\r%%EndSetup\r%AI5_BeginLayer\r1 1 1 1 0 0 -1 0 0 0 Lb\r({name}) Ln\r0 0 m\r{x} 1 L\rS\rLB\r%AI5_EndLayer--\r%%PageTrailer\r%%Trailer\r%%EOF\r"
        )
    };
    let a = artwork("PRIVATE", 1);
    let b = artwork("changed", 2);
    let diff = compare("ai", a.as_bytes(), b.as_bytes());
    assert_eq!(diff["metrics"]["ai_layers"], 1, "{diff}");
    assert_eq!(diff["metrics"]["ai_subpaths"], 1);
    assert_eq!(diff["changes"]["ai_subpath_differences"], 1);
    assert_eq!(diff["changes"]["ai_layer_name_differences"], 1);
    for broken in [
        b.replace("%%EndSetup", ""),
        b.replace("%AI5_EndLayer--", ""),
        b.replace("0 0 m", "%%BeginBinary: 67"),
    ] {
        assert!(compare("ai", a.as_bytes(), broken.as_bytes())["metrics"]["ai_layers"].is_null());
    }
}

#[test]
fn clip_sibling_order_excludes_insertions() {
    let a = ordered_clip(&[3, 4, 5]);
    let moved = compare("clip", &a, &ordered_clip(&[5, 3, 4]));
    assert_eq!(moved["changes"]["layer_reorders"], 1, "{moved}");
    assert_eq!(moved["changes"]["parents_changed"], 0);
    assert_eq!(
        compare("clip", &a, &ordered_clip(&[6, 3, 4, 5]))["changes"]["layer_reorders"],
        0
    );
}

#[test]
fn premiere_tracks_compare_resolved_settings_with_stable_identity() {
    let timeline = |muted: bool, locked: bool| {
        String::from_utf8(premiere(8,0,254016000000)).unwrap().replace("<ClipItems>",&format!("<ClipTrack><Track><IsMuted>{muted}</IsMuted><IsLocked>{locked}</IsLocked></Track></ClipTrack><ClipItems>"))
    };
    let a = timeline(false, false);
    let b = timeline(true, true);
    let d = compare("prproj", a.as_bytes(), b.as_bytes());
    assert_eq!(d["metrics"]["timeline_video_tracks"], 1, "{d}");
    assert_eq!(d["changes"]["track_mutes"], 1);
    assert_eq!(d["changes"]["track_locks"], 1);
    assert_eq!(d["changes"]["enable_changes"], 0);
    // A dangling top-level track item is not proof the clip was deleted.
    let missing = a.replace("<TrackItem ObjectRef=\"8\"/>", "");
    assert!(
        compare("prproj", a.as_bytes(), missing.as_bytes())["changes"]["clips_removed"].is_null()
    );
    let replaced = b.replace("11111111-", "22222222-");
    let d = compare("prproj", a.as_bytes(), replaced.as_bytes());
    assert_eq!(d["changes"]["clips_added"], 1);
    assert_eq!(d["changes"]["clips_removed"], 1);
    assert!(
        compare(
            "prproj",
            a.as_bytes(),
            b.replace("ObjectUID=\"track\"", "").as_bytes()
        )["changes"]["track_mutes"]
            .is_null()
    );
}

#[test]
fn larger_premiere_xml_preserves_timeline_and_checks_total_inflated_size() {
    use std::io::Write;
    let p = premiere(8, 0, 254016000000);
    let compress = |mb: usize| {
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&p).unwrap();
        for _ in 0..mb {
            z.write_all(&vec![b' '; 1024 * 1024]).unwrap();
        }
        z.finish().unwrap()
    };
    assert_eq!(
        compare("prproj", &p, &compress(9))["metrics"]["timeline_video"],
        1
    );
    assert!(compare("prproj", &p, &compress(33))["metrics"]["timeline_video"].is_null());
}

#[test]
fn ai_editing_data_uses_active_page_links_and_complete_compression() {
    use std::io::Write;
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let art = b"%!PS-Adobe-3.0\n%%EndSetup\n%AI5_BeginLayer\n1 1 1 1 0 0 -1 0 0 0 Lb\n(PRIVATE) Ln\n1 2 m\n2 4 L\nS\nLB\n%AI5_EndLayer--\n%%PageTrailer\n%%Trailer\n%%EOF\n";
    z.write_all(art).unwrap();
    let data = [b"%AI12_CompressedData".as_slice(), &z.finish().unwrap()].concat();
    let doc = |data: &[u8], link: usize| {
        let mut b = b"%PDF-1.5\n".to_vec();
        let mut x = "xref\n0 8\n0000000000 65535 f \n".to_owned();
        let bodies = [
            b"<</Type/Catalog/Pages 2 0 R>>".to_vec(),
            b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec(),
            format!(
                "<</Contents 4 0 R/Type/Page/Parent 2 0 R/PieceInfo<</Illustrator {link} 0 R>>>>"
            )
            .into_bytes(),
            b"<</Length 3>>stream\nq Q\nendstream".to_vec(),
            b"<</Private 6 0 R>>".to_vec(),
            b"<</NumBlock 1/AIPrivateData1 7 0 R>>".to_vec(),
            [
                format!("<</Length {}>>stream\n", data.len()).as_bytes(),
                data,
                b"\nendstream",
            ]
            .concat(),
        ];
        for (i, v) in bodies.into_iter().enumerate() {
            x += &format!("{:010} 00000 n \n", b.len());
            b.extend(format!("{} 0 obj\n", i + 1).bytes());
            b.extend(v);
            b.extend(b"\nendobj\n");
        }
        b.extend(
            format!(
                "{x}trailer\n<</Size 8/Root 1 0 R>>\nstartxref\n{}\n%%EOF\n",
                b.len()
            )
            .bytes(),
        );
        b
    };
    let a = doc(&data, 5);
    assert_eq!(compare("ai", &a, &a)["metrics"]["ai_layers"], 1);
    let ai24 = [
        b"%AI24_ZStandard_Data".as_slice(),
        &zstd::encode_all(art.as_slice(), 1).unwrap(),
    ]
    .concat();
    assert_eq!(
        compare("ai", &a, &doc(&ai24, 5))["metrics"]["ai_subpaths"],
        1
    );
    for bad in [
        doc(&data, 4),
        doc(&data[..data.len() - 2], 5),
        doc(&ai24[..ai24.len() - 1], 5),
        doc(&[ai24.as_slice(), b"extra"].concat(), 5),
        doc(
            &[ai24.as_slice(), &zstd::encode_all(&[][..], 1).unwrap()].concat(),
            5,
        ),
    ] {
        let m = compare("ai", &a, &bad);
        assert!(m["metrics"]["ai_layers"].is_null());
        assert_eq!(m["metrics"]["painted_paths"], 0);
    }
}

#[test]
fn large_blend_preserves_later_blocks_without_retaining_unused_payloads() {
    use std::io::{Seek, SeekFrom, Write};
    let tmp = tempfile::tempdir().unwrap();
    let scope = Scope::new(&tmp.path().canonicalize().unwrap(), &[]).unwrap();
    let file = tmp.path().join("new.blend");
    let mut w = std::fs::File::create(&file).unwrap();
    w.write_all(b"BLENDER-v405TEST").unwrap();
    w.write_all(&(128u32 << 20).to_le_bytes()).unwrap();
    w.write_all(&[0; 16]).unwrap();
    w.seek(SeekFrom::Current(128 << 20)).unwrap();
    w.write_all(&blend(1., 8)[12..]).unwrap();
    drop(w);
    std::fs::write(tmp.path().join("old.blend"), blend(0., 7)).unwrap();
    let r = inspect(&scope, "new.blend".as_ref(), Some("old.blend".as_ref())).unwrap();
    assert_eq!(r["changes"]["objects_moved"], 1, "{r}");
}

#[test]
fn native_large_mesh_pairs_when_available() {
    let Some(dir) = std::env::var_os("HHH_QA_LARGE_SAMPLES") else {
        return;
    };
    let scope = Scope::new(std::path::Path::new(&dir), &[]).unwrap();
    for n in [88, 200, 1100, 1400, 2100] {
        for mode in ["r", "z"] {
            let old = format!("g{n}a{mode}.blend");
            let new = format!("g{n}b{mode}.blend");
            let r = inspect(&scope, new.as_ref(), Some(old.as_ref())).unwrap();
            let c = &r["changes"];
            assert_eq!(c["objects_moved"], 1, "{r}");
            assert_eq!(r["metrics"]["vertices"], (n + 1) * (n + 1), "{r}");
            if n <= 200 {
                assert_eq!(c["vertex_positions_changed"], 3, "{r}");
                assert!(c["vertex_groups_changed"].is_null());
            } else {
                assert_eq!(c["vertex_groups_changed"], 2, "{r}");
                assert_eq!(
                    c["vertex_group_size"],
                    match n {
                        1100 => 8,
                        1400 => 16,
                        _ => 32,
                    },
                    "{r}"
                );
                assert!(c["vertex_positions_changed"].is_null());
            }
        }
    }
}

#[test]
fn many_bounded_xml_events_can_exceed_old_project_limit() {
    use std::io::Write;
    let p = premiere(8, 0, 254016000000);
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let end = p.len() - b"</PremiereData>".len();
    gzip.write_all(&p[..end]).unwrap();
    let comment = format!("<!--{}-->", "x".repeat(1 << 20));
    for _ in 0..34 {
        gzip.write_all(comment.as_bytes()).unwrap();
    }
    gzip.write_all(&p[end..]).unwrap();
    let mut bytes = gzip.finish().unwrap();
    let d = compare("prproj", &p, &bytes);
    assert_eq!(d["metrics"]["timeline_video"], 1, "{d}");
    assert_eq!(d["changes"]["clips_moved"], 0);
    bytes.pop();
    assert!(compare("prproj", &p, &bytes)["metrics"]["timeline_video"].is_null());
}

#[test]
fn additional_large_containers_when_available() {
    let Some(dir) = std::env::var_os("HHH_QA_LARGE_SAMPLES") else {
        return;
    };
    let scope = Scope::new(std::path::Path::new(&dir), &[]).unwrap();
    for (ext, key) in [
        ("clip", "layer_reorders"),
        ("ai", "painted_paths"),
        ("prproj", "track_locks"),
        ("dwg", "radii_changed"),
    ] {
        let old = format!("qaa.{ext}");
        let new = format!("qab.{ext}");
        let r = inspect(&scope, new.as_ref(), Some(old.as_ref())).unwrap();
        assert_eq!(r["changes"][key], 1, "{r}");
    }
}

#[test]
fn skipped_pdf_image_keeps_xref_offsets_but_is_never_page_content() {
    let pdf = |target| {
        let mut data = String::from("%PDF-1.5\n");
        let mut index = String::from("xref\n0 6\n0000000000 65535 f \n");
        for (i, object) in [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
            format!("<</Contents {target} 0 R/Type/Page/Parent 2 0 R>>"),
            "<</Length 12/Subtype/Image>>stream\r\n0 0 1 2 re f\r\nendstream".to_owned(),
            "<</Length 12>>stream\n0 0 1 2 re f\nendstream".to_owned(),
        ]
        .into_iter()
        .enumerate()
        {
            index += &format!("{:010} 00000 n \n", data.len());
            data += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let x = data.len();
        format!("{data}{index}trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n")
            .into_bytes()
    };
    let ok = pdf(5);
    assert_eq!(compare("ai", &ok, &ok)["metrics"]["painted_paths"], 1);
    assert!(compare("ai", &ok, &pdf(4))["metrics"]["painted_paths"].is_null());
}

#[test]
fn photoshop_paths_without_ai_layers_require_balanced_markers() {
    let a = "%!PS-Adobe-2.0 EPSF-1.2\n%%EndSetup\n%Adobe_Photoshop_Path_Begin:<< /defaultFill false >>\n*u\n1 XR\n10 2 m\n0 1 2 3 4 5 C\nn\n*U\n%Adobe_Photoshop_Path_End\n%%PageTrailer\n%%EOF\n";
    let b = a.replace("10 2 m", "11 2 m");
    let d = compare("ai", a.as_bytes(), b.as_bytes());
    assert_eq!(d["metrics"]["ai_layers"], 0, "{d}");
    assert_eq!(d["metrics"]["ai_subpaths"], 1);
    assert_eq!(d["changes"]["ai_subpath_differences"], 1);
    let wrap = |source: &str| {
        source
            .replace(
                "%%EndSetup\n",
                "%%EndSetup\n%AI5_BeginLayer\n1 1 1 1 0 0 0 0 0 0 Lb\n(QA) Ln\n",
            )
            .replace("%%PageTrailer", "LB\n%AI5_EndLayer--\n%%PageTrailer")
    };
    let layered = wrap(&b);
    let d = compare("ai", wrap(a).as_bytes(), layered.as_bytes());
    assert_eq!(d["metrics"]["ai_layers"], 1, "{d}");
    assert_eq!(d["changes"]["ai_subpath_differences"], 1);
    let crossed = layered
        .replace("LB\n%AI5_EndLayer--\n", "")
        .replace("*U\n", "LB\n%AI5_EndLayer--\n*U\n");
    assert!(compare("ai", a.as_bytes(), crossed.as_bytes())["metrics"]["ai_subpaths"].is_null());
    for invalid in [
        b.replace("*U\n", ""),
        b.replace("%Adobe_Photoshop_Path_End", ""),
        b.replace("1 XR", "showpage"),
        b.replace("11 2 m", "NaN 2 m"),
        b.replace("11 2 m", "11 2 m\n%AI5_BeginLayer"),
    ] {
        assert!(
            compare("ai", a.as_bytes(), invalid.as_bytes())["metrics"]["ai_subpaths"].is_null()
        );
    }
}

#[test]
fn ai_paints_only_linked_form_instances_with_nested_stream_metadata() {
    let pdf = |page: &str, form: &str, params: &str| {
        let mut data = String::from("%PDF-1.7\n");
        let mut index = String::from("xref\n0 8\n0000000000 65535 f \n");
        for (i, object) in [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
            "<</Contents 4 0 R/Type/Page/Parent 2 0 R/Resources 5 0 R>>".to_owned(),
            format!("<</Length {}>>stream\n{page}\nendstream", page.len()),
            "<</XObject<</x0 7 0 R>>>>".to_owned(),
            format!("<</Length 3/Type/EmbeddedFile/Params<<{params}>>>>stream\nabc\nendstream"),
            format!("<</Length {}/Type/XObject/Subtype/Form/BBox[0 0 3 3]/Resources 5 0 R>>stream\n{form}\nendstream", form.len()),
        ].into_iter().enumerate() {
            index += &format!("{:010} 00000 n \n", data.len());
            data += &format!("{} 0 obj\n{object}\nendobj\n", i+1);
        }
        let x = data.len();
        format!("{data}{index}trailer\n<</Size 8/Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n")
            .into_bytes()
    };
    let form = "0 0 1 1 re f BT (PRIVATE) Tj ET";
    let params = "/Size 3/ModDate(D:20260101)/Length 99";
    let a = pdf("/x0 Do", form, params);
    let d = compare("ai", &a, &pdf("/x0 Do /x0 Do", form, params));
    assert_eq!(d["metrics"]["pdf_streams"], 3, "{d}");
    assert_eq!(d["metrics"]["painted_paths"], 2);
    assert_eq!(d["changes"]["text_runs"], 1);
    assert_eq!(
        compare("ai", &a, &pdf("q Q", form, params))["metrics"]["painted_paths"],
        0
    );
    for bad in [
        pdf("/x0 Do", "/x0 Do", params),
        pdf("/x0 Do", "q", params),
        pdf("/x0 Do", form, "/Date("),
        pdf("/x0 Do", form, "/Size 3/Size 3"),
        pdf("/missing Do", form, params),
        pdf(&"/x0 Do ".repeat(4097), "q Q", params),
    ] {
        assert!(compare("ai", &a, &bad)["metrics"]["painted_paths"].is_null());
    }
}

#[test]
fn ac1032_accepts_only_the_known_data_stream_tail() {
    use opendwg::{
        bits::BitReader,
        codec::crc16,
        container::{self, SectionName::Header},
        section::header,
    };
    let old = modern_dwg(1.);
    let mut doc = container::read(&modern_dwg(2.)).unwrap();
    let mut vars = header::decode(&doc.sections[&Header], doc.version, doc.codepage).unwrap();
    let u = &mut vars.unknown;
    u.unknown_bs1 = -1;
    u.unknown_bs2 = -1;
    u.unknown_bs3 = -1;
    u.unknown_bs4 = -1;
    u.unknown_bl11 = Some(0);
    u.unknown_bl12 = Some(0);
    u.unknown_b3 = Some(false);
    // Move the encoded tail ahead of the strings, preserving the handles
    // and terminal byte padding. Recompute the checksum for both variants.
    let mut h = header::encode_r2018(&vars).unwrap();
    let pad = header::decode_with_diagnostics(&h, doc.version, doc.codepage)
        .unwrap()
        .unread
        .trailing as usize;
    let end = h.len() - 18;
    let mut r = BitReader::new(&h[24..end]);
    let split = r.read_rl().unwrap();
    r.seek_bit((split - 17) as u64).unwrap();
    let at = split as usize - 17 - r.read_rs().unwrap() as usize;
    let mut bits: Vec<_> = (0..(end - 24) * 8)
        .map(|i| (h[24 + i / 8] >> (7 - i % 8)) & 1)
        .collect();
    let n = bits.len() - pad;
    bits[at..n].rotate_right(77);
    for (dst, b) in h[24..end].iter_mut().zip(bits.as_chunks::<8>().0) {
        *dst = b.iter().fold(0u8, |v, bit| v << 1 | bit);
    }
    h[24..28].copy_from_slice(&(split + 77).to_le_bytes());
    let mut save = |h: &mut [u8]| {
        let checksum = crc16(0xc0c1, &h[16..end]);
        h[end..end + 2].copy_from_slice(&checksum.to_le_bytes());
        doc.sections.insert(Header, h.to_vec());
        container::write_r2018(&doc).unwrap()
    };
    let good = save(&mut h);
    let d = compare("dwg", &old, &good);
    assert_eq!(d["changes"]["radii_changed"], 1, "{d}");
    assert_eq!(d["metrics"]["cad_circles"], 1);
    // A wrong tail value produces the same two warnings as the good case.
    h[24 + (at + 5) / 8] ^= 128 >> ((at + 5) % 8);
    let bad = save(&mut h);
    assert_eq!(
        opendwg::Drawing::from_bytes(&bad).unwrap().diagnostics(),
        opendwg::Drawing::from_bytes(&good).unwrap().diagnostics()
    );
    assert!(compare("dwg", &old, &bad)["metrics"]["cad_circles"].is_null());
}
