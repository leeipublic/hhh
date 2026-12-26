//! Replay the same synthetic bytes through separate ingress and publication paths.
use super::{Scope, fs, paragraph_pair, psd};
use hhh_core::{
    import::ImportBatch, project_record::project, reader::details::inspect, store::Store,
    watch::Tracker,
};
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Case {
    Raw,
    Rle,
    Deep,
    Move,
    Blank,
    Position,
    Insert,
    Node,
}
use Case::*;

fn pair(case: Case) -> (Vec<u8>, Vec<u8>) {
    let make = |state: u8| match case {
        Raw | Rle => psd(64, 64, case == Rle, state),
        Deep => {
            let mut data = psd(64, 64, false, 0);
            data[23] = 16;
            data.resize(40 + 3 * 64 * 64 * 2, 0);
            *data.last_mut().unwrap() = state;
            data
        }
        Position | Insert => {
            let item = |id: u8, pos: u8| {
                format!(
                    "<ITEM\nIGUID {{31B5053{id}-E633-43E3-9A49-F4B791205EC9}}\nPOSITION {pos}\nLENGTH 2.5\n>\n"
                )
            };
            let mut items = item(4, if case == Position { state + 1 } else { 1 });
            if case == Insert && state == 1 {
                items.push_str(&item(5, 1));
            }
            format!("<REAPER_PROJECT 0.1\nTEMPO 120 4 4\n<TRACK\n{items}>\n>\n").into_bytes()
        }
        Node => {
            let name = if state == 0 { "Title" } else { "Name" };
            format!("[gd_scene format=3]\n[node name=\"Root\" type=\"Node2D\" unique_id=11]\n[node name=\"{name}\" type=\"Label\" parent=\".\" unique_id=12]\nposition = Vector2({}, 1)\n",state+1).into_bytes()
        }
        Move | Blank => unreachable!(),
    };
    match case {
        Move => paragraph_pair(""),
        Blank => paragraph_pair("<w:p/>"),
        _ => (make(0), make(1)),
    }
}

fn check(case: Case, row: &Value, source: &str) {
    let record = &row["record"];
    assert_eq!(record["observation"]["source"], source);
    let published = project(record, false, "").unwrap();
    let obs = &published["record"]["observation"];
    assert_eq!(obs["format"], record["observation"]["format"]);
    for field in [
        "paragraph_moves",
        "edit_characters_added",
        "tiles_changed",
        "changed_pixels",
        "items_moved",
        "declared_items",
        "nodes_renamed",
        "detail_v2",
        "local_changes",
    ] {
        assert!(!published.to_string().contains(field));
    }
    if case == Deep {
        for field in ["metrics", "changes"] {
            if let Some(fields) = obs[field].as_object() {
                for (name, value) in fields {
                    assert!(
                        (name == "mask_changed" && value == false)
                            || (name == "layers_net_change" && value == 0),
                        "{name}"
                    );
                }
            }
        }
    }
    if matches!(case, Position | Insert) {
        assert!(obs.get("metrics").is_none() && obs.get("changes").is_none());
    }
    if source != "historical_import" {
        match case {
            Raw | Rle | Deep => assert_eq!(row["local_changes"]["tiles_changed"], 1),
            Move | Blank => assert_eq!(row["detail_v2"]["facts"]["paragraph_moves"], 1),
            _ => (),
        }
    }
}

#[test]
fn replay_eight_pairs() {
    for (case, ext, field) in [
        (Raw, "psd", "changed_pixels"),
        (Rle, "psd", "changed_pixels"),
        (Deep, "psd", "changed_pixels"),
        (Move, "docx", "paragraph_moves"),
        (Blank, "docx", "paragraph_moves"),
        (Position, "rpp", "items_moved"),
        (Insert, "rpp", "declared_items"),
        (Node, "tscn", "nodes_changed"),
    ] {
        eprintln!("case={case:?}");
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("history");
        fs::create_dir(&root).unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        let (a, b) = pair(case);
        let old = format!("a.{ext}");
        let new = format!("b.{ext}");
        fs::write(root.join(&old), &a).unwrap();
        fs::write(root.join(&new), &b).unwrap();
        let result = inspect(&scope, new.as_ref(), Some(old.as_ref()));
        assert_eq!(result.unwrap()["changes"][field], 1);
        let db = base.join("history.sqlite");
        let mut batch =
            ImportBatch::open(&root, &db, [5; 32], &[], &scope.root_identity().unwrap()).unwrap();
        while batch.step().unwrap() {}
        assert_eq!(batch.report.new_versions, 2);
        drop(batch);
        let mut store = Store::open(&db, &root, [5; 32]).unwrap();
        let id = |name: &str| store.head(name).unwrap().unwrap().id;
        let (first, last) = (id(&old), id(&new));
        store.confirm_edge(first, last).unwrap();
        let rows = store.rows().unwrap();
        let linked = rows.iter().find(|r| r["id"] == last).unwrap();
        assert_eq!(linked["earlier"], first);
        assert_eq!(linked["link_basis"], "creator_assigned");
        check(case, linked, "historical_import");
        for live in [true, false] {
            let dir = base.join(if live { "live" } else { "rescan" });
            fs::create_dir(&dir).unwrap();
            let db = dir.with_extension("sqlite");
            let open = || Tracker::with_key(&dir, &db, &[], [4; 32]).unwrap();
            fs::write(dir.join(&old), &a).unwrap();
            let mut tracker = open();
            tracker.reconcile().unwrap();
            assert_eq!(tracker.rows().unwrap().len(), 1);
            if live {
                fs::write(dir.join(&old), &b).unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                while tracker.rows().unwrap().len() < 2 {
                    assert!(Instant::now() < deadline);
                    tracker.tick(Duration::from_millis(20)).unwrap();
                }
            } else {
                drop(tracker);
                fs::write(dir.join(&old), &b).unwrap();
                tracker = open();
                tracker.reconcile().unwrap();
            }
            let rows = tracker.rows().unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1]["previous"], rows[0]["id"]);
            check(
                case,
                &rows[1],
                if live { "local_snapshot" } else { "rescan" },
            );
        }
    }
}
