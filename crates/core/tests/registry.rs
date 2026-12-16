use hhh_core::{
    probe::{
        Probe::{self, Matched, Mismatch, Unconfirmed},
        probe,
    },
    registry::{format, supported_formats},
};
use std::{
    io::{Seek, Write},
    path::Path,
};
#[path = "../../../fixtures/formats/mod.rs"]
mod fixture;
use fixture::package;

fn version_only_count() -> usize {
    supported_formats()
        .iter()
        .filter(|rule| rule.version_only)
        .count()
}

#[test]
fn registry_09() {
    assert_eq!(version_only_count(), 6);
    let contract: serde_json::Value =
        serde_json::from_str(include_str!("../../../contracts/formats.json")).unwrap();
    let map = contract.as_object().unwrap();
    assert_eq!(map.len(), 13);
    assert_eq!(supported_formats().len(), map.len());
    for (name, measurements) in map {
        assert_eq!(
            format(Path::new(&format!("x.y.{}", name.to_uppercase()))),
            Some(name.as_str())
        );
        let rule = supported_formats()
            .iter()
            .find(|rule| rule.extension == name)
            .unwrap();
        assert_eq!(
            rule.version_only,
            measurements.as_object().unwrap().is_empty()
        );
    }
    for path in [
        "poster.psd.bak",
        "x.blend1",
        "take.rpp-bak",
        "archive.zip",
        "picture.png",
        ".docx",
        "draft.docx.",
        "draft.docx.exe",
        "file",
    ] {
        assert_eq!(format(Path::new(path)), None);
    }
}

fn detect(bytes: &[u8], name: &str) -> Probe {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(bytes).unwrap();
    let pos = file.stream_position().unwrap();
    let result = probe(&file, name);
    assert_eq!(file.stream_position().unwrap(), pos);
    result
}

#[test]
fn version_only_headers_reject_renamed_content_and_do_not_infer_internals() {
    for (name,bytes,expected) in [
      ("ai",b"%PDF-1.7\n".as_slice(),Unconfirmed),
      ("ai",b"%!PS-Adobe-3.0 EPSF-3.0\n",Unconfirmed),
      ("clip",b"CSFCHUNK\0\0\0\0",Unconfirmed),
      ("dwg",b"AC1032\0\0\0",Unconfirmed),
      ("blend",b"BLENDER-v405EXTERNAL_IMAGE",Unconfirmed),
      ("blend",b"\x28\xb5\x2f\xfd\x01\x02",Unconfirmed),
      ("prproj",b"<?xml version=\"1.0\"?><PremiereData><Path>EXTERNAL_MEDIA</Path>",Unconfirmed),
      ("prproj",b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03",Unconfirmed),
      ("rpp",b"<REAPER_PROJECT 0.1 \"7.0\"\nFILE \"EXTERNAL_AUDIO\"",Probe::Damaged),
      ("tscn",b"\xef\xbb\xbf[gd_scene format=3]\n",Matched),
      ("psd",b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x01\x00\x08\x00\x03",Matched),
    ]{
       assert_eq!(detect(bytes,name),expected,"{name}");
    }
    for rule in supported_formats() {
        for fake in [
            &b"\x89PNG\r\n\x1a\n"[..],
            b"",
            b"fake data",
            b"MZ\x90\x00",
            b"#!/bin/sh\n",
            b"GIF89a",
        ] {
            assert_eq!(detect(fake, rule.extension), Mismatch, "{}", rule.extension);
        }
    }
    for (name, bytes) in [
        ("dwg", b"AC10XX".as_slice()),
        ("tscn", b"[gd_scene_fake]\n"),
        ("rpp", b"<REAPER_PROJECT_OTHER"),
        ("prproj", b"<fake><PremiereData>"),
        ("blend", b"BLENDER"),
        ("psd", b"8BPS"),
        ("clip", b"%PDF-1.6"),
        ("ai", b"CSFCHUNK"),
    ] {
        assert_eq!(detect(bytes, name), Mismatch);
    }
}

#[test]
fn package_markers_are_exclusive_and_never_extracted() {
    for (name, member) in [
        ("docx", "word/document.xml"),
        ("xlsx", "xl/workbook.xml"),
        ("pptx", "ppt/presentation.xml"),
        ("kra", "maindoc.xml"),
        ("hwpx", "Contents/content.hpf"),
    ] {
        let mut file = package(&["[Content_Types].xml", member]);
        let pos = file.stream_position().unwrap();
        for rule in supported_formats() {
            let result = probe(&file, rule.extension);
            if rule.extension == name {
                assert_ne!(result, Mismatch)
            } else {
                assert_eq!(result, Mismatch)
            }
            assert_eq!(file.stream_position().unwrap(), pos);
        }
    }
    for entries in [
        &["word/document.xml", "xl/workbook.xml"][..],
        &["foo.txt"],
        &["../../word/document.xml"],
        &["maindoc.xml", "../media.bin"],
    ] {
        let file = package(entries);
        for name in ["docx", "kra", "xlsx"] {
            assert_eq!(probe(&file, name), Mismatch);
        }
    }
}

#[test]
fn malformed_headers_and_drive_paths_do_not_match() {
    let mut bad = vec![0u8; 26];
    bad[..6].copy_from_slice(b"8BPS\0\x01");
    assert_eq!(detect(&bad, "psd"), Mismatch);
    assert_eq!(detect(b"AC1032", "unsupported"), Mismatch);
    assert_eq!(
        probe(&package(&["maindoc.xml", "C:/outside.png"]), "kra"),
        Mismatch
    );
}

#[test]
fn desktop_reader_routes_match_all_published_formats() {
    use hhh_core::registry::{ChildReader::*, ReaderRoute::*, reader_route};
    let routes = [
        ("docx", DirectDocx),
        ("hwpx", DirectHwpx),
        ("tscn", Bounded(Tscn)),
        ("psd", Bounded(Psd)),
        ("kra", Bounded(Kra)),
        ("xlsx", Bounded(Xlsx)),
        ("pptx", Bounded(Pptx)),
        ("ai", VersionOnly),
        ("clip", VersionOnly),
        ("blend", VersionOnly),
        ("dwg", VersionOnly),
        ("prproj", VersionOnly),
        ("rpp", VersionOnly),
    ];
    assert_eq!(routes.len(), supported_formats().len());
    for (name, expected) in routes {
        assert_eq!(reader_route(name), Some(expected), "{name}");
    }
    assert_eq!(reader_route("not_registered"), None);
    assert_eq!(reader_route("xhhtest"), None);
    assert_eq!(format(Path::new("test.xhhtest")), None);
    let mut seen = std::collections::BTreeSet::new();
    for rule in supported_formats() {
        assert!(seen.insert(rule.extension), "duplicate reader");
        assert_eq!(rule.version_only, rule.route == VersionOnly);
        assert_eq!(
            format(Path::new(&format!("example.{}", rule.extension))),
            Some(rule.extension)
        );
    }
}
