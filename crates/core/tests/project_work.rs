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
