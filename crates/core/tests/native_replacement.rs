//! AT02 on a local macOS volume with real file notifications and synthetic
//! file bytes. Run explicitly with --ignored --nocapture --test-threads=1.
//! Never force reconciliation, inject events, or use an editor's private data.
#![cfg(target_os = "macos")]

#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
use hhh_core::{
    registry::supported_formats,
    store::{Head, Store},
    watch::Tracker,
};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [83; 32];
const A: &[u8] = b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n";
const B: &[u8] = b"[gd_scene format=3]\n[node name=\"B\" type=\"Node\"]\n";

struct Live {
    tracker: Tracker,
    store: Store,
    db: Connection,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Live {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("input");
        fs::create_dir(&root).unwrap();
        let file = base.join("history.sqlite");
        let tracker = Tracker::with_key(&root, &file, &[], KEY).unwrap();
        let store = Store::open(&file, &root, KEY).unwrap();
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        Self {
            tracker,
            store,
            db,
            root,
            _dir: dir,
        }
    }
    fn settle(&mut self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(2300) || self.tracker.pending() > 0 {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "observer did not settle"
            );
            self.tracker.tick(Duration::from_millis(40)).unwrap();
        }
        assert!(
            self.tracker.issues().is_empty(),
            "{:?}",
            self.tracker.issues()
        );
        assert_eq!(self.store.queue_status().unwrap().pending, 0);
    }
    fn read(&self, name: &str, expected: &[u8]) -> Head {
        let head = self
            .store
            .head(name)
            .unwrap()
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(
            head.hash,
            Sha256::digest(expected)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "wrong head for {name}"
        );
        head
    }
    fn previous(&self, id: i64) -> Option<i64> {
        self.db
            .query_row("SELECT previous FROM versions WHERE id=?", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }
    fn count(&self) -> usize {
        self.tracker.rows().unwrap().len()
    }
    fn replace(&self, name: &str, index: usize, data: &[u8]) {
        let tmp = self.root.join(format!("save-{index}.tmp"));
        fs::write(&tmp, data).unwrap();
        fs::rename(tmp, self.root.join(name)).unwrap();
    }
}

#[test]
#[ignore = "AT02 controlled macOS replacement and rebinding"]
fn controlled_return_and_same_bytes_followed_by_edit() {
    let mut live = Live::new();
    let first = "return.tscn";
    let same = "identical.tscn";
    for name in [first, same] {
        fs::write(live.root.join(name), A).unwrap();
    }
    live.settle();
    let original = live.read(first, A);
    let bound = live.read(same, A);
    assert_eq!(live.count(), 2);
    live.replace(first, 1, B);
    live.replace(same, 2, A);
    live.settle();
    let second = live.read(first, B);
    let rebound = live.read(same, A);
    eprintln!(
        "first replacement linked={} same bytes rebound={} rows={}",
        live.previous(second.id) == Some(original.id),
        rebound.id == bound.id && rebound.identity != bound.identity,
        live.count()
    );
    live.replace(first, 3, A);
    fs::write(live.root.join(same), B).unwrap();
    live.settle();
    let third = live.read(first, A);
    let edit = live.read(same, B);
    eprintln!(
        "return linked={} post-rebind edit linked={} rows={}",
        live.previous(third.id) == Some(second.id),
        live.previous(edit.id) == Some(bound.id),
        live.count()
    );
    assert_eq!(live.previous(original.id), None);
    assert_eq!(live.previous(second.id), Some(original.id));
    assert_eq!(live.previous(third.id), Some(second.id));
    assert_ne!(original.id, third.id);
    assert_eq!(bound.id, rebound.id);
    assert_ne!(bound.identity, rebound.identity);
    assert_eq!(edit.identity, rebound.identity);
    assert_eq!(live.previous(edit.id), Some(bound.id));
    assert_eq!(live.count(), 5);
}

#[test]
#[ignore = "AT02 macOS destructive and competing synthetic saves"]
fn recreation_copy_and_competing_arrivals_have_no_parent() {
    let mut live = Live::new();
    let recreated = "recreated.tscn";
    let source = "source.tscn";
    let copy = "copy.tscn";
    let competing = "competing.tscn";
    let unlinked = "unlinked.tscn";
    for name in [recreated, source, competing, unlinked] {
        fs::write(live.root.join(name), A).unwrap();
    }
    live.settle();
    let old = live.read(source, A);
    let removed = live.read(recreated, A);
    assert_eq!(live.count(), 4);
    fs::remove_file(live.root.join(recreated)).unwrap();
    live.settle();
    fs::write(live.root.join(recreated), B).unwrap();
    fs::copy(live.root.join(source), live.root.join(copy)).unwrap();
    fs::remove_file(live.root.join(unlinked)).unwrap();
    live.replace(unlinked, 1, B);
    // Neither intermediate generation gets a stable observation.
    live.replace(
        competing,
        2,
        b"[gd_scene format=3]\n[node name=\"middle\" type=\"Node\"]\n",
    );
    live.replace(competing, 3, B);
    live.settle();
    assert_eq!(live.read(source, A).id, old.id);
    assert_ne!(live.read(recreated, B).id, removed.id);
    assert_ne!(live.read(copy, A).id, old.id);
    for (name, bytes) in [(recreated, B), (copy, A), (unlinked, B), (competing, B)] {
        let head = live.read(name, bytes);
        assert_eq!(live.previous(head.id), None, "false parent for {name}");
    }
    assert_eq!(live.count(), 8);
}

// Synthetic format markers cover storage routing only. These small files are
// not evidence of a specific editor's saving behavior or parser completeness.
fn sample(dir: &Path, ext: &str, v: &str) -> Vec<u8> {
    let path = dir.join(format!("fixture.{ext}"));
    let prefix = match ext {
        "docx" => {
            fixture::write_docx(&path, v, "synthetic");
            return fs::read(path).unwrap();
        }
        "kra" | "xlsx" | "pptx" | "hwpx" => {
            let part = match ext {
                "kra" => "maindoc.xml",
                "xlsx" => "xl/workbook.xml",
                "pptx" => "ppt/presentation.xml",
                _ => "Contents/content.hpf",
            };
            fixture::write_parts(&path, &[("[Content_Types].xml", fixture::TYPES), (part, v)]);
            return fs::read(path).unwrap();
        }
        "psd" => {
            return [
                b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x01\0\0\0\x01\0\x08\0\x03".as_slice(),
                v.as_bytes(),
            ]
            .concat();
        }
        "ai" => "%PDF-1.7\n",
        "clip" => "CSFCHUNK",
        "dwg" => "AC1032",
        "blend" => "BLENDER-v405",
        "prproj" => "<?xml version=\"1.0\"?><PremiereData>",
        "rpp" => "<REAPER_PROJECT 0.1 \"7.0\"\n",
        "tscn" => "[gd_scene format=3]\n",
        _ => panic!("unknown extension {ext}"),
    };
    let end = if ext == "rpp" { ">\n" } else { "" };
    format!("{prefix}{v}\n{end}").into_bytes()
}

#[test]
#[ignore = "AT02 isolated macOS probe, separate from the 39-file burst gate"]
fn one_isolated_native_replacement_per_format() {
    let staging = tempfile::tempdir().unwrap();
    let mut linked = 0;
    let mut total = 0;
    for rule in supported_formats() {
        let ext = rule.extension;
        let name = format!("single.{ext}");
        let a = sample(staging.path(), ext, "a");
        let b = sample(staging.path(), ext, "b");
        let mut live = Live::new();
        fs::write(live.root.join(&name), &a).unwrap();
        live.settle();
        let before = live.read(&name, &a);
        live.replace(&name, 0, &b);
        live.settle();
        let after = live.read(&name, &b);
        assert_ne!(after.id, before.id);
        assert_ne!(after.identity, before.identity);
        assert_eq!(live.count(), 2);
        let parent = live.previous(after.id);
        assert!(parent.is_none() || parent == Some(before.id));
        let joined = parent == Some(before.id);
        eprintln!("isolated {ext} parent_linked={joined}");
        total += 1;
        linked += usize::from(joined);
    }
    eprintln!(
        "isolated correct final bytes={total}/13 linked={linked}/13 held={}",
        total - linked
    );
    assert_eq!(total, 13);
}

#[test]
#[ignore = "AT02 13 formats x 3 independent macOS targets, controlled burst"]
fn controlled_replacement_matrix() {
    let staging = tempfile::tempdir().unwrap();
    let mut cases = Vec::new();
    for rule in supported_formats() {
        for index in 0..3 {
            let ext = rule.extension;
            let content =
                ["start", "a", "b"].map(|v| sample(staging.path(), ext, &format!("{v}{index}")));
            cases.push((format!("item{index}.{ext}"), content));
        }
    }
    assert_eq!(cases.len(), 39);
    let mut live = Live::new();
    let mut prior: Vec<Head> = Vec::new();
    for (step, kind, state, expected_rows) in [
        (0, "initial", 0, 39),
        (1, "normal edit", 1, 78),
        (2, "same bytes", 1, 78),
        (3, "replacement", 2, 117),
        (4, "return", 1, 156),
        (5, "recreation", 2, 195),
    ] {
        if step == 5 {
            for (name, _) in &cases {
                fs::remove_file(live.root.join(name)).unwrap();
            }
            live.settle();
            assert_eq!(live.count(), 156);
        }
        for (index, (name, content)) in cases.iter().enumerate() {
            if (2..=4).contains(&step) {
                live.replace(name, step * cases.len() + index, &content[state]);
            } else {
                fs::write(live.root.join(name), &content[state]).unwrap();
            }
        }
        live.settle();
        let mut valid = 0;
        let mut next = Vec::new();
        for (index, (name, content)) in cases.iter().enumerate() {
            let head = live.read(name, &content[state]);
            let parent = live.previous(head.id);
            let matched = match step {
                0 => parent.is_none(),
                1 => parent == Some(prior[index].id) && head.identity == prior[index].identity,
                2 => head.id == prior[index].id && head.identity != prior[index].identity,
                3 | 4 => parent == Some(prior[index].id) && head.identity != prior[index].identity,
                5 => parent.is_none() && head.id != prior[index].id,
                _ => unreachable!(),
            };
            let revision = head.revision.expect("missing logical revision");
            assert_eq!(revision.number, if step == 5 { 1 } else { step as i64 + 1 });
            if step > 0 {
                assert_eq!(
                    revision.file_id == prior[index].revision.unwrap().file_id,
                    step != 5
                );
            }
            if !matched {
                eprintln!("failed {kind} {name}");
            }
            valid += usize::from(matched);
            next.push(head);
        }
        let rows = live.count();
        eprintln!("controlled {kind}: {valid}/39 rows={rows}");
        assert_eq!((valid, rows), (39, expected_rows));
        prior = next;
    }
}

#[test]
#[ignore = "AT02 fallback on macOS real notifications"]
fn conservative_mode_keeps_old_rows_and_skips_the_replacement_edge() {
    let mut live = Live::new();
    let name = "quiet.tscn";
    fs::write(live.root.join(name), A).unwrap();
    live.settle();
    let first = live.read(name, A);
    live.tracker.disable_replacement_links();
    live.replace(name, 1, B);
    live.settle();
    let second = live.read(name, B);
    assert_ne!(
        first.revision.unwrap().file_id,
        second.revision.unwrap().file_id
    );
    assert_eq!(live.previous(second.id), None);
    assert_eq!(live.count(), 2);
}

#[test]
#[ignore = "macOS editor temporary and backup sequences"]
fn editor_temp_and_blender_backup_keep_the_previous_version() {
    let mut live = Live::new();
    let cases = [
        ("a.tscn", ".a.tscn.123.craft_tmp", false),
        ("b.tscn", ".cadcraft-tmp-10", false),
        ("c.tscn", "c.tscn~", false),
        ("d.tscn", "work3.part", false),
        ("cube.blend", "cube.blend@", true),
        ("box.blend", "box.tmp", true),
        ("art.blend", "art.blend@", false),
        ("no.tscn", "other.tscn~", false),
    ];
    let bytes = |name: &str, first: bool| -> &[u8] {
        match (name.ends_with(".blend"), first) {
            (true, true) => b"BLENDER-v405old",
            (true, false) => b"BLENDER-v405new",
            (false, true) => A,
            (false, false) => B,
        }
    };
    for (name, _, _) in cases {
        fs::write(live.root.join(name), bytes(name, true)).unwrap();
    }
    live.settle();
    let heads = cases.map(|(name, _, _)| live.read(name, bytes(name, true)).id);
    for (name, temp, backup) in cases {
        let p = live.root.join(name);
        let t = live.root.join(temp);
        fs::write(&t, bytes(name, false)).unwrap();
        if backup {
            fs::rename(&p, p.with_extension("blend1")).unwrap();
        }
        fs::rename(t, p).unwrap();
    }
    live.settle();
    for ((name, _, _), head) in cases.into_iter().zip(heads) {
        let new = live.read(name, bytes(name, false));
        assert_eq!(
            live.previous(new.id),
            (name != "no.tscn").then_some(head),
            "{name}"
        );
    }
}
