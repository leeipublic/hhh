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
        (b"OB\0\0", [1u8; 8].as_slice()),
        (b"DATA", [n; 8].as_slice()),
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
        if step == 0 {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while tracker.rows().unwrap().len() < 18 {
                tracker.tick(std::time::Duration::from_millis(50)).unwrap();
                assert!(std::time::Instant::now() < deadline);
            }
        } else {
            tracker.reconcile().unwrap();
        }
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
                assert_eq!(last["record"]["observation"]["source"], "local_snapshot");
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
    let mut active = start();
    query(json!({"local":{"formats":["rpp"]}}));
    query(json!({"eraseLocal":"clip"}));
    fs::write(root.join("sample.clip"), clip(4)).unwrap();
    active.reconcile().unwrap();
    let rows = active.rows().unwrap();
    assert_eq!(rows.len(), 19);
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
    drop(active);
    query(json!({"local":{"formats":["clip","ai"]}}));
    let mut tracker = start();
    fs::write(root.join("sample.clip"), clip(3)).unwrap();
    fs::write(
        root.join("sample.ai"),
        b"%PDF-1.7\n<< /Length 500 >>\nstream\nBAD\nendstream\nendobj\n%%EOF",
    )
    .unwrap();
    tracker.reconcile().unwrap();
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 21);
    for row in &rows[19..] {
        let facts = &row["detail_v2"]["facts"];
        if row["relative"] == "sample.ai" {
            assert_eq!(facts["optional_unavailable"], 1);
        } else {
            assert_eq!(facts["optional_baseline"], 1);
        }
    }
    tracker.reconcile().unwrap();
    assert_eq!(tracker.rows().unwrap().len(), 21);
}

// Optional real-world fixture run. Paths refer only to a dedicated QA folder.
// Keep external test files outside both editions.
pub(super) fn native_samples(dir: &std::path::Path) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("native");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history");
    let scope = Scope::new(&root, &[]).unwrap();
    let query = |q| catalog::report(&db, &scope, KEY, serde_json::from_value(q).unwrap()).unwrap();
    query(
        json!({"policy":{"enabled":true,"skip":true},"local":{"formats":["aseprite","dwg","blend"]}}),
    );
    let mut tracker =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(KEY)
        })
        .unwrap();
    tracker.bind_session("qa").unwrap();
    let ready = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while tracker
        .inventory()
        .is_none_or(|v| v["scanning"] == true || v["pending"] == true)
    {
        tracker.tick(std::time::Duration::from_millis(25)).unwrap();
        assert!(std::time::Instant::now() < ready);
    }
    for (i, (ase, dwg)) in [
        ("point2frames", "sample_2000"),
        ("point4frames", "example_2000"),
        ("point2frames", "sample_2000"),
    ]
    .iter()
    .enumerate()
    {
        let name = format!("box{}", i + 1);
        for (ext, base) in [("blend", name.as_str()), ("dwg", *dwg), ("aseprite", *ase)] {
            let bytes = fs::read(dir.join(format!("{base}.{ext}"))).unwrap();
            fs::write(root.join(format!("draft.{ext}")), bytes).unwrap();
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(25);
        loop {
            tracker.tick(std::time::Duration::from_millis(50)).unwrap();
            let rows = tracker.rows().unwrap();
            let catalog = query(json!({}));
            if rows.len() == 2 * (i + 1) && catalog["rows"].as_array().unwrap().len() == i + 1 {
                for r in rows.iter().rev().take(2) {
                    let facts = &r["detail_v2"]["facts"];
                    assert_eq!(r["record"]["observation"]["source"], "local_snapshot");
                    assert_eq!(facts["optional_baseline"], i64::from(i == 0), "{r}");
                    if r["relative"] == "draft.blend" {
                        assert_eq!(facts["optional_object_blocks"], 1);
                        assert_eq!(facts["optional_mesh_blocks"], 1);
                    } else if i > 0 {
                        assert!(facts["optional_sections_changed"].as_i64().unwrap() > 0);
                    }
                    println!("{} {:?}", r["relative"], facts);
                }
                let detail = &catalog["rows"][0]["local"];
                assert_eq!(detail["metrics"]["frames"], if i == 1 { 4 } else { 2 });
                if i > 0 {
                    assert_eq!(detail["changes"]["frames"], if i == 1 { 2 } else { -2 });
                }
                println!("ASE {detail}");
                break;
            }
            assert!(std::time::Instant::now() < until, "{rows:?} {catalog}");
        }
    }
}

#[path = "work_samples.rs"]
mod work_samples;

// Exercise the real child protocol, sealed basis, second save, reopening
// and selective erasure. The optional public cases use a separate QA folder.
pub(super) fn work_saves(dir: Option<&std::path::Path>, modern: bool) {
    use work_samples as fixtures;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("edits");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("edits.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let query = |q| catalog::report(&db, &scope, KEY, serde_json::from_value(q).unwrap()).unwrap();
    let formats = ["ai", "clip", "dwg", "blend", "prproj"];
    query(json!({"local":{"formats":formats}}));
    let cases = if let Some(folder) = dir {
        let read = |name: &str| fs::read(folder.join(name)).unwrap();
        if modern {
            [
                (
                    read("nativesample01.ai"),
                    read("nativesample02.ai"),
                    "ai_subpaths",
                    -17,
                ),
                (
                    read("empty.clip"),
                    read("swapped.clip"),
                    "layer_reorders",
                    1,
                ),
                (
                    read("sample_2018.dwg"),
                    read("radius.dwg"),
                    "radii_changed",
                    1,
                ),
                (
                    read("b5-point.blend"),
                    read("b5-multi.blend"),
                    "vertices",
                    40401,
                ),
                (
                    read("super.prproj"),
                    read("tracksuper.prproj"),
                    "track_locks",
                    1,
                ),
            ]
        } else {
            [
                (
                    read("sample01.ai"),
                    read("sample02.ai"),
                    "painted_paths",
                    -10,
                ),
                (
                    read("empty.clip"),
                    read("editedempty.clip"),
                    "opacity_changes",
                    1,
                ),
                (
                    read("sample_2000.dwg"),
                    read("radiussample_2000.dwg"),
                    "radii_changed",
                    1,
                ),
                (
                    read("moved.blend"),
                    read("vertex.blend"),
                    "vertex_positions_changed",
                    1,
                ),
                (
                    read("super.prproj"),
                    read("editedsuper.prproj"),
                    "clips_moved",
                    1,
                ),
            ]
        }
    } else {
        let second = 254_016_000_000;
        [
            (
                fixtures::ai("0 0 m 1 1 l S"),
                fixtures::ai("0 0 m 1 2 3 4 5 6 c S"),
                "curve_segments",
                1,
            ),
            if modern {
                (
                    fixtures::ordered_clip(&[3, 4]),
                    fixtures::ordered_clip(&[4, 3]),
                    "layer_reorders",
                    1,
                )
            } else {
                (
                    fixtures::clip(256, 1, "PRIVATE"),
                    fixtures::clip(128, 1, "PRIVATE"),
                    "opacity_changes",
                    1,
                )
            },
            if modern {
                (
                    fixtures::modern_dwg(1.),
                    fixtures::modern_dwg(2.),
                    "radii_changed",
                    1,
                )
            } else {
                (fixtures::cad(1), fixtures::cad(7), "cad_inserts", 1)
            },
            (
                fixtures::blend(1., 5),
                if modern {
                    fixtures::compressed_blend(2.)
                } else {
                    fixtures::blend(2., 10)
                },
                "objects_moved",
                1,
            ),
            (
                fixtures::premiere(8, 0, second),
                fixtures::premiere(12, second, second),
                "clips_moved",
                1,
            ),
        ]
    };
    let mut tracker =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(KEY)
        })
        .unwrap();
    tracker.bind_session("qa").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while tracker
        .inventory()
        .is_none_or(|v| v["scanning"] == true || v["pending"] == true)
    {
        tracker.tick(std::time::Duration::from_millis(25)).unwrap();
        assert!(std::time::Instant::now() < deadline);
    }
    for pass in 0..2 {
        for (ext, (old, new, _, _)) in formats.iter().zip(&cases) {
            fs::write(
                root.join(format!("draft.{ext}")),
                if pass == 0 { old } else { new },
            )
            .unwrap();
        }
        while tracker.rows().unwrap().len() < 5 * (pass + 1) {
            tracker.tick(std::time::Duration::from_millis(50)).unwrap();
            assert!(std::time::Instant::now() < deadline);
        }
    }
    drop(tracker);
    let mut reopened = Tracker::with_key(&root, &db, &[], KEY).unwrap();
    reopened.reconcile().unwrap();
    let rows = reopened.rows().unwrap();
    assert_eq!(rows.len(), 10);
    assert!(!rows.iter().any(
        |r| r.to_string().contains("PRIVATE") || r["record"].to_string().contains("optional_")
    ));
    for (ext, (_, _, metric, delta)) in formats.iter().zip(&cases) {
        let pair: Vec<_> = rows
            .iter()
            .filter(|r| r["record"]["observation"]["format"] == *ext)
            .collect();
        assert_eq!(pair.len(), 2);
        let inspection = reopened
            .inspection(&format!("draft.{ext}"), pair[1]["id"].as_i64().unwrap())
            .unwrap();
        let manual = inspection
            .analyze()
            .unwrap_or_else(|e| panic!("{ext} manual inspection: {e}"));
        let field = match *ext {
            "blend" => "vertices",
            "dwg" => "cad_lines",
            "ai" if modern && dir.is_some() => "ai_subpaths",
            "ai" => "painted_paths",
            "clip" => "layers",
            "prproj" => "timeline_video",
            _ => unreachable!(),
        };
        assert!(manual["metrics"][field].is_u64(), "{ext} {manual}");
        assert_eq!(pair[1]["record"]["observation"]["source"], "local_snapshot");
        assert_eq!(pair[0]["detail_v2"]["facts"]["optional_baseline"], 1);
        assert_eq!(
            pair[1]["detail_v2"]["facts"][format!("optional_{metric}")],
            *delta,
            "{ext}: {:?}",
            pair[1]["detail_v2"]
        );
    }
    drop(reopened);
    query(json!({"local":{"formats":["clip","blend","dwg","prproj"]}}));
    query(json!({"eraseLocal":"ai"}));
    let rows = Tracker::with_key(&root, &db, &[], KEY)
        .unwrap()
        .rows()
        .unwrap();
    assert_eq!(rows.len(), 10);
    for row in rows {
        let ext = row["record"]["observation"]["format"].as_str().unwrap();
        assert_eq!(
            row["detail_v2"]["facts"][format!("optional_format_{ext}")].is_null(),
            ext == "ai"
        );
    }
    println!(
        "10 live project saves with private comparisons, reopen and erase passed (external QA folder: {})",
        dir.is_some()
    );
}

// Optional release-mode run with Blender exports and padded containers. Copy to the
// sandbox before each save and reopen the ledger between comparisons.
pub(super) fn large_saves(dir: &std::path::Path) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("large");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("large.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let query = |q| catalog::report(&db, &scope, KEY, serde_json::from_value(q).unwrap()).unwrap();
    let formats = ["blend", "ai", "clip", "dwg", "prproj"];
    query(json!({"local":{"formats":formats}}));
    for (prefix, suffix, metric, delta, field) in [
        ("g200", "z.blend", "vertex_positions_changed", 3, "vertices"),
        ("g1400", "r.blend", "vertex_groups_changed", 2, "vertices"),
        ("g1400", "z.blend", "vertex_groups_changed", 2, "vertices"),
        ("qa", ".clip", "layer_reorders", 1, "layers"),
        ("qa", ".ai", "painted_paths", 1, "painted_paths"),
        ("qa", ".prproj", "track_locks", 1, "timeline_video"),
        ("qa", ".dwg", "radii_changed", 1, "cad_lines"),
    ] {
        let name = format!("{prefix}{suffix}");
        for step in ["a", "b"] {
            fs::copy(
                dir.join(format!("{prefix}{step}{suffix}")),
                root.join(&name),
            )
            .unwrap();
            let mut tracker = Tracker::with_key(&root, &db, &[], KEY).unwrap();
            tracker.reconcile().unwrap();
            let rows = tracker.rows().unwrap();
            let row = rows.last().unwrap();
            let facts = &row["detail_v2"]["facts"];
            assert_eq!(
                facts["optional_baseline"],
                i64::from(step == "a"),
                "{name} {facts}"
            );
            if step == "b" {
                assert_eq!(facts[format!("optional_{metric}")], delta, "{name} {facts}");
                let inspection = tracker
                    .inspection(&name, row["id"].as_i64().unwrap())
                    .unwrap();
                let report = inspection.analyze().unwrap();
                assert!(report["metrics"][field].is_u64(), "{name} {report}");
            }
        }
    }
    query(json!({"local":{"formats":[]}}));
    for ext in formats {
        query(json!({"eraseLocal":ext}));
    }
    let rows = Tracker::with_key(&root, &db, &[], KEY)
        .unwrap()
        .rows()
        .unwrap();
    assert_eq!(rows.len(), 14);
    assert!(!rows.iter().any(|r| r.to_string().contains("optional_")));
    println!("14 large project saves, manual inspection, reopen and erase passed");
}
