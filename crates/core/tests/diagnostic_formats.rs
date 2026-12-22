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
