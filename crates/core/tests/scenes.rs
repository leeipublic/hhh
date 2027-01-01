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

#[test]
fn session_options_isolate_file_images_and_other_changes_without_rewriting_defaults() {
    use hhh_core::{scope::Scope, store::catalog, watch::FileOptions};
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("art");
    std::fs::create_dir(&root).unwrap();
    let db = base.join("art.sqlite");
    let key = [44; 32];
    let scope = Scope::new(&root, &[]).unwrap();
    let document = root.join("art.kra");
    let other = root.join("notes.txt");
    std::fs::write(&other, b"one").unwrap();
    let begin = |enabled, name: &str| {
        let mut t = Tracker::start_for_session(
            &root,
            &db,
            &[],
            &scope.root_identity().unwrap(),
            |_| Ok(key),
            Some(FileOptions {
                files: enabled,
                other: enabled,
            }),
        )
        .unwrap();
        t.prepare_recording().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !t.prepared() {
            assert!(Instant::now() < end);
            t.tick(Duration::from_millis(10)).unwrap();
        }
        t.activate_recording().unwrap();
        t.bind_session(name).unwrap();
        t
    };
    let rows = || {
        catalog::report(&db, &scope, key, Default::default()).unwrap()["rows"]
            .as_array()
            .unwrap()
            .clone()
    };
    // Opting in to a comparison format never turns other-file tracking on.
    let choose = |formats: &[&str]| {
        let report = catalog::report(
            &db,
            &scope,
            key,
            catalog::Query {
                local: Some(catalog::LocalPolicy {
                    formats: formats.iter().map(|f| f.to_string()).collect(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report["policy"]["enabled"], false);
        assert_eq!(report["local"]["formats"], serde_json::json!(formats));
    };
    choose(&["txt"]);
    let mut off = begin(false, "off");
    std::fs::write(&other, b"untracked").unwrap();
    off.park_recording().unwrap();
    off.release_inventory();
    drop(off);
    assert!(rows().is_empty());
    let mut t = begin(true, "first");
    let mut store = Store::open(&db, &root, key).unwrap();
    assert!(!store.scenes().unwrap().enabled);
    assert!(!catalog::recording_policy(&db, &key).unwrap().0);
    fixture::save(&mut t, &document, 0);
    assert_eq!(store.scenes().unwrap().items.len(), 1);
    // A stop is honored even if the project preference was off already.
    store.set_capture(false).unwrap();
    fixture::save(&mut t, &document, 1);
    assert_eq!(store.scenes().unwrap().items.len(), 1);
    std::fs::write(&other, b"changed").unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while rows().is_empty() {
        assert!(Instant::now() < end);
        t.tick(Duration::from_millis(20)).unwrap();
    }
    assert_eq!(rows()[0]["session"], "first");
    assert_eq!(rows()[0]["local"]["state"], "compared");
    assert_eq!(rows()[0]["before"], "9");
    t.park_recording().unwrap();
    t.release_inventory();
    drop(t);
    let recorded = rows();
    choose(&["txt", "md"]);
    choose(&["md"]);
    assert_eq!(rows(), recorded);
    store.set_capture(true).unwrap();
    catalog::report(
        &db,
        &scope,
        key,
        catalog::Query {
            policy: Some(catalog::Policy {
                enabled: true,
                skip: true,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let before = rows();
    let mut t = begin(false, "second");
    std::fs::write(&other, b"not recorded").unwrap();
    fixture::save(&mut t, &document, 2);
    t.park_recording().unwrap();
    t.release_inventory();
    drop(t);
    assert!(store.scenes().unwrap().enabled);
    assert!(catalog::recording_policy(&db, &key).unwrap().0);
    assert_eq!(store.scenes().unwrap().items.len(), 1);
    assert_eq!(rows(), before);
    let mut t = begin(true, "third");
    fixture::save(&mut t, &document, 3);
    assert_eq!(store.scenes().unwrap().items.len(), 2);
    assert_eq!(rows(), before);
    t.park_recording().unwrap();
    t.release_inventory();
}
