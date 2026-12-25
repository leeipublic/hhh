use hhh_core::kra::{Snapshot, read_kra};
use png::{BitDepth, ColorType, Compression, Encoder};
use std::io::{Seek, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE document-info PUBLIC '-//KDE//DTD document-info 1.1//EN' 'http://www.calligra.org/DTD/document-info-1.1.dtd'>
<document-info xmlns="http://www.calligra.org/DTD/document-info">
  <about><editing-time><![CDATA[7200]]></editing-time></about>
  <author><full-name>PRIVATE</full-name></author>
</document-info>"#;

fn archive(
    info: &str,
    picture: Option<&[u8]>,
    extra: Option<&str>,
) -> Result<Snapshot, &'static str> {
    let mut file = package(info, picture, extra);
    let start = file.stream_position().unwrap();
    let result = read_kra(&file);
    assert_eq!(file.stream_position().unwrap(), start);
    result
}

fn package(info: &str, picture: Option<&[u8]>, extra: Option<&str>) -> std::fs::File {
    let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
    let mut add = |path: &str, data: &[u8]| {
        zip.start_file(path, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    };
    add("mimetype", b"application/x-krita");
    add(
        "maindoc.xml",
        br#"<DOC xmlns="http://www.calligra.org/DTD/krita"><IMAGE name="PRIVATE"/></DOC>"#,
    );
    add("documentinfo.xml", info.as_bytes());
    if let Some(bytes) = picture {
        add("mergedimage.png", bytes)
    }
    if let Some(name) = extra {
        add(name, b"PRIVATE")
    }
    zip.finish().unwrap()
}

fn png(
    size: (u32, u32),
    kind: ColorType,
    depth: BitDepth,
    compression: Compression,
    data: &[u8],
) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut image = Encoder::new(&mut bytes, size.0, size.1);
    image.set_color(kind);
    image.set_depth(depth);
    image.set_compression(compression);
    image
        .write_header()
        .unwrap()
        .write_image_data(data)
        .unwrap();
    bytes
}

#[test]
fn art_10_krita_counts_are_per_snapshot_not_deltas() {
    let before = archive(XML, None, None).unwrap();
    assert_eq!(before.editor_seconds, Some(7200));
    assert_eq!(before.composite, None);
    for seconds in [10800, 100, 0] {
        let after = archive(
            &XML.replace("<![CDATA[7200]]>", &seconds.to_string()),
            None,
            None,
        )
        .unwrap();
        assert_eq!(after.editor_seconds, Some(seconds));
        assert!(!serde_json::to_string(&after).unwrap().contains("PRIVATE"));
    }
}

#[test]
fn art_10_krita_equal_pixels_survive_recompression_and_channel_expansion() {
    let digest = |bytes: &[u8]| archive(XML, Some(bytes), None).unwrap().composite.unwrap();
    let image = |compression| {
        png(
            (2, 1),
            ColorType::Rgb,
            BitDepth::Eight,
            compression,
            &[2, 3, 4, 1, 0, 9],
        )
    };
    let original = image(Compression::NoCompression);
    let other = image(Compression::High);
    assert_ne!(original, other);
    let hash = digest(&original);
    assert_eq!(hash, digest(&other));
    let rgba = |size, alpha| {
        png(
            size,
            ColorType::Rgba,
            BitDepth::Eight,
            Compression::Fast,
            &[2, 3, 4, 255, 1, 0, 9, alpha],
        )
    };
    assert_eq!(hash, digest(&rgba((2, 1), 255)));
    assert_ne!(hash, digest(&rgba((2, 1), 254)));
    assert_ne!(hash, digest(&rgba((1, 2), 255)));
    let gray = |low| {
        png(
            (1, 1),
            ColorType::Grayscale,
            BitDepth::Sixteen,
            Compression::Fast,
            &[0, low],
        )
    };
    assert_ne!(digest(&gray(1)), digest(&gray(2)));
}

#[test]
fn art_10_krita_partial_failures_leave_independent_evidence() {
    let mut bytes = png(
        (1, 1),
        ColorType::Grayscale,
        BitDepth::Eight,
        Compression::Fast,
        &[50],
    );
    for bad in [
        XML.replace("7200", "-1"),
        XML.replace("7200", "2147483648"),
        XML.replace("</about>", "<editing-time>1</editing-time></about>"),
        XML.replace("about", "author"),
        XML.replace("document-info\">", "unexpected\">"),
        XML.replace("<![CDATA[7200]]>", "&unknown;"),
        XML.replace("1.1.dtd'>", "1.1.dtd' [<!ENTITY custom '3'>]>"),
    ] {
        let parsed = archive(&bad, Some(&bytes), None).unwrap();
        assert_eq!(parsed.editor_seconds, None, "{bad}");
        assert!(parsed.composite.is_some());
    }
    bytes.truncate(bytes.len() - 10);
    let parsed = archive(XML, Some(&bytes), None).unwrap();
    assert_eq!(parsed.composite, None);
    assert_eq!(parsed.editor_seconds, Some(7200));
    assert!(archive(XML, None, Some("../mergedimage.png")).is_err());
}

#[test]
fn art_10_tracker_records_latest_editor_total_separately_from_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("approved");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("page.kra");
    let mut tracker =
        hhh_core::watch::Tracker::with_key(&root, &dir.path().join("db"), &[], [1; 32]).unwrap();
    for (i, (seconds, color, change)) in [
        (7200, Some(5), None),
        (10800, Some(5), Some(false)),
        (5, Some(1), Some(true)),
        (0, None, None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut zip = ZipWriter::new(std::fs::File::create(&file).unwrap());
        for (name, body) in [
            ("maindoc.xml", "<DOC/>".to_string()),
            (
                "documentinfo.xml",
                XML.replace("7200", &seconds.to_string()),
            ),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        if let Some(pixel) = color {
            let bytes = png(
                (1, 1),
                ColorType::Rgba,
                BitDepth::Eight,
                if i == 0 {
                    Compression::High
                } else {
                    Compression::NoCompression
                },
                &[pixel, 0, 0, 255],
            );
            zip.start_file("mergedimage.png", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&bytes).unwrap();
        }
        drop(zip.finish().unwrap());
        tracker.reconcile().unwrap();
        let rows = tracker.rows().unwrap();
        let record = &rows.iter().find(|r| r["id"] == i + 1).unwrap()["record"];
        let obs = &record["observation"];
        assert_eq!(obs["metrics"]["editor_seconds"], seconds);
        assert_eq!(obs["changes"]["composite_changed"].as_bool(), change);
        let public = hhh_core::project_record::project(record, false, "")
            .unwrap()
            .to_string();
        assert!(!public.contains("editor_seconds") && !public.contains("\"metrics\""));
        assert!(
            !public.contains("PRIVATE")
                && !public.contains("page.kra")
                && !public.contains("sha256")
        );
    }
}
#[test]
fn art_10_reject_foreign_or_broken_main_before_counting() {
    for (mime, body) in [
        ("application/x-krita", "x"),
        ("application/zip", "<DOC/>"),
        ("application/x-krita", "<DOC><x></DOC>"),
        (
            "application/x-krita",
            "<DOC xmlns='http://unrelated.invalid'/>",
        ),
    ] {
        let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
        for (name, bytes) in [
            ("maindoc.xml", body),
            ("mimetype", mime),
            ("documentinfo.xml", XML),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes.as_bytes()).unwrap()
        }
        assert!(read_kra(&zip.finish().unwrap()).is_err());
    }
}

#[path = "../src/reader/details/tiles.rs"]
mod tiles;

#[test]
fn cropped_edge_tiles_bound_visible_pixel_differences() {
    let mut pixels = vec![0u8; 65 * 65 * 4];
    let scan = |data: &[u8], profile| {
        let bytes = png(
            (65, 65),
            ColorType::Rgba,
            BitDepth::Eight,
            Compression::Fast,
            data,
        );
        let snapshot = archive(XML, Some(&bytes), None).unwrap();
        assert!(snapshot.composite.is_some());
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut decoded = vec![0; 65 * 65 * 4];
        reader.next_frame(&mut decoded).unwrap();
        tiles::tiles(65, 65, profile, decoded.chunks(260), || false).unwrap()
    };
    let a = scan(&pixels, 1);
    pixels[0] = 123;
    assert_eq!(tiles::upper_bound(&a, &scan(&pixels, 1)), Some((0, 4225)));
    *pixels.last_mut().unwrap() = 255;
    assert_eq!(tiles::upper_bound(&a, &scan(&pixels, 1)), Some((1, 4225)));
    pixels[3] = 255;
    assert_eq!(
        tiles::upper_bound(&a, &scan(&pixels, 1)),
        Some((4097, 4225))
    );
    assert_eq!(tiles::upper_bound(&a, &scan(&pixels, 2)), None);
    assert!(tiles::tiles(65, 65, 1, pixels.chunks(260), || true).is_none());
    assert!(tiles::tiles(usize::MAX, 65, 1, pixels.chunks(260), || false).is_none());
}

#[path = "support/tiles.rs"]
mod reference;

#[test]
fn kra_archive_recompression_hidden_colors_damage_and_geometry_are_distinct() {
    use hhh_core::{reader::details::inspect, scope::Scope};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let mut file = package(XML, Some(bytes), None);
        file.rewind().unwrap();
        std::io::copy(
            &mut file,
            &mut std::fs::File::create(root.join(name)).unwrap(),
        )
        .unwrap();
    };
    let encode = |size, compression, pixels: &[u8]| {
        png(size, ColorType::Rgba, BitDepth::Eight, compression, pixels)
    };
    let (w, h) = (67, 129);
    let size = (w as u32, h as u32);
    let before = [42, 5, 7, 0].repeat(w * h);
    let original = encode(size, Compression::NoCompression, &before);
    write("before.kra", &original);
    let compare = |data: &[u8]| {
        write("after.kra", data);
        let result = inspect(&scope, "after.kra".as_ref(), Some("before.kra".as_ref())).unwrap();
        assert!(!result.to_string().contains("PRIVATE"));
        assert_eq!(result["metrics"]["editor_seconds"], 7200);
        assert!(result["changes"].get("editor_seconds").is_none());
        result
    };
    for indices in [
        &[][..],
        &[0],
        &[w * h - 1],
        &[0, 64, 64 * w, 64 * w + 64, 128 * w, 128 * w + 64],
    ] {
        let mut after = before.clone();
        after[4] = 99; // hidden RGB only
        for &i in indices {
            after[4 * i + 3] = 1;
        }
        let (actual, area) = reference::oracle(w, h, &before, &after);
        assert_eq!(actual, indices.len());
        let compressed = encode(size, Compression::High, &after);
        assert_ne!(compressed, original);
        assert_eq!(
            compare(&compressed)["changes"]["changed_sample_area_upper_bound"],
            area
        );
    }
    let resized = encode((size.1, size.0), Compression::Fast, &before);
    for bad in [&original[..original.len() - 10], &resized] {
        assert!(
            compare(bad)["changes"]
                .get("changed_sample_area_upper_bound")
                .is_none()
        );
    }
}

#[test]
fn tile_reader_rejects_extra_short_over_budget_and_cancelled_bands() {
    let row = [0u8; 256];
    for n in [64, 66] {
        assert!(
            tiles::tiles(64, 65, 1, std::iter::repeat_n(row.as_slice(), n), || false).is_none()
        );
    }
    for (w, h, encoding) in [
        (64, 1, 0),
        (0, 1, 1),
        (1, 0, 1),
        (16385, 1, 1),
        (1, 16385, 1),
        (4096, 4097, 1),
    ] {
        let refuse =
            std::iter::from_fn(|| -> Option<&[u8]> { panic!("over-limit decoder polled") });
        assert!(tiles::tiles(w, h, encoding, refuse, || false).is_none());
    }
    for len in [0, 255, 257] {
        assert!(tiles::tiles(64, 1, 1, [vec![0; len].as_slice()], || false).is_none());
    }
    let consumed = std::cell::Cell::new(0);
    let rows =
        std::iter::repeat_n(row.as_slice(), 128).inspect(|_| consumed.set(consumed.get() + 1));
    assert!(tiles::tiles(64, 128, 1, rows, || consumed.get() == 64).is_none());
    assert_eq!(consumed.get(), 64);
}

#[test]
fn visibility_without_a_merged_image() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("selected");
    std::fs::create_dir(&root).unwrap();
    let mut t =
        hhh_core::watch::Tracker::with_key(&root, &tmp.path().join("history"), &[], [3; 32])
            .unwrap();
    for visible in [0, 1] {
        let mut zip = ZipWriter::new(std::fs::File::create(root.join("draft.kra")).unwrap());
        zip.start_file("mimetype", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"application/x-krita").unwrap();
        zip.start_file("maindoc.xml", SimpleFileOptions::default())
            .unwrap();
        write!(zip,r#"<DOC xmlns="http://www.calligra.org/DTD/krita"><IMAGE><layers><layer nodetype="paintlayer" name="Layer{visible}" uuid="{{4ce122ec-1392-423f-883c-779fa155876e}}" opacity="255" visible="{visible}"/></layers></IMAGE></DOC>"#).unwrap();
        zip.finish().unwrap();
        t.reconcile().unwrap();
    }
    let rows = t.rows().unwrap();
    assert_eq!(rows[1]["detail_v2"]["facts"]["visibility_changes"], 1);
    assert_eq!(rows[1]["detail_v2"]["facts"]["layers_renamed"], 1);
    assert!(!rows[1].to_string().contains("Layer1"));
}
