use std::fs;

pub(super) fn cmc(order: &[i64]) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("book");
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE Project(ProjectRootCanvasNode INTEGER);INSERT INTO Project VALUES(1);CREATE TABLE CanvasNode(MainId INTEGER,Type INTEGER,NextIndex INTEGER,FirstChildIndex INTEGER,SelectedIndex INTEGER,LinkPath TEXT);").unwrap();
    db.execute("INSERT INTO CanvasNode VALUES(1,0,0,?,0,NULL)", [order[0]])
        .unwrap();
    for (i, &id) in order.iter().enumerate() {
        db.execute(
            "INSERT INTO CanvasNode VALUES(?,2,?,0,0,?)",
            rusqlite::params![
                id,
                order.get(i + 1).unwrap_or(&0),
                format!(".:PRIVATE{id}.clip")
            ],
        )
        .unwrap();
    }
    drop(db);
    fs::read(file).unwrap()
}
pub(super) fn ase(frames: u16, cycle: bool) -> Vec<u8> {
    let mut file = vec![0; 128];
    file[4..6].copy_from_slice(&0xa5e0u16.to_le_bytes());
    file[6..8].copy_from_slice(&frames.to_le_bytes());
    file[8..14].copy_from_slice(&[1, 0, 1, 0, 32, 0]);
    for i in 0..frames {
        let mut frame = vec![0; 16];
        frame[4..6].copy_from_slice(&0xf1fau16.to_le_bytes());
        frame[6] = if i == 0 { 2 } else { 1 };
        frame[8] = 100;
        if i == 0 {
            frame.extend(24u32.to_le_bytes());
            frame.extend(0x2004u16.to_le_bytes());
            frame.extend([0; 18]);
        }
        let mut cel = vec![0; 16];
        if i % 2 == 0 {
            cel.extend([1, 0, 1, 0, 1, 2, 3, 255]);
        } else {
            cel[7] = 1;
            cel.extend((if cycle { i } else { i - 1 }).to_le_bytes());
        }
        frame.extend(((cel.len() + 6) as u32).to_le_bytes());
        frame.extend(0x2005u16.to_le_bytes());
        frame.extend(cel);
        let size = frame.len() as u32;
        frame[..4].copy_from_slice(&size.to_le_bytes());
        file.extend(frame);
    }
    let size = file.len() as u32;
    file[..4].copy_from_slice(&size.to_le_bytes());
    file
}
pub(super) fn package(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (key, value) in entries {
        out.start_file(
            *key,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        out.write_all(value).unwrap();
    }
    out.finish().unwrap().into_inner()
}
pub(super) fn hwp(body: &str, flags: u32) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    let mut header = [0u8; 256];
    header[..17].copy_from_slice(b"HWP Document File");
    header[35] = 5;
    header[36..40].copy_from_slice(&flags.to_le_bytes());
    file.create_stream("/FileHeader")
        .unwrap()
        .write_all(&header)
        .unwrap();
    file.create_storage("/BodyText").unwrap();
    let text: Vec<u8> = body
        .encode_utf16()
        .chain([13])
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut data = (66u32 | (22 << 20)).to_le_bytes().to_vec();
    data.extend(((text.len() / 2) as u32).to_le_bytes());
    data.extend([0; 18]);
    data.extend((67u32 | (1 << 10) | ((text.len() as u32) << 20)).to_le_bytes());
    data.extend(text);
    if flags & 1 != 0 {
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
        enc.write_all(&data).unwrap();
        data = enc.finish().unwrap();
    }
    file.create_stream("/BodyText/Section0")
        .unwrap()
        .write_all(&data)
        .unwrap();
    file.into_inner().into_inner()
}
pub(super) fn ora(n: u8, path: &str) -> Vec<u8> {
    let pixel = |v: u8| {
        let mut bytes = Vec::new();
        let mut e = png::Encoder::new(&mut bytes, 1, 1);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header()
            .unwrap()
            .write_image_data(&[v, 0, 0, 255])
            .unwrap();
        bytes
    };
    let xml = format!(
        r#"<image w="1" h="1"><stack><layer name="PRIVATE" visibility="hidden" src="{path}"/></stack></image>"#
    );
    package(&[
        ("mimetype", b"image/openraster"),
        ("stack.xml", xml.as_bytes()),
        ("data/layer.png", &pixel(n)),
        ("mergedimage.png", &pixel(0)),
    ])
}
pub(super) fn sketch(x: u8, zoom: u8) -> Vec<u8> {
    sketch_version(x, zoom, 136)
}
pub(super) fn sketch_version(x: u8, zoom: u8, version: u16) -> Vec<u8> {
    let meta = format!(r#"{{"version":{version},"compatibilityVersion":99}}"#);
    let user = format!(r#"{{"zoom":{zoom}}}"#);
    let page = format!(
        r#"{{"_class":"page","do_objectID":"id","layers":[{{"_class":"group","do_objectID":"g","name":"PRIVATE","frame":{{"x":{x},"y":0,"width":4,"height":4}},"layers":[{{"_class":"rectangle","do_objectID":"r","frame":{{"x":0,"y":0,"width":4,"height":4}}}}]}}]}}"#
    );
    package(&[("meta.json",meta.as_bytes()),("user.json",user.as_bytes()),("document.json",br#"{"_class":"document","pages":[{"_class":"MSJSONFileReference","_ref":"pages/id"}]}"#),("pages/id.json",page.as_bytes())])
}
#[cfg(any(windows, target_os = "macos"))]
pub(super) fn automatic() {
    use hhh_core::scope::Scope;
    use serde_json::Value;

    use hhh_core::{
        store::catalog::{self, Query},
        watch::Tracker,
    };
    use std::time::{Duration, Instant};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("project");
    fs::create_dir_all(root.join("addons")).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let db = temp.path().join("record.sqlite");
    let key = [87; 32];
    let query = |q| {
        catalog::report(
            &db,
            &scope,
            key,
            serde_json::from_value::<Query>(q).unwrap(),
        )
        .unwrap()
    };
    let cases = [
        ("cmc", cmc(&[2, 3, 4]), cmc(&[4, 2, 3]), "page_moves"),
        ("ase", ase(6, false), ase(8, false), "image_cels"),
        ("aseprite", ase(6, false), ase(8, false), "linked_cels"),
        (
            "ora",
            ora(2, "data/layer.png"),
            ora(3, "data/layer.png"),
            "hidden_images_changed",
        ),
        ("sketch", sketch(0, 1), sketch(3, 1), "objects_moved"),
        ("hwp", hwp("PRIVATE", 0), hwp("PRIVATE!", 0), "characters"),
        (
            "gd",
            b"func good():\n pass\n".to_vec(),
            b"func good():\n return 1\n".to_vec(),
            "function_bodies_changed",
        ),
        (
            "tres",
            b"[gd_resource type=\"Resource\" format=3]\n[resource]\nx = 3\n".to_vec(),
            b"[gd_resource type=\"Resource\" format=3]\n[resource]\nx = 4\n".to_vec(),
            "properties_changed",
        ),
    ];
    let formats: Vec<_> = cases.iter().map(|c| c.0).collect();
    let cfg = query(
        serde_json::json!({"policy":{"enabled":true,"skip":true},"local":{"formats":formats}}),
    );
    for f in &formats {
        assert!(
            cfg["local"]["formats"]
                .as_array()
                .unwrap()
                .contains(&Value::from(*f)),
            "{f}"
        );
    }
    for (ext, old, _, _) in &cases {
        fs::write(root.join(format!("work.{ext}")), old).unwrap();
    }
    fs::write(root.join("addons/sub.gd"), b"func a():\n pass\n").unwrap();
    catalog::survey(&scope, &db, key, |_| false).unwrap();
    let start = || {
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(key)
        })
        .unwrap()
    };
    let mut tracker = start();
    // A prior survey cannot certify this watcher's inventory generation.
    // Use the desktop's baseline gate before starting the timed live edits.
    tracker.prepare_recording().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tracker.prepared() && Instant::now() < deadline {
        tracker.tick(Duration::from_millis(10)).unwrap();
        assert!(tracker.issues().is_empty(), "{:?}", tracker.issues());
    }
    assert!(tracker.prepared(), "{:?}", tracker.inventory());
    tracker.activate_recording().unwrap();
    tracker.bind_session("test").unwrap();
    let pump = |t: &mut Tracker, ms| {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            t.tick(Duration::from_millis(10)).unwrap();
        }
    };
    for (ext, _, new, _) in &cases {
        fs::write(root.join(format!("work.{ext}")), new).unwrap();
    }
    fs::write(root.join("addons/sub.gd"), b"func a():\n return 1\n").unwrap();
    pump(&mut tracker, 3000);
    assert!(tracker.rows().unwrap().is_empty());
    drop(tracker);
    let data = query(serde_json::json!({}));
    let rows = data["rows"].as_array().unwrap();
    assert!(!data.to_string().contains("PRIVATE"));
    for (ext, _, _, metric) in &cases {
        let matches: Vec<_> = rows
            .iter()
            .filter(|r| r["path"] == format!("work.{ext}"))
            .collect();
        assert_eq!(matches.len(), 1, "{data}");
        assert_eq!(
            matches[0]["local"]["changes"][metric], 1,
            "{ext} {matches:?}"
        );
    }
    assert!(
        rows.iter()
            .all(|r| r["path"] != "addons/sub.gd" || r.get("local").is_none())
    );

    let off = query(serde_json::json!({"local":{"formats":["gd"]}}));
    assert_eq!(off["local"]["formats"], serde_json::json!(["gd"]));
    assert_eq!(off["rows"], data["rows"]);
    let erased = query(serde_json::json!({"eraseLocal":"ora"}));
    let rows = erased["rows"].as_array().unwrap();
    assert_eq!(rows.len(), data["rows"].as_array().unwrap().len());
    assert!(
        rows.iter()
            .any(|r| r["path"] == "work.ora" && r.get("local").is_none())
    );
    assert!(
        rows.iter()
            .any(|r| r["path"] == "work.gd" && r["local"]["state"] == "compared")
    );
    assert!(
        catalog::report(
            &db,
            &scope,
            key,
            serde_json::from_value(serde_json::json!({"eraseLocal":"gd"})).unwrap()
        )
        .is_err()
    );
}
