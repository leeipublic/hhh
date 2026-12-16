//! Synthetic format headers for file watching tests only.
use super::fixture;
use std::{fs, path::Path};
pub fn write_set(root: &Path, v: &str) {
    fixture::write_docx(&root.join("book.docx"), v, "synthetic");
    for (name, header) in [
        ("drawing.aI", "%PDF-1.7\n"),
        ("frame.clip", "CSFCHUNK"),
        ("plan.dwg", "AC1032"),
        ("room.blend", "BLENDER-v405"),
        ("edit.prproj", "<?xml version=\"1.0\"?><PremiereData>"),
        ("song.rpp", "<REAPER_PROJECT 0.1 \"7.0\"\n"),
        ("scene.tscn", "[gd_scene format=3]\n"),
    ] {
        let end = if name == "song.rpp" { ">\n" } else { "" };
        fs::write(root.join(name), format!("{header}{v}\n{end}")).unwrap();
    }
    let mut header=b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03\x00\x00\x00\x01\x00\x00\x00\x01\x00\x08\x00\x03".to_vec();
    header.extend_from_slice(v.as_bytes());
    fs::write(root.join("art.psd"), header).unwrap();
    for (ext, entry) in [
        ("kra", "maindoc.xml"),
        ("xlsx", "xl/workbook.xml"),
        ("pptx", "ppt/presentation.xml"),
        ("hwpx", "Contents/content.hpf"),
    ] {
        fixture::write_parts(
            &root.join(format!("work.{ext}")),
            &[("[Content_Types].xml", fixture::TYPES), (entry, v)],
        );
    }
}
