use hhh_core::{reader::details::inspect, scope::Scope};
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
fn premiere(id: u32, start: i64, duration: i64) -> Vec<u8> {
    let end = start + duration;
    format!(r#"<PremiereData><Project ObjectRef="1"/><Project ObjectID="1"><Sequence ObjectURef="example"/></Project><VideoClipTrack ObjectUID="track"><ClipItems><TrackItems><TrackItem ObjectRef="{id}"/></TrackItems></ClipItems></VideoClipTrack><VideoClipTrackItem ObjectID="{id}"><ClipTrackItem><TrackItem><Start>{start}</Start><End>{end}</End></TrackItem><SubClip ObjectRef="6"/></ClipTrackItem></VideoClipTrackItem><SubClip ObjectID="6"><Clip ObjectRef="7"/></SubClip><VideoClip ObjectID="7"><Clip><ClipID>11111111-1111-4111-8111-111111111111</ClipID><InPoint>0</InPoint><OutPoint>{duration}</OutPoint></Clip></VideoClip></PremiereData>"#).into_bytes()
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
fn clip(alpha: i64, visible: i64, name: &str) -> Vec<u8> {
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE Canvas(CanvasRootFolder INTEGER);INSERT INTO Canvas VALUES(2);CREATE TABLE Layer(MainId INTEGER, LayerUuid TEXT,LayerName TEXT,LayerOpacity INTEGER, LayerVisibility INTEGER,LayerComposite INTEGER,LayerOffsetX INTEGER, LayerOffsetY INTEGER,LayerFirstChildIndex INTEGER, LayerNextIndex INTEGER,LayerFolder INTEGER);INSERT INTO Layer VALUES(2,'10000000-0000-0000-0000-000000000000','root',256,1,0,0,0,3,0,1);").unwrap();
    db.execute(
        "INSERT INTO Layer VALUES (3,'2000000000-0000-0000-0000-0000000000',?1,?2,?3,0,0,0,0,0,0)",
        rusqlite::params![name, alpha, visible],
    )
    .unwrap();
    let bytes = db.serialize(rusqlite::MAIN_DB).unwrap();
    let mut out = b"CSFCHUNK".to_vec();
    for n in [112 + bytes.len() as u64, 24] {
        out.extend(n.to_be_bytes());
    }
    out.extend(b"CHNKHead");
    for n in [40u64, 256, 80, 16] {
        out.extend(n.to_be_bytes());
    }
    out.extend([0; 16]);
    out.extend(b"CHNKSQLi");
    out.extend((bytes.len() as u64).to_be_bytes());
    out.extend(bytes.iter());
    out.extend(b"CHNKFoot");
    out.extend([0; 8]);
    out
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
fn blend(x: f32, addr: u64) -> Vec<u8> {
    let mut dna = b"SDNANAME".to_vec();
    let names = [
        "*lib", "name[66]", "id", "loc[3]", "size[3]", "rotmode", "rot[3]",
    ];
    for (i, items) in [
        names.as_slice(),
        &["void", "char", "short", "float", "ID", "Object"],
    ]
    .iter()
    .enumerate()
    {
        if i > 0 {
            dna.extend(b"TYPE");
        }
        dna.extend((items.len() as u32).to_le_bytes());
        for name in *items {
            dna.extend(name.as_bytes());
            dna.push(0);
        }
        while dna.len() % 4 != 0 {
            dna.push(0);
        }
    }
    dna.extend(b"TLEN");
    for n in [0u16, 1, 2, 4, 74, 112] {
        dna.extend(n.to_le_bytes());
    }
    dna.extend(b"STRC");
    dna.extend(2u32.to_le_bytes());
    for n in [4u16, 2, 0, 0, 1, 1, 5, 5, 4, 2, 3, 3, 3, 4, 2, 5, 3, 6] {
        dna.extend(n.to_le_bytes());
    }
    let mut obj = vec![0u8; 112];
    obj[8..17].copy_from_slice(b"OBPRIVATE");
    obj[74..78].copy_from_slice(&x.to_le_bytes());
    obj[98] = 1;
    let mut bytes = b"BLENDER-v405".to_vec();
    for (code, sdna, body) in [
        (b"OB\0\0", 1u32, obj),
        (b"DNA1", 0, dna),
        (b"ENDB", 0, vec![]),
    ] {
        bytes.extend(code);
        bytes.extend((body.len() as u32).to_le_bytes());
        bytes.extend(addr.to_le_bytes());
        bytes.extend(sdna.to_le_bytes());
        bytes.extend(u32::from(!body.is_empty()).to_le_bytes());
        bytes.extend(body)
    }
    bytes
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

// Minimal AC1015 directory + one checksummed object-map entry. Corruption of
// either the table or object must suppress the drawing counts.
fn cad(code: u8) -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u16 {
        let mut c = 0xc0c1u16;
        for b in bytes {
            c ^= u16::from(*b);
            for _ in 0..8 {
                c = (c >> 1) ^ if c & 1 == 1 { 0xa001 } else { 0 }
            }
        }
        c
    }
    let mut b = vec![0u8; 180];
    b[..6].copy_from_slice(b"AC1015");
    b[21] = 6;
    for i in 0..6 {
        b[25 + i * 9] = i as u8;
    }
    for (i, (p, n)) in [(100, 4), (104, 4), (167, 13)].into_iter().enumerate() {
        b[26 + 9 * i] = p;
        b[30 + 9 * i] = n;
    }
    let h = crc(&b[..79]);
    b[79..81].copy_from_slice(&h.to_le_bytes());
    b[81..97].copy_from_slice(&[
        0x95, 0xa0, 0x4e, 0x28, 0x99, 0x82, 0x1a, 0xe5, 0x5e, 0x41, 0xe0, 0x5f, 0x9d, 0x3a, 0x4d, 0,
    ]);
    let mut bits = format!("01{code:08b}");
    for byte in 80u32.to_le_bytes() {
        bits += &format!("{byte:08b}");
    }
    bits += "0000000100000001";
    bits += &"0".repeat(80 - bits.len());
    b[130] = 10;
    for (i, v) in bits.bytes().enumerate() {
        b[132 + i / 8] |= (v - b'0') << (7 - i % 8);
    }
    let h = crc(&b[130..142]);
    b[142..144].copy_from_slice(&h.to_le_bytes());
    b[167..172].copy_from_slice(&[0, 5, 1, 130, 1]);
    let h = crc(&b[167..172]);
    b[172..174].copy_from_slice(&h.to_be_bytes());
    b[174..178].copy_from_slice(&[0, 2, 1, 208]);
    b.truncate(178);
    b[48] = 11;
    let h = crc(&b[..79]);
    b[79..81].copy_from_slice(&h.to_le_bytes());
    b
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

fn ai(page: &str) -> Vec<u8> {
    let mut data = String::from("%PDF-1.5\n");
    let mut table = "xref\n0 6\n0000000000 65535 f \n".to_owned();
    for (i, body) in [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        "<</Contents 4 0 R/Type/Page/Parent 2 0 R/Thumb 5 0 R>>".to_owned(),
        format!("<</Length {}>>stream\n{page}\nendstream", page.len()),
        "<</Length 12>>stream\n0 0 1 2 re f\nendstream".to_owned(),
    ]
    .iter()
    .enumerate()
    {
        table += &format!("{:010} 00000 n \n", data.len());
        data += &format!("{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let offset = data.len();
    format!("{data}{table}trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n{offset}\n%%EOF\n")
        .into_bytes()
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
