// Isolated child and real store. Nothing from an original project is required.
use super::{KEY, Scope, Tracker, fs};
use hhh_core::store::catalog;
use serde_json::json;

fn clip(n: usize) -> Vec<u8> {
    let file = tempfile::NamedTempFile::new().unwrap();
    let db = rusqlite::Connection::open(file.path()).unwrap();
    db.execute_batch("CREATE TABLE Canvas(MainId INTEGER);INSERT INTO Canvas VALUES (1);CREATE TABLE Layer(MainId INTEGER, LayerName TEXT);").unwrap();
    for i in 0..n {
        db.execute("INSERT INTO Layer VALUES(?,'PRIVATE')", [i as i64])
            .unwrap();
    }
    drop(db);
    let sqlite = fs::read(file.path()).unwrap();
    let mut raw = b"CSFCHUNK".to_vec();
    for v in [(96 + 16 + sqlite.len()) as u64, 24] {
        raw.extend(v.to_be_bytes())
    }
    raw.extend(b"CHNKHead");
    for v in [40u64, 256, 80, 16] {
        raw.extend(v.to_be_bytes())
    }
    raw.extend([0; 16]);
    raw.extend(b"CHNKSQLi");
    raw.extend((sqlite.len() as u64).to_be_bytes());
    raw.extend(sqlite);
    raw.extend(b"CHNKFoot");
    raw.extend([0; 8]);
    raw
}
fn blend(n: u8) -> Vec<u8> {
    let mut bytes = b"BLENDER-v403".to_vec();
    for (code, data) in [
        (b"OB\0\0", [n; 8].as_slice()),
        (b"DNA1", b"SDNANAME"),
        (b"ENDB", b""),
    ] {
        bytes.extend(code);
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend([0; 12]);
        bytes.extend(u32::from(!data.is_empty()).to_le_bytes());
        bytes.extend(data)
    }
    bytes
}
fn dwg(n: u8) -> Vec<u8> {
    let mut bytes = vec![0u8; 128];
    bytes[..6].copy_from_slice(b"AC1015");
    bytes[21] = 6;
    for i in 0..6 {
        bytes[25 + 9 * i] = i as u8;
        if i < 3 {
            bytes[26 + 9 * i] = 100 + 8 * i as u8;
            bytes[30 + 9 * i] = 8;
        }
    }
    let mut crc = 0xc0c1u16;
    for b in &bytes[..79] {
        crc ^= u16::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xa001
            } else {
                crc >> 1
            };
        }
    }
    bytes[79..81].copy_from_slice(&crc.to_le_bytes());
    bytes[81..97].copy_from_slice(&[
        0x95, 0xa0, 0x4e, 0x28, 0x99, 0x82, 0x1a, 0xe5, 0x5e, 0x41, 0xe0, 0x5f, 0x9d, 0x3a, 0x4d,
        0x00,
    ]);
    bytes[105] = n;
    bytes
}
pub(super) fn run() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("selected");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history");
    let scope = Scope::new(&root, &[]).unwrap();
    let query = |q| catalog::report(&db, &scope, KEY, serde_json::from_value(q).unwrap()).unwrap();
    let rpp = |n| {
        format!("<REAPER_PROJECT 0.1\n<TRACK\n<ITEM\nIGUID {{00000000-0000-0000-0000-000000000001}}\nPOSITION {n}\nLENGTH 2\n>\n>\n>\n").into_bytes()
    };
    let ai = |n| {
        format!("%PDF-1.7\n1 0 obj\n<< /Length 3 >>\nstream\n{n} Q\nendstream\nendobj\n%%EOF\n")
            .into_bytes()
    };
    let pr = |n| {
        format!(
            "<PremiereData><Project Title=\"PRIVATE\"/>{}</PremiereData>",
            "<Sequence ObjectID=\"1\"/>".repeat(n)
        )
        .into_bytes()
    };
    let cases = [
        ("rpp", rpp(1), rpp(2), "items_moved"),
        ("blend", blend(1), blend(2), "block_data_changed"),
        ("dwg", dwg(1), dwg(2), "sections_changed"),
        ("clip", clip(1), clip(2), "layer_rows"),
        ("ai", ai(1), ai(2), "stream_data_changed"),
        ("prproj", pr(0), pr(1), "sequence_elements"),
    ];
    let start = || Tracker::with_key(&root, &db, &[], KEY).unwrap();
    let mut tracker = start();
    for (ext, old, _, _) in &cases {
        fs::write(root.join(format!("sample.{ext}")), old).unwrap();
    }
    tracker.reconcile().unwrap();
    assert!(
        tracker
            .rows()
            .unwrap()
            .iter()
            .all(|v| v.get("detail_v2").is_none())
    );
    drop(tracker);
    let formats: Vec<_> = cases.iter().map(|v| v.0).collect();
    let cfg = query(json!({"local":{"formats":formats}}));
    assert_eq!(cfg["policy"]["enabled"], false);
    assert_eq!(cfg["local"]["formats"].as_array().unwrap().len(), 6);
    for step in [1, 0] {
        let mut tracker = start();
        for (ext, b, a, _) in &cases {
            fs::write(
                root.join(format!("sample.{ext}")),
                if step == 1 { a } else { b },
            )
            .unwrap();
        }
        tracker.reconcile().unwrap();
        let rows = tracker.rows().unwrap();
        assert_eq!(rows.len(), 6 * if step == 1 { 2 } else { 3 });
        assert!(!serde_json::to_string(&rows).unwrap().contains("PRIVATE"));
        for (ext, _, _, metric) in &cases {
            let last = rows
                .iter()
                .rev()
                .find(|r| r["record"]["observation"]["format"] == *ext)
                .unwrap();
            let facts = &last["detail_v2"]["facts"];
            assert_eq!(facts["optional_baseline"], step, "{last}");
            if step == 0 {
                let delta = if matches!(*ext, "clip" | "prproj") {
                    -1
                } else {
                    1
                };
                assert_eq!(facts[format!("optional_{metric}")], delta, "{last}");
            }
            assert!(!last["record"].to_string().contains("optional_"));
        }
    }
    query(json!({"local":{"formats":["rpp"]}}));
    query(json!({"eraseLocal":"clip"}));
    let tracker = start();
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 18);
    for row in rows
        .iter()
        .filter(|r| r["record"]["observation"]["format"] == "clip")
    {
        assert!(!row.to_string().contains("optional_"));
    }
    assert!(
        rows.iter()
            .any(|r| r.to_string().contains("optional_items_moved"))
    );
}
