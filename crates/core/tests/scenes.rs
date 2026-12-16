#[path = "../../../fixtures/scenes.rs"]
mod fixture;
use hhh_core::{store::Store, watch::Tracker};
use std::io::Cursor;

#[test]
fn offline_restart_and_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("art");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("db");
    let key = [77; 32];
    let mut tracker = Tracker::with_key(&root, &db, &[], key).unwrap();
    let mut store = Store::open(&db, &root, key).unwrap();
    assert!(!store.scenes().unwrap().enabled);
    let path = root.join("art.kra");
    let mut save = |v| fixture::save(&mut tracker, &path, v);
    save(0);
    assert!(store.scenes().unwrap().items.is_empty());
    store.set_capture(true).unwrap();
    save(1);
    save(2);
    save(3);
    drop(store);
    drop(tracker);
    assert!(Store::open(&db, &root, [11; 32]).is_err());
    let mut store = Store::open(&db, &root, key).unwrap();
    let scenes = store.scenes().unwrap().items;
    assert_eq!(scenes.len(), 3);
    store.verify_scenes().unwrap();
    let mut pictures = vec![];
    for (i, s) in scenes.iter().enumerate() {
        let png = store.picture(s.id).unwrap();
        assert!(!png.windows(9).any(|p| p == b"B-PRIVATE"));
        let mut reader = png::Decoder::new(Cursor::new(&png)).read_info().unwrap();
        let mut pixels = [0; 8];
        reader.next_frame(&mut pixels).unwrap();
        assert_eq!(pixels[0], i as u8 + 1);
        pictures.push(png);
    }
    if let Ok(dir) = std::env::var("HHH_SYNTHETIC_SCENE_TEST") {
        // Only synthetic data goes to the in-memory test bridge.
        assert_eq!(dir, "stdout");
        println!("SCENES={}", serde_json::to_string(&pictures).unwrap());
    }
    store.set_capture(false).unwrap();
    assert_eq!(store.scenes().unwrap().items.len(), 3);
    store.edit_scene(scenes[1].id, "delete").unwrap();
    assert!(store.picture(scenes[1].id).is_err());
    assert_eq!(store.scenes().unwrap().items.len(), 2);
}
