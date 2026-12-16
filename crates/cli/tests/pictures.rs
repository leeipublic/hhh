use hhh_core::{import::ImportBatch, scope::Scope, store::Store, watch::Tracker};
use std::{fs, path::Path};
fn save(path: &Path, count: i16) {
    let mut layers = count.to_be_bytes().to_vec();
    for id in 1..=count {
        layers.extend([0; 16]);
        layers.extend(0u16.to_be_bytes());
        layers.extend(b"8BIMnorm\xff\0\x02\0");
        let mut extra = vec![0; 8];
        extra.extend(b"\x07PRIVATE");
        extra.extend(b"8BIMlyid\0\0\0\x04");
        extra.extend((id as u32).to_be_bytes());
        layers.extend((extra.len() as u32).to_be_bytes());
        layers.extend(extra);
    }
    let mut out = b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x01\0\0\0\x01\0\x08\0\x03".to_vec();
    out.extend([0; 8]);
    out.extend((layers.len() as u32 + 8).to_be_bytes());
    out.extend((layers.len() as u32).to_be_bytes());
    out.extend(layers);
    out.extend([0; 9]);
    fs::write(path, out).unwrap();
}
#[test]
fn art_10_worker_receives_a_handle_and_returns_no_layer_names() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("a.psd");
    save(&path, 24);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hhh"))
        .args(["--hhh-reader", "psd"])
        .stdin(fs::File::open(&path).unwrap())
        .output()
        .unwrap();
    assert!(output.status.success());
    let view: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(view["psd"]["layers"], 24);
    assert!(!view.to_string().contains("PRIVATE"));
}
#[test]
fn art_10_tracking_and_confirmed_history_agree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let path = root.join("a.psd");
    save(&path, 24);
    let db = tmp.path().join("watch.sqlite");
    let mut watch = Tracker::with_key(&root, &db, &[], [1; 32]).unwrap();
    watch.reconcile().unwrap();
    let rows = watch.rows().unwrap();
    assert_eq!(rows[0]["record"]["observation"]["metrics"]["layers"], 24);
    save(&path, 31);
    watch.reconcile().unwrap();
    let rows = watch.rows().unwrap();
    assert_eq!(rows.len(), 2);
    let change = &rows.iter().find(|r| r["id"] == 2).unwrap()["record"]["observation"];
    assert_eq!(change["changes"]["layers_net_change"], 7);
    assert!(change["changes"].get("mask_changed").is_none());
    assert!(!change.to_string().contains("PRIVATE"));
    drop(watch);
    save(&root.join("b.psd"), 24);
    let db = tmp.path().join("past.sqlite");
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let mut batch = ImportBatch::open(&root, &db, [2; 32], &[], &id).unwrap();
    while batch.step().unwrap() {}
    drop(batch);
    let mut store = Store::open(&db, &root, [2; 32]).unwrap();
    let linked = store.confirm_edge(1, 2).unwrap();
    assert_eq!(
        linked["changes"]["layers_net_change"]
            .as_i64()
            .unwrap()
            .abs(),
        7
    );
    assert!(linked.get("metrics").is_none());
}
