use hhh_core::{reader::details::inspect, scope::Scope};
use serde_json::Value;
use std::{fs, path::Path};
fn pair(ext: &str, old: &[u8], new: &[u8]) -> Result<Value, &'static str> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (a, b) = (format!("old.{ext}"), format!("next.{ext}"));
    fs::write(root.join(&a), old).unwrap();
    fs::write(root.join(&b), new).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    assert!(hhh_core::registry::format(Path::new(&a)).is_none());
    let result = inspect(&scope, Path::new(&b), Some(Path::new(&a)))?;
    assert!(result["experimental"] == true);
    assert!(!result.to_string().contains("PRIVATE"));
    Ok(result)
}
fn cmc(order: &[i64]) -> Vec<u8> {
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
#[test]
fn page_order_comes_from_the_tree() {
    let a = cmc(&[2, 3, 4]);
    let b = cmc(&[4, 2, 3]);
    let report = pair("cmc", &a, &b).unwrap();
    assert_eq!(report["metrics"]["page_links"], 3);
    assert_eq!(report["changes"]["page_moves"], 1);
    assert_eq!(report["changes"]["page_links"], 0);
    let mut other = b.clone();
    for i in 0..other.len() - 7 {
        if &other[i..i + 7] == b"PRIVATE" {
            other[i] = b'X';
        }
    }
    assert!(
        pair("cmc", &a, &other).unwrap()["changes"]
            .get("page_moves")
            .is_none()
    );
    assert!(pair("cmc", &a, &cmc(&[2, 3, 2])).is_err());
    assert!(pair("cmc", &a, &a[..100]).is_err());
}

fn ase(frames: u16, cycle: bool) -> Vec<u8> {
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
#[test]
fn links_are_not_independent_cels() {
    let a = ase(6, false);
    let b = ase(8, false);
    for ext in ["ase", "aseprite"] {
        let r = pair(ext, &a, &b).unwrap();
        assert_eq!(r["changes"]["frames"], 2);
        assert_eq!(r["changes"]["image_cels"], 1);
        assert_eq!(r["changes"]["linked_cels"], 1);
        assert_eq!(r["metrics"]["playback_ms"], 800);
        assert!(pair(ext, &a, &ase(6, true)).is_err());
        assert!(pair(ext, &a, &b[..b.len() - 1]).is_err());
        assert!(pair(ext, &a, b"ASEF").is_err());
    }
}

fn package(entries: &[(&str, &[u8])]) -> Vec<u8> {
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
#[test]
fn hidden_pixels_do_not_change_the_merged_image() {
    let ora = |n: u8, path: &str| {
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
    };
    let a = ora(2, "data/layer.png");
    let b = ora(3, "data/layer.png");
    let r = pair("ora", &a, &b).unwrap();
    assert_eq!(r["changes"]["hidden_images_changed"], 1);
    assert_eq!(r["changes"]["composite_changed"], 0);
    assert!(pair("ora", &a, &ora(3, "../layer.png")).is_err());
}

#[test]
fn groups_move_once_and_zoom_is_ignored() {
    let sketch = |x: u8, zoom: u8| {
        let user = format!(r#"{{"zoom":{zoom}}}"#);
        let page = format!(
            r#"{{"_class":"page","do_objectID":"id","layers":[{{"_class":"group","do_objectID":"g","name":"PRIVATE","frame":{{"x":{x},"y":0,"width":4,"height":4}},"layers":[{{"_class":"rectangle","do_objectID":"r","frame":{{"x":0,"y":0,"width":4,"height":4}}}}]}}]}}"#
        );
        package(&[("meta.json",br#"{"version":136,"compatibilityVersion":99}"#),("user.json",user.as_bytes()),("document.json",br#"{"_class":"document","pages":[{"_class":"MSJSONFileReference","_ref":"pages/id"}]}"#),("pages/id.json",page.as_bytes())])
    };
    let a = sketch(0, 1);
    assert_eq!(
        pair("sketch", &a, &sketch(0, 2)).unwrap()["changes"]["objects_moved"],
        0
    );
    assert_eq!(
        pair("sketch", &a, &sketch(5, 1)).unwrap()["changes"]["objects_moved"],
        1
    );
    assert!(pair("sketch", &a, &a[..60]).is_err());
}

fn hwp(body: &str, flags: u32) -> Vec<u8> {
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
#[test]
fn binary_hwp_requires_an_ordinary_body() {
    let a = hwp("가", 0);
    let b = hwp("가나", 1);
    assert_eq!(pair("hwp", &a, &b).unwrap()["changes"]["characters"], 1);
    for flags in [2, 4, 8, 16] {
        assert!(pair("hwp", &a, &hwp("PRIVATE", flags)).is_err());
    }
    assert!(pair("hwp", &a, b"HWP Document File").is_err());
}

#[test]
fn static_godot_sources_do_not_resolve_paths() {
    let a = b"extends Node\nfunc PRIVATE():\n    return 1\n";
    let b = b"extends Node\nfunc PRIVATE():\n    return 2\nfunc second():\n    pass\n";
    let d = pair("gd", a, b).unwrap();
    assert_eq!(d["changes"]["function_bodies_changed"], 1);
    assert_eq!(d["changes"]["functions"], 1);
    assert!(pair("gd", a, b"func x():\n pass\nfunc x():\n pass").is_err());
    let a = r#"[gd_resource type="Resource" format=3]
[ext_resource type="Texture2D" path="res://PRIVATE.png" id="1"]
[resource]
width = 3
"#;
    let d = pair(
        "tres",
        a.as_bytes(),
        a.replace("width = 3", "width = 4").as_bytes(),
    )
    .unwrap();
    assert_eq!(d["changes"]["properties_changed"], 1);
    assert_eq!(d["metrics"]["resources"], 1);
}

#[test]
fn multiline_gd_declarations_and_bodies_are_compared_separately() {
    let a = r#"extends Node
static func PRIVATE(
        v: Vector2 = Vector2(1, 2), # not a close )
        label = "x#)",
) -> int:
    return max(
        2,
        3
)
"#;
    let changes =
        |next: &str| pair("gd", a.as_bytes(), next.as_bytes()).unwrap()["changes"].clone();
    let signature = changes(&a.replace("1, 2", "1, 3"));
    assert_eq!(signature["function_signatures_changed"], 1);
    assert_eq!(signature["function_bodies_changed"], 0);
    let body = changes(&a.replace("        3", "        4"));
    assert_eq!(body["function_signatures_changed"], 0);
    assert_eq!(body["function_bodies_changed"], 1);
    assert_eq!(
        changes(&a.replace("not a close", "comment"))["function_signatures_changed"],
        0
    );
    assert_eq!(
        changes(&a.replace("x#)", "x#]"))["function_signatures_changed"],
        1
    );
    for broken in [
        a.replace("1, 2)", "1, 2]"),
        a.replace("x#)\"", "x#)"),
        a.trim_end_matches(['\n', ')']).to_string(),
        a.replace("1, 2", &"(".repeat(130)),
    ] {
        assert!(pair("gd", a.as_bytes(), broken.as_bytes()).is_err());
    }
}
