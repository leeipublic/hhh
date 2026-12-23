use hhh_core::{reader::details::inspect, scope::Scope};
use serde_json::Value;
fn scan(path: &str, data: &[u8]) -> Value {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    std::fs::write(root.join(path), data).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let report = inspect(&scope, path.as_ref(), None).unwrap();
    assert!(
        report["limits"]
            .as_array()
            .unwrap()
            .contains(&Value::from("format_unconfirmed"))
    );
    assert!(!report.to_string().contains("PRIVATE"));
    report
}
#[test]
fn blend_directory_requires_dna_and_complete_blocks() {
    let mut bytes = b"BLENDER-v403".to_vec();
    for (code, data) in [
        // Blender 4.5.3 writes unpadded raw data, including single bytes.
        (b"DATA", b"X".as_slice()),
        (b"OB\0\0", b"PRIVATE!".as_slice()),
        (b"DNA1", b"SDNANAME"),
        (b"ENDB", b""),
    ] {
        bytes.extend(code);
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend([0; 12]);
        bytes.extend(u32::from(!data.is_empty()).to_le_bytes());
        bytes.extend(data);
    }
    assert_eq!(scan("a.blend", &bytes)["metrics"]["object_blocks"], 1);
    bytes.pop();
    assert!(scan("a.blend", &bytes)["metrics"]["object_blocks"].is_null());
}
#[test]
fn dwg_invalid_directory_never_reports_entities() {
    let mut bytes = vec![0; 128];
    bytes[..6].copy_from_slice(b"AC1015");
    bytes[21] = 6;
    let report = scan("a.dwg", &bytes);
    assert!(report["metrics"].as_object().unwrap().is_empty());
    assert!(
        report["limits"]
            .as_array()
            .unwrap()
            .contains(&Value::from("directory_unavailable"))
    );
}

#[test]
fn creative_envelopes_keep_authorship_unconfirmed() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    let gzip = |src: &[u8]| {
        let mut z = GzEncoder::new(Vec::new(), Compression::fast());
        z.write_all(src).unwrap();
        z.finish().unwrap()
    };
    let check = |path: &str, data: &[u8], limit: &str| {
        let report = scan(path, data);
        assert!(
            report["limits"]
                .as_array()
                .unwrap()
                .contains(&Value::from(limit))
        );
        assert!(report["metrics"].as_object().unwrap().is_empty());
    };
    let mut bytes = gzip(b"<PremiereData><Project Title='PRIVATE'/></PremiereData>");
    check("a.prproj", &bytes, "project_xml_only");
    bytes.pop();
    check("a.prproj", &bytes, "container_unavailable");
    check("a.prproj", &gzip(b"<other/>"), "container_unavailable");
    check(
        "a.prproj",
        b"<PremiereData><Project/></PremiereData><other/>",
        "container_unavailable",
    );
    check("a.ai", b"%PDF-1.5\nPRIVATE\n%%EOF\n", "pdf_envelope_only");
    check("a.ai", b"%!PS-Adobe-3.0\nPRIVATE", "container_unavailable");
    check("a.clip", b"CSFCHUNKPRIVATE", "container_unavailable");
}
