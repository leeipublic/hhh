use hhh_core::{reader::details::inspect, scope::Scope};
use std::{fs, path::Path};
#[allow(dead_code)]
#[path = "../../../fixtures/docx/mod.rs"]
mod docx;

fn compare(ext: &str, a: &[u8], b: &[u8]) -> serde_json::Value {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (a_name, b_name) = (format!("a.{ext}"), format!("b.{ext}"));
    fs::write(root.join(&a_name), a).unwrap();
    fs::write(root.join(&b_name), b).unwrap();
    inspect(
        &Scope::new(&root, &[]).unwrap(),
        Path::new(&b_name),
        Some(Path::new(&a_name)),
    )
    .unwrap()
}

fn psd(width: usize, height: usize, compressed: bool, last: u8) -> Vec<u8> {
    let mut out = b"8BPS\0\x01\0\0\0\0\0\0\0\x03".to_vec();
    out.extend((height as u32).to_be_bytes());
    out.extend((width as u32).to_be_bytes());
    out.extend([0, 8, 0, 3]);
    out.extend([0; 12]);
    out.extend([0, u8::from(compressed)]);
    let mut data = Vec::new();
    for y in 0..height * 3 {
        let mut row = vec![0; width];
        if y == height * 3 - 1 {
            row[width - 1] = last;
        }
        if compressed {
            let start = data.len();
            for chunk in row.chunks(128) {
                if chunk.len() > 1 && chunk.iter().all(|b| *b == 0) {
                    data.extend([(257 - chunk.len()) as u8, 0]);
                } else {
                    data.push((chunk.len() - 1) as u8);
                    data.extend(chunk);
                }
            }
            out.extend(((data.len() - start) as u16).to_be_bytes());
        } else {
            data.extend(row);
        }
    }
    out.extend(data);
    out
}

#[test]
fn bounded_rgb_samples() {
    let a = psd(64, 64, false, 0);
    let b = psd(64, 64, false, 1);
    assert_eq!(
        compare("psd", &a, &b)["changes"]["changed_sample_area_upper_bound"],
        4096
    );
    let mut big = a.clone();
    big[23] = 16;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::write(root.join("deep.psd"), big).unwrap();
    assert_eq!(
        inspect(&Scope::new(&root, &[]).unwrap(), "deep.psd".as_ref(), None).unwrap_err(),
        "unsupported"
    );
}

fn paragraph_pair(blank: &str) -> (Vec<u8>, Vec<u8>) {
    let tmp = tempfile::tempdir().unwrap();
    let make = |words: [&str; 3]| {
        let items = words
            .map(|word| format!("<w:p><w:r><w:t>{word}</w:t></w:r></w:p>"))
            .join(blank);
        let path = tmp.path().join("sample.docx");
        docx::write_package(
            &path,
            &format!(
                r#"<w:document xmlns:w="{}"><w:body>{items}</w:body></w:document>"#,
                docx::WORD
            ),
            "",
        );
        fs::read(path).unwrap()
    };
    (make(["A", "B", "C"]), make(["C", "A", "B"]))
}

fn paragraphs(blank: &str) -> serde_json::Value {
    let (a, b) = paragraph_pair(blank);
    compare("docx", &a, &b)
}

#[test]
fn unique_paragraph_moves() {
    assert_eq!(paragraphs("")["changes"]["paragraph_moves"], 1);
}

#[test]
fn position_is_not_quantity() {
    let rpp = |items: &str| format!("<REAPER_PROJECT 0.1\n<TRACK\n{items}>\n>\n");
    let item = "<ITEM\nPOSITION 1\nLENGTH 2\n>\n";
    let a = rpp(item);
    let moved = compare(
        "rpp",
        a.as_bytes(),
        a.replace("POSITION 1", "POSITION 2").as_bytes(),
    );
    assert_eq!(moved["changes"]["declared_items"], 0);
    assert_eq!(
        compare("rpp", a.as_bytes(), rpp(&item.repeat(2)).as_bytes())["changes"]["declared_items"],
        1
    );
    let scene = "[gd_scene format=3]\n[node name=\"Root\" type=\"Node2D\" unique_id=11]\n[node name=\"Title\" type=\"Label\" parent=\".\" unique_id=12]\nposition = Vector2(1, 1)\n";
    let other = scene.replace("Title", "Name").replace("(1, 1)", "(2, 1)");
    assert_eq!(
        compare("tscn", scene.as_bytes(), other.as_bytes())["changes"]["nodes"],
        0
    );
}

#[test]
fn late_after_revoke() {
    use hhh_core::{store::Store, watch::Tracker};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("selected");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history");
    let open = || Store::open(&db, &root, [3; 32]).unwrap();
    let mut store = open();
    assert!(!store.retain_regions().unwrap());
    store.set_region_retention(true, false).unwrap();
    let mut tracker = Tracker::with_key(&root, &db, &[], [3; 32]).unwrap();
    let mut write = |last| {
        fs::write(root.join("draft.psd"), psd(128, 128, false, last)).unwrap();
        tracker.reconcile().unwrap();
    };
    write(0);
    write(1);
    let rows = store.rows().unwrap();
    let summary = &rows[1]["detail_v2"];
    let rev = summary["revision"].as_i64().unwrap();
    assert_eq!(summary["facts"]["tiles_changed"], 1);
    assert!(summary.get("changed").is_none());
    assert!(rows[1]["record"].get("detail_v2").is_none());
    assert_eq!(
        store.comparison_regions(2, 1, rev).unwrap(),
        serde_json::json!({"columns":2,"rows":2,"changed":[3]})
    );
    assert!(store.comparison_regions(2, 2, rev).is_err());
    use hhh_core::{scope::Scope, store::delegation::Delegation};
    let book = root.join("book");
    fs::create_dir(&book).unwrap();
    let split = Delegation {
        child_id: "b".repeat(64),
        identity: Scope::new(&book, &[]).unwrap().root_identity().unwrap(),
        revision: 2,
        relative: "book".into(),
    };
    store.prepare_split(&split).unwrap();
    store.abort_split(&split).unwrap();
    assert!(store.comparison_regions(2, 1, rev).is_ok());
    use hhh_core::store::Correction;
    store.correct(2, Correction::Separate).unwrap();
    assert!(store.comparison_regions(2, 1, rev).is_err());
    assert!(store.rows().unwrap()[1].get("detail_v2").is_none());
    store.correct(2, Correction::Restore).unwrap();
    assert!(store.comparison_regions(2, 1, rev).is_ok());
    store.set_region_retention(false, true).unwrap();
    store.set_region_retention(true, false).unwrap();
    write(2);
    assert!(store.comparison_regions(2, 1, rev).is_err());
    assert!(store.rows().unwrap()[2]["detail_v2"]["regions"].is_null());
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("UPDATE recording_detail SET rule=88")
        .unwrap();
    let prior = open().rows().unwrap();
    assert!(prior.iter().all(|r| r.get("detail_v2").is_none()));
    sql.execute_batch("DROP TABLE recording_detail").unwrap();
    assert_eq!(open().rows().unwrap(), prior);
}
#[test]
fn rle_matches_raw() {
    let a = psd(129, 65, false, 0);
    for last in [0, 1] {
        let b = psd(129, 65, true, last);
        let result = compare("psd", &a, &b);
        let changes = &result["changes"];
        assert_eq!(changes["changed_sample_area_upper_bound"], last, "{result}");
        assert_eq!(changes["changed_pixels"], last);
        assert_eq!(changes["total_pixels"], 8385);
    }
}

#[test]
fn no_pixel_claim_on_bad_rows_or_changed_profile() {
    let a = psd(64, 64, true, 0);
    let mut trailing = a.clone();
    trailing.push(1);
    let mut run = a.clone();
    run[40 + 64 * 6] = 192;
    let mut profile = a.clone();
    profile[30..34].copy_from_slice(&14u32.to_be_bytes());
    profile.splice(34..34, *b"8BIM\x04\x11\0\0\0\0\0\x01\x01\0");
    for b in [&a[..50], &a[..a.len() - 1], &trailing, &run, &profile] {
        let result = compare("psd", &a, b);
        assert!(result["changes"].get("changed_pixels").is_none());
        assert!(
            result["changes"]
                .get("changed_sample_area_upper_bound")
                .is_none()
        );
    }
}

#[test]
fn live_return_preserves_the_intermediate() {
    use hhh_core::watch::Tracker;
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("selected");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history");
    let mut t = Tracker::with_key(&root, &db, &[], [3; 32]).unwrap();
    for (i, last) in [0, 1, 0].into_iter().enumerate() {
        fs::write(root.join("file.psd"), psd(128, 128, i == 2, last)).unwrap();
        let start = Instant::now();
        loop {
            t.tick(Duration::from_millis(20)).unwrap();
            if t.take_saved().is_some() {
                break;
            }
            assert!(start.elapsed().as_secs() < 15);
        }
    }
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2]["detail_v2"]["facts"]["same_pixels"], 1);
    assert_eq!(rows[2]["previous"], 2);
    assert!(rows[2]["detail_v2"]["facts"].get("same_file").is_none());
    assert!(rows[2]["detail_v2"].get("regions").is_none());
    assert!(!rows[2]["record"].to_string().contains("same_pixels"));
    use hhh_core::store::{Correction, Store};
    let mut store = Store::open(&db, &root, [3; 32]).unwrap();
    store.correct(2, Correction::Separate).unwrap();
    let rows = store.rows().unwrap();
    assert!(rows[2]["detail_v2"]["facts"].get("same_pixels").is_none());
    assert_eq!(rows[2]["detail_v2"]["facts"]["tiles_changed"], 1);
    for last in [2, 3, 2] {
        fs::write(root.join("file.psd"), psd(128, 128, false, last)).unwrap();
        let start = Instant::now();
        loop {
            t.tick(Duration::from_millis(20)).unwrap();
            if t.take_saved().is_some() {
                break;
            }
            assert!(start.elapsed().as_secs() < 15);
        }
    }
    assert_eq!(
        store.rows().unwrap()[5]["detail_v2"]["facts"]["same_file"],
        4
    );
}
#[test]
fn blank_move() {
    assert_eq!(
        paragraphs("<w:p><w:r><w:t> </w:t></w:r></w:p>")["changes"]["paragraph_moves"],
        1
    );
}

#[test]
fn tracked_paragraphs_are_private() {
    use hhh_core::watch::Tracker;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("selected");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history");
    let mut tracker = Tracker::with_key(&root, &db, &[], [3; 32]).unwrap();
    for words in [["A", "B", "SECRET"], ["SECRET", "A", "B"]] {
        let items = words
            .map(|word| format!("<w:p><w:r><w:t>{word}</w:t></w:r></w:p>"))
            .join("<w:p/>");
        docx::write_package(
            &root.join("draft.docx"),
            &format!(
                r#"<w:document xmlns:w="{}"><w:body>{items}</w:body></w:document>"#,
                docx::WORD
            ),
            "",
        );
        tracker.reconcile().unwrap();
    }
    let rows = tracker.rows().unwrap();
    let facts = &rows[1]["detail_v2"]["facts"];
    assert_eq!(facts["paragraph_moves"], 1);
    assert_eq!(facts["paragraph_edits"], 0);
    assert!(!rows[1]["record"].to_string().contains("paragraph_moves"));
    assert!(!serde_json::to_string(&rows).unwrap().contains("SECRET"));
}

#[test]
fn only_stable_item_ids_and_time_bases_support_placement() {
    let project = |n, tempo| {
        format!(
            "<REAPER_PROJECT 0.1\nTEMPO {tempo} 4 4\n<TRACK\n<ITEM\nIGUID {{31B50534-E633-43E3-9A49-F4B791205EC9}}\nPOSITION {n}\nLENGTH 2.5\n<SOURCE WAVE\nFILE missing.wav\n>\n>\n>\n>\n"
        )
    };
    let a = project(1, 120);
    let b = project(2, 120);
    let change = compare("rpp", a.as_bytes(), b.as_bytes());
    assert_eq!(change["changes"]["items_moved"], 1);
    assert_eq!(change["changes"]["length_changes"], 0);
    assert!(
        compare("rpp", a.as_bytes(), project(2, 90).as_bytes())["changes"]
            .get("items_moved")
            .is_none()
    );
    assert!(!change.to_string().contains("31B5"));
}
#[test]
fn node_identity_and_direct_property_changes() {
    let a = "[gd_scene format=3]\n[node name=\"Root\" type=\"Node2D\" unique_id=11]\n[node name=\"Title\" type=\"Label\" parent=\".\" unique_id=12]\nposition = Vector2(1, 1)\n";
    let b = a.replace("Title", "Name").replace("(1, 1)", "(2, 1)");
    let report = compare("tscn", a.as_bytes(), b.as_bytes());
    for field in ["nodes_changed", "nodes_renamed", "nodes_repositioned"] {
        assert_eq!(report["changes"][field], 1);
    }
    let wired = format!(r#"{a}[connection signal="ready" from="Title" to="." method="show"]"#);
    assert_eq!(
        compare("tscn", a.as_bytes(), wired.as_bytes())["changes"]["connection_declarations_added"],
        1
    );
    let different = compare(
        "tscn",
        a.replace("format=3", "format=3 uid=\"uid://scene1\"")
            .as_bytes(),
        b.replace("format=3", "format=3 uid=\"uid://scene2\"")
            .as_bytes(),
    );
    assert!(different["changes"].get("nodes_renamed").is_none());
    let duplicate = b.replace("=12", "=11");
    assert!(
        compare("tscn", a.as_bytes(), duplicate.as_bytes())["changes"]
            .get("nodes_changed")
            .is_none()
    );
}

#[test]
fn explicit_links_do_not_edit_history() {
    use hhh_core::{store::Store, watch::Tracker};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("work");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("db");
    let mut tracker = Tracker::with_key(&root, &db, &[], [5; 32]).unwrap();
    for i in 0..=20 {
        fs::write(root.join(format!("drawing{i}.psd")), psd(8, 8, false, i)).unwrap();
    }
    tracker.reconcile().unwrap();
    let mut s = Store::open(&db, &root, [5; 32]).unwrap();
    let before = s.rows().unwrap();
    assert_eq!(before.len(), 21);
    for id in 2..=21 {
        s.recording_links(id, "export_of", Some(1)).unwrap();
    }
    let identity = hhh_core::scope::Scope::new(&root, &[])
        .unwrap()
        .root_identity()
        .unwrap();
    s.bind_scope(identity, &["elsewhere".into()]).unwrap();
    assert!(s.recording_links(2, "export_of", Some(1)).is_err());
    assert!(s.recording_links(1, "uses", Some(2)).is_err());
    assert!(s.recording_links(1, "variant_of", Some(1)).is_err());
    assert!(s.recording_links(2, "uses", Some(22)).is_err());
    assert_eq!(
        s.recording_links(2, "list", None).unwrap(),
        serde_json::json!([{"target":1,"kind":"export_of"}])
    );
    assert_eq!(
        s.recording_links(2, "unlink", Some(1)).unwrap(),
        serde_json::json!([])
    );
    assert_eq!(s.rows().unwrap(), before);
    assert_eq!(fs::read_dir(root).unwrap().count(), 21);
}

#[test]
fn measured_edits_skip_moves_and_blank_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("selected");
    fs::create_dir(&root).unwrap();
    let path = root.join("draft.docx");
    let db = tmp.path().join("history");
    let mut states = Vec::new();
    for words in [
        vec!["처음", "가👩‍💻", "사이", "마지막", "이동"],
        vec!["이동", "처음", "가👩‍💻!", "사이", "마지막"],
        vec!["새😀", "이동", "처음", "가👩‍💻!", "사이", "마지막"],
        vec!["이동", "처음", "가👩‍💻!", "사이", "마지막"],
    ] {
        let items = words
            .iter()
            .map(|w| format!("<w:p><w:r><w:t>{w}</w:t></w:r></w:p>"))
            .collect::<Vec<_>>()
            .join("<w:p/>");
        docx::write_package(
            &path,
            &format!(
                r#"<w:document xmlns:w="{}"><w:body>{items}</w:body></w:document>"#,
                docx::WORD
            ),
            "",
        );
        states.push(fs::read(&path).unwrap());
        let mut t = hhh_core::watch::Tracker::with_key(&root, &db, &[], [7; 32]).unwrap();
        t.reconcile().unwrap();
    }
    let store = hhh_core::store::Store::open(&db, &root, [7; 32]).unwrap();
    let rows = store.rows().unwrap();
    assert_eq!(rows.len(), 4);
    for (i, (added, removed, moves)) in [(1, 0, 1), (2, 0, 0), (0, 2, 0)].into_iter().enumerate() {
        let d = compare("docx", &states[i], &states[i + 1]);
        let row = &rows[i + 1];
        for f in [&d["changes"], &row["detail_v2"]["facts"]] {
            assert_eq!(f["paragraph_moves"], moves, "{f}");
            assert_eq!(f["edit_characters_added"], added, "{f}");
            assert_eq!(f["edit_characters_removed"], removed, "{f}");
        }
        assert!(!row["record"].to_string().contains("edit_"));
    }
}

#[test]
fn unknown_paragraph_matches_do_not_claim_character_edits() {
    let root = tempfile::tempdir().unwrap();
    let make = |words: &[&str]| {
        let path = root.path().join("case.docx");
        let items = words
            .iter()
            .map(|s| format!("<w:p><w:r><w:t>{s}</w:t></w:r></w:p>"))
            .collect::<String>();
        docx::write_package(
            &path,
            &format!(
                r#"<w:document xmlns:w="{}"><w:body>{items}</w:body></w:document>"#,
                docx::WORD
            ),
            "",
        );
        fs::read(path).unwrap()
    };
    for (old, new) in [
        (vec!["abc"], vec!["abcd"]),
        (vec!["A", " ", "B", "C"], vec!["C", "A", "   ", "B"]),
        (vec!["A", "B", "C", "D"], vec!["A", "X", "Y", "D"]),
        (vec!["A", "B", "C", "D"], vec!["A", "C", "D", "B!"]),
        (vec!["A", "B", "B", "C"], vec!["A", "B", "B", "B", "C"]),
        (
            vec!["A", "e", "\u{301}", "C"],
            vec!["A", "e", "\u{301}", "C", "D"],
        ),
    ] {
        let d = compare("docx", &make(&old), &make(&new));
        assert!(d["changes"].get("edit_characters_added").is_none(), "{d}");
        assert!(d["changes"].get("edit_characters_removed").is_none(), "{d}");
    }
}

#[path = "support/comparison_pairs.rs"]
mod comparison_pairs;

#[test]
fn composite_uses_all_samples_in_rgb_and_four_channel_documents() {
    for (depth, channels) in [(8, 4), (16, 3), (16, 4)] {
        let mut bytes = psd(2, 1, false, 0);
        bytes[13] = channels;
        bytes[23] = depth;
        bytes.resize(40 + 2 * usize::from(channels) * usize::from(depth / 8), 0);
        let mut changed = bytes.clone();
        *changed.last_mut().unwrap() = 1;
        assert_eq!(
            compare("psd", &bytes, &changed)["changes"]["changed_pixels"],
            1
        );
    }
}
#[test]
fn track_gain_and_scene_position() {
    let a = "<REAPER_PROJECT 0.1\n<TRACK\nVOLPAN 1 0 -1 -1 1\n>\n>\n";
    let b = a.replace("VOLPAN 1", "VOLPAN 0.5");
    assert_eq!(
        compare("rpp", a.as_bytes(), b.as_bytes())["changes"]["track_volumes_changed"],
        1
    );
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("scene");
    fs::create_dir(&root).unwrap();
    let mut t =
        hhh_core::watch::Tracker::with_key(&root, &tmp.path().join("data"), &[], [1; 32]).unwrap();
    for x in [1, 2] {
        fs::write(root.join("main.tscn"),format!("[gd_scene format=3]\n[node name=\"Scene\" type=\"Node2D\" unique_id=42]\nposition = Vector2({x}, 0)\n")).unwrap();
        t.reconcile().unwrap();
    }
    assert_eq!(
        t.rows().unwrap()[1]["local_changes"]["nodes_repositioned"],
        1
    );
}

#[test]
fn direct_bold_runs_are_not_text_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let make = |value| {
        let p = tmp.path().join("bold.docx");
        docx::write_package(
            &p,
            &format!(
                r#"<w:document xmlns:w="{}"><w:body><w:p><w:r><w:rPr><w:b w:val="{value}"/></w:rPr><w:t>abc</w:t></w:r></w:p></w:body></w:document>"#,
                docx::WORD
            ),
            "",
        );
        fs::read(p).unwrap()
    };
    let result = compare("docx", &make(0), &make(1));
    assert_eq!(result["changes"]["bold_runs_delta"], 1);
    assert_eq!(result["changes"]["characters"], 0);
}
#[test]
fn track_reorder_does_not_change_gain() {
    let track =
        |id, n| format!("<TRACK {{00000000-0000-0000-0000-00000000000{id}}}\nVOLPAN {n} 0\n>\n");
    let a = track(1, 1);
    let b = track(2, 0);
    let x = format!("<REAPER_PROJECT 0.1\n{a}{b}>\n");
    let y = format!("<REAPER_PROJECT 0.1\n{b}{a}>\n");
    assert_eq!(
        compare("rpp", x.as_bytes(), y.as_bytes())["changes"]["track_volumes_changed"],
        0
    );
}

#[test]
fn fourth_channel_zero_does_not_hide_encoded_sample_changes() {
    let mut a = psd(1, 1, false, 0);
    a[13] = 4;
    a.push(0);
    let mut b = a.clone();
    b[40] = 1;
    let report = compare("psd", &a, &b);
    assert_eq!(report["changes"]["changed_pixels"], 1);
    assert_eq!(report["changes"]["changed_sample_area_upper_bound"], 1);
}
