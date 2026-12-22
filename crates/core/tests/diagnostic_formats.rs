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
