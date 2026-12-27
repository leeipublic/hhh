//! Windows names only the folder when a folder moves, never the files in it.
#![cfg(windows)]
use hhh_core::{
    scope::Scope,
    store::{
        Store,
        catalog::{self, Policy, Query},
    },
    watch::Tracker,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[allow(dead_code)]
#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;

const KEY: [u8; 32] = [71; 32];

fn scene(path: &Path, name: &str) {
    fs::write(
        path,
        format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
    )
    .unwrap();
}
struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
    db: PathBuf,
}
impl Project {
    fn new(folders: &[&str]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        for folder in folders {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        Self {
            _temp: temp,
            root,
            db: base.join("history.sqlite"),
        }
    }
    fn at(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn scope(&self) -> Scope {
        Scope::new(&self.root, &[]).unwrap()
    }
    fn others(&self) {
        let policy = Some(Policy {
            enabled: true,
            skip: true,
        });
        let query = Query {
            policy,
            ..Default::default()
        };
        catalog::report(&self.db, &self.scope(), KEY, query).unwrap();
    }
    /// The desktop app's start: read everything first, then begin recording.
    fn prepare(&self) -> Tracker {
        let id = self.scope().root_identity().unwrap();
        let mut t =
            Tracker::start_selected_using(&self.root, &self.db, &[], &id, |_| Ok(KEY)).unwrap();
        t.prepare_recording().unwrap();
        prepared(&mut t);
        t
    }
    fn start(&self) -> Tracker {
        let mut t = self.prepare();
        t.activate_recording().unwrap();
        t.bind_session("one").unwrap();
        settle(&mut t);
        t
    }
    fn id(&self, name: &str) -> Option<i64> {
        let store = Store::open(&self.db, &self.root, KEY).unwrap();
        let name = name.replace('/', "\\");
        store.head(&name).unwrap().map(|head| head.id)
    }
    /// Other files, oldest first: (kind, path, earlier path, before, after).
    fn log(&self) -> Vec<(String, String, String, String, String)> {
        let text = |v: &Value| v.as_str().unwrap_or("-").replace('\\', "/");
        // Newest first, one page after the other.
        let mut found: Vec<Value> = Vec::new();
        loop {
            let query = Query {
                before: found.last().map(|r| r["seq"].as_i64().unwrap()),
                ..Default::default()
            };
            let mut report = catalog::report(&self.db, &self.scope(), KEY, query).unwrap();
            let page = report["rows"].as_array_mut().unwrap();
            if page.is_empty() {
                break;
            }
            found.append(page);
        }
        let mut rows: Vec<_> = found
            .iter()
            .map(|r| {
                assert_eq!(r["session"], "one", "{r}");
                (
                    text(&r["kind"]),
                    text(&r["path"]),
                    text(&r["from"]),
                    text(&r["before"]),
                    text(&r["after"]),
                )
            })
            .collect();
        rows.reverse();
        rows
    }
}
fn prepared(t: &mut Tracker) {
    let start = Instant::now();
    while !t.prepared() {
        assert!(start.elapsed() < Duration::from_secs(20));
        t.tick(Duration::from_millis(5)).unwrap();
    }
}
fn settle(t: &mut Tracker) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(2200) || t.pending() != 0 {
        assert!(start.elapsed() < Duration::from_secs(30));
        t.tick(Duration::from_millis(15)).unwrap();
    }
}

#[test]
fn a_moved_folder_keeps_one_history_for_every_document_below_it() {
    let p = Project::new(&["one/nested/deep", "sub"]);
    let names = ["a.tscn", "nested/b.tscn", "nested/deep/c.tscn"];
    for name in names {
        scene(&p.at("one").join(name), name);
    }
    let mut t = p.start();
    let ids = names.map(|name| p.id(&format!("one/{name}")).unwrap());
    // Same parent, another parent, then a folder in the middle.
    for (from, to) in [("one", "two"), ("two", "sub/three")] {
        fs::rename(p.at(from), p.at(to)).unwrap();
        settle(&mut t);
        assert!(t.location_changed(), "{to}");
        assert_eq!(
            names.map(|name| p.id(&format!("{to}/{name}"))),
            ids.map(Some)
        );
        assert_eq!(names.map(|name| p.id(&format!("{from}/{name}"))), [None; 3]);
        assert_eq!(t.rows().unwrap().len(), 3, "{to} added a baseline");
    }
    fs::rename(p.at("sub/three/nested"), p.at("sub/three/inner")).unwrap();
    settle(&mut t);
    assert_eq!(p.id("sub/three/inner/deep/c.tscn"), Some(ids[2]));
    assert_eq!(t.rows().unwrap().len(), 3);
    scene(&p.at("sub/three/inner/b.tscn"), "edited");
    settle(&mut t);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[3]["previous"], ids[1]);
    assert_eq!(rows[3]["record"]["observation"]["source"], "local_snapshot");
    drop(t);
    let again = p.start();
    assert_eq!(again.rows().unwrap(), rows);
}

#[test]
fn an_edit_right_before_or_after_the_move_follows_the_document_but_a_copy_does_not() {
    let p = Project::new(&["before"]);
    for name in ["late", "early"] {
        scene(&p.at(&format!("before/{name}.tscn")), "first");
    }
    let mut t = p.start();
    let ids = ["late", "early"].map(|n| p.id(&format!("before/{n}.tscn")).unwrap());
    scene(&p.at("before/early.tscn"), "edited early");
    fs::rename(p.at("before"), p.at("after")).unwrap();
    scene(&p.at("after/late.tscn"), "edited late");
    settle(&mut t);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 4, "{rows:?}");
    for (name, id) in ["late", "early"].iter().zip(ids) {
        let now = p.id(&format!("after/{name}.tscn")).unwrap();
        let row = rows.iter().find(|r| r["id"] == now).unwrap();
        assert_eq!(row["previous"], id, "{name}");
    }
    assert!(t.location_changed());
    // The old name now belongs to another folder with copies.
    fs::create_dir(p.at("before")).unwrap();
    fs::copy(p.at("after/late.tscn"), p.at("before/late.tscn")).unwrap();
    settle(&mut t);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows[4]["previous"].is_null());
    assert!(!t.location_changed());
    // Moved away and replaced at once: nothing may follow the new folder.
    fs::rename(p.at("after"), p.at("other")).unwrap();
    fs::create_dir(p.at("after")).unwrap();
    scene(&p.at("after/late.tscn"), "unrelated");
    settle(&mut t);
    let rows = t.rows().unwrap();
    let head = p.id("after/late.tscn").unwrap();
    let row = rows.iter().find(|r| r["id"] == head).unwrap();
    assert!(row["previous"].is_null(), "{row}");
}

#[test]
fn a_replaced_inner_folder_disqualifies_the_whole_move() {
    let p = Project::new(&["before/nested"]);
    scene(&p.at("before/nested/x.tscn"), "original");
    let mut t = p.start();
    let away = p.db.with_file_name("detached");
    fs::rename(p.at("before"), p.at("after")).unwrap();
    fs::rename(p.at("after/nested"), &away).unwrap();
    fs::create_dir(p.at("after/nested")).unwrap();
    fs::rename(away.join("x.tscn"), p.at("after/nested/x.tscn")).unwrap();
    settle(&mut t);
    assert!(!t.location_changed());
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[1]["previous"].is_null());
}

#[test]
fn a_folder_moved_before_recording_starts_leaves_no_entry_at_the_old_place() {
    let p = Project::new(&["old", "gone"]);
    scene(&p.at("old/a.tscn"), "a");
    scene(&p.at("gone/b.tscn"), "b");
    let mut t = p.prepare();
    fs::rename(p.at("old"), p.at("new")).unwrap();
    fs::rename(p.at("gone"), p.db.with_file_name("outside")).unwrap();
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        t.tick(Duration::from_millis(15)).unwrap();
    }
    prepared(&mut t);
    t.activate_recording().unwrap();
    settle(&mut t);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["relative"], r"new\a.tscn");
}

#[test]
fn other_files_follow_a_moved_folder_and_a_rename_save_is_one_change() {
    let p = Project::new(&["one/nested", "sub"]);
    fs::write(p.at("one/a.txt"), "aaa").unwrap();
    fs::write(p.at("one/nested/b.bin"), "bbbbb").unwrap();
    p.others();
    let mut t = p.start();
    let row = |kind: &str, path: &str, from: &str, before: &str, after: &str| {
        [kind, path, from, before, after].map(str::to_owned).into()
    };
    let sorted = |mut rows: Vec<_>| {
        rows.sort();
        rows
    };
    for (from, to) in [("one", "two"), ("two", "sub/three")] {
        let seen = p.log().len();
        fs::rename(p.at(from), p.at(to)).unwrap();
        settle(&mut t);
        assert_eq!(
            sorted(p.log().split_off(seen)),
            [
                row(
                    "moved",
                    &format!("{to}/a.txt"),
                    &format!("{from}/a.txt"),
                    "3",
                    "3"
                ),
                row(
                    "moved",
                    &format!("{to}/nested/b.bin"),
                    &format!("{from}/nested/b.bin"),
                    "5",
                    "5"
                ),
            ]
        );
    }
    let seen = p.log().len();
    let file = p.at("sub/three/a.txt");
    fs::write(p.at("sub/three/a.txt.tmp"), "aaaa").unwrap();
    fs::rename(p.at("sub/three/a.txt.tmp"), &file).unwrap();
    settle(&mut t);
    assert_eq!(
        p.log().split_off(seen),
        [row("changed", "sub/three/a.txt", "-", "3", "4")]
    );
    // Saved, and the folder renamed before the save was read.
    let seen_before = p.log().len();
    fs::write(p.at("sub/three/nested/b.bin"), "bbbbbbb").unwrap();
    fs::rename(p.at("sub/three/nested"), p.at("sub/three/inner")).unwrap();
    settle(&mut t);
    assert_eq!(
        p.log().split_off(seen_before),
        [row(
            "changed",
            "sub/three/inner/b.bin",
            "sub/three/nested/b.bin",
            "5",
            "7"
        )]
    );
    // Saved again in the new place while that is being worked out.
    fs::write(p.at("sub/three/inner/b.bin"), "b").unwrap();
    fs::rename(p.at("sub/three/inner"), p.at("sub/three/last")).unwrap();
    let until = Instant::now() + Duration::from_millis(100);
    while Instant::now() < until {
        t.tick(Duration::from_millis(5)).unwrap();
    }
    fs::write(p.at("sub/three/last/b.bin"), "bb").unwrap();
    settle(&mut t);
    assert_eq!(
        p.log().split_off(seen_before + 1),
        [row(
            "changed",
            "sub/three/last/b.bin",
            "sub/three/inner/b.bin",
            "7",
            "2"
        )]
    );
    let seen = seen + 2;
    // Removing it and writing a new file under the name stays two events.
    fs::remove_file(&file).unwrap();
    fs::write(&file, "aaaaaa").unwrap();
    settle(&mut t);
    let kinds: Vec<_> = p.log().split_off(seen + 1);
    assert_eq!(
        kinds,
        [
            row("deleted", "sub/three/a.txt", "-", "4", "0"),
            row("added", "sub/three/a.txt", "-", "0", "6")
        ]
    );
}

#[test]
fn hundreds_of_new_folders_and_a_vanished_one_leave_no_gap() {
    let p = Project::new(&[]);
    let mut t = p.start();
    for i in 0..400 {
        let folder = p.at(&format!("d{i}"));
        fs::create_dir(&folder).unwrap();
        if i % 40 == 0 {
            scene(&folder.join("a.tscn"), &i.to_string());
        }
    }
    fs::create_dir(p.at("short")).unwrap();
    let until = Instant::now() + Duration::from_millis(120);
    while Instant::now() < until {
        t.tick(Duration::from_millis(5)).unwrap();
    }
    fs::rename(p.at("short"), p.db.with_file_name("short")).unwrap();
    settle(&mut t);
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 10);
    for row in rows {
        assert_eq!(row["record"]["observation"]["source"], "local_snapshot");
    }
    assert!(t.issues().is_empty(), "{:?}", t.issues());
}

fn previous(t: &Tracker, id: i64) -> Option<i64> {
    let rows = t.rows().unwrap();
    rows.iter().find(|r| r["id"] == id).unwrap()["previous"].as_i64()
}

#[test]
fn a_copy_made_at_the_old_name_at_once_does_not_take_over_the_history() {
    let p = Project::new(&["a", "c"]);
    for name in ["a/x.tscn", "c/x.tscn"] {
        scene(&p.at(name), name);
    }
    let mut t = p.start();
    let ids = ["a/x.tscn", "c/x.tscn"].map(|n| p.id(n));
    for (from, to) in [("a", "b"), ("c", "d")] {
        fs::rename(p.at(from), p.at(to)).unwrap();
        fs::create_dir(p.at(from)).unwrap();
        fs::copy(p.at(to).join("x.tscn"), p.at(from).join("x.tscn")).unwrap();
    }
    fs::rename(p.at("d"), p.at("e")).unwrap();
    settle(&mut t);
    for name in ["a/x.tscn", "c/x.tscn"] {
        scene(&p.at(name), "edited copy");
    }
    settle(&mut t);
    for (name, original) in ["a/x.tscn", "c/x.tscn"].iter().zip(ids) {
        let mut id = p.id(name);
        while let Some(at) = id {
            assert_ne!(Some(at), original, "{name} continues the original");
            id = previous(&t, at);
        }
    }
}

#[test]
fn a_document_replaced_right_before_the_move_does_not_split_the_others() {
    let p = Project::new(&["a"]);
    for name in ["a/x.tscn", "a/y.tscn", "a/z.tscn"] {
        scene(&p.at(name), name);
    }
    let mut t = p.start();
    let ids = ["a/y.tscn", "a/z.tscn"].map(|n| p.id(n));
    scene(&p.at("a/x.tmp"), "saved");
    fs::rename(p.at("a/x.tmp"), p.at("a/x.tscn")).unwrap();
    fs::rename(p.at("a"), p.at("b")).unwrap();
    settle(&mut t);
    assert_eq!(["b/y.tscn", "b/z.tscn"].map(|n| p.id(n)), ids);
    assert_eq!(t.rows().unwrap().len(), 4);
    assert!(p.id("b/x.tscn").is_some());
    // The same right after the move, while another file is held for a moment.
    fs::rename(p.at("b"), p.at("c")).unwrap();
    scene(&p.at("c/x.tmp"), "saved again");
    fs::rename(p.at("c/x.tmp"), p.at("c/x.tscn")).unwrap();
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        let mut open = fs::OpenOptions::new();
        open.read(true)
            .share_mode(0)
            .open(p.at("c/z.tscn"))
            .unwrap()
    };
    let until = Instant::now() + Duration::from_millis(250);
    while Instant::now() < until {
        t.tick(Duration::from_millis(5)).unwrap();
    }
    drop(file);
    settle(&mut t);
    assert_eq!(["c/y.tscn", "c/z.tscn"].map(|n| p.id(n)), ids);
    assert_eq!(t.rows().unwrap().len(), 5);
}

#[test]
fn a_save_in_the_new_folder_waits_for_a_move_that_is_still_blocked() {
    use std::os::windows::fs::OpenOptionsExt;
    let p = Project::new(&["a"]);
    for name in ["a/x.tscn", "a/y.tscn"] {
        scene(&p.at(name), name);
    }
    fixture::write_docx(&p.at("a/d.docx"), "first", "synthetic");
    let mut t = p.start();
    let ids = ["a/x.tscn", "a/y.tscn", "a/d.docx"].map(|n| p.id(n));
    fs::rename(p.at("a"), p.at("b")).unwrap();
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(p.at("b/y.tscn"))
        .unwrap();
    fixture::write_docx(&p.at("b/d.docx"), "second", "synthetic");
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        t.tick(Duration::from_millis(5)).unwrap();
    }
    drop(file);
    settle(&mut t);
    assert_eq!(["b/x.tscn", "b/y.tscn"].map(|n| p.id(n)), [ids[0], ids[1]]);
    let now = p.id("b/d.docx").unwrap();
    assert_eq!(previous(&t, now), ids[2]);
    assert_eq!(t.rows().unwrap().len(), 4);
}

/// Several renames can be on disk before the first notice is read.
#[test]
fn quick_renames_of_a_folder_and_one_inside_it_keep_every_history() {
    let p = Project::new(&["a/n", "c/n", "e/n"]);
    for folder in ["a", "c", "e"] {
        scene(&p.at(folder).join("top.tscn"), &format!("{folder} top"));
        scene(&p.at(folder).join("n/x.tscn"), &format!("{folder} x"));
    }
    let mut t = p.start();
    let id = |name: &str| p.id(name);
    let before =
        ["a", "c", "e"].map(|f| [id(&format!("{f}/top.tscn")), id(&format!("{f}/n/x.tscn"))]);
    fs::rename(p.at("a"), p.at("b")).unwrap();
    fs::rename(p.at("b/n"), p.at("b/m")).unwrap();
    fs::rename(p.at("c/n"), p.at("c/m")).unwrap();
    fs::rename(p.at("c"), p.at("d")).unwrap();
    fs::rename(p.at("e"), p.at("f")).unwrap();
    fs::rename(p.at("f"), p.at("g")).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 6, "a history was split");
    for (to, inner, old) in [("b", "m", 0), ("d", "m", 1), ("g", "n", 2)] {
        let now = [
            id(&format!("{to}/top.tscn")),
            id(&format!("{to}/{inner}/x.tscn")),
        ];
        assert_eq!(now, before[old], "{to}");
    }
}

#[test]
fn a_file_held_open_during_the_move_neither_stops_recording_nor_splits_the_folder() {
    use std::os::windows::fs::OpenOptionsExt;
    let p = Project::new(&["a", "c"]);
    for name in ["a/x.tscn", "a/y.tscn", "c/z.tscn"] {
        scene(&p.at(name), name);
    }
    let mut t = p.start();
    let ids = ["a/x.tscn", "a/y.tscn"].map(|n| p.id(n));
    let hold = |name: &str| {
        let start = Instant::now();
        loop {
            match fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(p.at(name))
            {
                Ok(file) => return file,
                Err(_) => assert!(start.elapsed() < Duration::from_secs(5)),
            }
        }
    };
    fs::rename(p.at("a"), p.at("b")).unwrap();
    let file = hold("b/x.tscn");
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        t.tick(Duration::from_millis(5)).unwrap();
    }
    drop(file);
    settle(&mut t);
    assert_eq!(["b/x.tscn", "b/y.tscn"].map(|n| p.id(n)), ids);
    // Held for longer than a move can wait: a new history, but no error.
    fs::rename(p.at("c"), p.at("d")).unwrap();
    let file = hold("d/z.tscn");
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        t.tick(Duration::from_millis(5)).unwrap();
    }
    drop(file);
    settle(&mut t);
    assert!(p.id("d/z.tscn").is_some());
}

#[test]
fn a_copy_put_where_a_folder_was_does_not_take_over_its_history() {
    let p = Project::new(&["a", "c"]);
    for name in ["a/x.tscn", "c/x.tscn"] {
        scene(&p.at(name), name);
    }
    let mut t = p.start();
    let away = p.db.with_file_name("away");
    // Left the project; identical bytes come back as other files.
    fs::rename(p.at("a"), &away).unwrap();
    settle(&mut t);
    fs::create_dir(p.at("a")).unwrap();
    fs::copy(away.join("x.tscn"), p.at("a/x.tscn")).unwrap();
    settle(&mut t);
    scene(&p.at("a/x.tscn"), "edited copy");
    // Left and came back as the same files.
    let out = p.db.with_file_name("out");
    fs::rename(p.at("c"), &out).unwrap();
    settle(&mut t);
    fs::rename(&out, p.at("c")).unwrap();
    settle(&mut t);
    scene(&p.at("c/x.tscn"), "edited original");
    settle(&mut t);
    let rows = t.rows().unwrap();
    let chain = |name: &str| {
        let mut id = p.id(name);
        let mut n = 0;
        while let Some(at) = id {
            n += 1;
            id = previous(&t, at);
        }
        n
    };
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert_eq!(chain("a/x.tscn"), 2);
    assert_eq!(chain("c/x.tscn"), 2);
}

#[test]
fn a_new_document_saved_right_before_its_folder_moves_is_still_a_live_save() {
    let p = Project::new(&["a", "plain"]);
    scene(&p.at("a/old.tscn"), "old");
    let mut t = p.start();
    scene(&p.at("a/new.tscn"), "new");
    scene(&p.at("plain/first.tscn"), "first");
    let until = Instant::now() + Duration::from_millis(100);
    while Instant::now() < until {
        t.tick(Duration::from_millis(5)).unwrap();
    }
    fs::rename(p.at("a"), p.at("b")).unwrap();
    fs::rename(p.at("plain"), p.at("moved")).unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1800) || t.pending() != 0 {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "a job waits at the old place"
        );
        t.tick(Duration::from_millis(5)).unwrap();
    }
    let rows = t.rows().unwrap();
    assert_eq!(rows.len(), 3);
    let new = p.id("b/new.tscn").unwrap();
    let row = rows.iter().find(|r| r["id"] == new).unwrap();
    assert_eq!(row["record"]["observation"]["source"], "local_snapshot");
    assert!(p.id("moved/first.tscn").is_some());
}

#[test]
fn many_folders_deleted_at_once_do_not_hide_the_next_move() {
    let p = Project::new(&["keep"]);
    for i in 0..24 {
        fs::create_dir(p.at(&format!("d{i}"))).unwrap();
        scene(&p.at(&format!("d{i}/a.tscn")), &i.to_string());
    }
    scene(&p.at("keep/a.tscn"), "keep");
    let mut t = p.start();
    let id = p.id("keep/a.tscn");
    for i in 0..24 {
        fs::remove_dir_all(p.at(&format!("d{i}"))).unwrap();
    }
    fs::rename(p.at("keep"), p.at("kept")).unwrap();
    settle(&mut t);
    assert_eq!(p.id("kept/a.tscn"), id);
}

#[test]
fn many_other_files_saved_right_before_their_folder_is_renamed_are_not_deleted() {
    const FILES: usize = 1500;
    let p = Project::new(&["one"]);
    for i in 0..FILES {
        fs::write(p.at(&format!("one/{i}.bin")), "aaa").unwrap();
    }
    p.others();
    let mut t = p.start();
    for i in 0..FILES {
        fs::write(p.at(&format!("one/{i}.bin")), "bbbbb").unwrap();
    }
    fs::rename(p.at("one"), p.at("two")).unwrap();
    let start = Instant::now();
    let (mut logged, mut since) = (0, start);
    // Until nothing was added for a while.
    while logged < FILES || since.elapsed() < Duration::from_secs(4) {
        assert!(start.elapsed() < Duration::from_secs(90), "{logged}");
        let next = Instant::now() + Duration::from_millis(500);
        while Instant::now() < next {
            t.tick(Duration::from_millis(5)).unwrap();
        }
        let report = catalog::report(&p.db, &p.scope(), KEY, Query::default()).unwrap();
        let totals = report["totals"].as_object().unwrap();
        let now = totals.values().map(|n| n.as_u64().unwrap() as usize).sum();
        if now != logged {
            (logged, since) = (now, Instant::now());
        }
    }
    let rows = p.log();
    assert_eq!(rows.len(), logged);
    let wrong: Vec<_> = rows
        .iter()
        .filter(|r| !["moved", "changed"].contains(&r.0.as_str()) || !r.1.starts_with("two/"))
        .take(5)
        .collect();
    assert!(wrong.is_empty(), "{} rows, {wrong:?}", rows.len());
    let paths: std::collections::BTreeSet<_> = rows.iter().map(|r| &r.1).collect();
    assert_eq!((paths.len(), rows.len()), (FILES, FILES));
}

#[test]
fn an_other_file_made_again_after_its_folder_was_deleted_is_a_new_file() {
    // Before, while and after the deletion is being worked out.
    for wait in [100, 700, 1100, 2600] {
        let p = Project::new(&["out"]);
        fs::write(p.at("out/b.bin"), "bbbb").unwrap();
        p.others();
        let mut t = p.start();
        fs::remove_dir_all(p.at("out")).unwrap();
        let until = Instant::now() + Duration::from_millis(wait);
        while Instant::now() < until {
            t.tick(Duration::from_millis(5)).unwrap();
        }
        fs::create_dir(p.at("out")).unwrap();
        fs::write(p.at("out/b.bin"), "cc").unwrap();
        settle(&mut t);
        let rows = p.log();
        let rows: Vec<_> = rows
            .iter()
            .map(|r| [&r.0, &r.1, &r.2, &r.3, &r.4].map(String::as_str))
            .collect();
        assert_eq!(
            rows,
            [
                ["deleted", "out/b.bin", "-", "4", "0"],
                ["added", "out/b.bin", "-", "0", "2"],
            ],
            "after {wait} ms"
        );
    }
}

#[test]
fn other_files_keep_true_sizes_and_origins_across_folder_changes() {
    let p = Project::new(&["one", "gone"]);
    fs::write(p.at("one/x.txt"), "xxx").unwrap();
    fs::write(p.at("gone/g.txt"), "gggg").unwrap();
    fs::write(p.at("report.txt"), "rr").unwrap();
    fs::write(p.at("draft.txt"), "ddddd").unwrap();
    p.others();
    let mut t = p.prepare();
    // Renamed while nothing is recorded yet.
    fs::rename(p.at("one"), p.at("two")).unwrap();
    let until = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < until {
        t.tick(Duration::from_millis(15)).unwrap();
    }
    prepared(&mut t);
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    settle(&mut t);
    let row = |kind: &str, path: &str, from: &str, before: &str, after: &str| {
        [kind, path, from, before, after].map(str::to_owned).into()
    };
    let mut seen = p.log().len();
    let mut next = |t: &mut Tracker| {
        settle(t);
        let mut rows = p.log().split_off(seen);
        seen += rows.len();
        rows.sort();
        rows
    };
    fs::write(p.at("two/x.txt"), "xxxxxxxxxx").unwrap();
    assert_eq!(next(&mut t), [row("changed", "two/x.txt", "-", "3", "10")]);
    fs::rename(p.at("two"), p.at("three")).unwrap();
    assert_eq!(
        next(&mut t),
        [row("moved", "three/x.txt", "two/x.txt", "10", "10")]
    );
    // One recorded file takes the name of another.
    fs::rename(p.at("draft.txt"), p.at("report.txt")).unwrap();
    assert_eq!(
        next(&mut t),
        [
            row("deleted", "report.txt", "-", "2", "0"),
            row("moved", "report.txt", "draft.txt", "5", "5"),
        ]
    );
    fs::remove_dir_all(p.at("gone")).unwrap();
    assert_eq!(next(&mut t), [row("deleted", "gone/g.txt", "-", "4", "0")]);
}

#[test]
fn rename_spelling_keeps_independent_ntfs_documents_and_their_next_edits() {
    // Two spellings of the same syllable can coexist as independent NTFS
    // names. Moving either one must leave the other and its history alone.
    let p = Project::new(&["Studio", "한", "한"]);
    let before = [
        "Scene.tscn",
        "Studio/한.tscn",
        "Studio/한.tscn",
        "한.tscn",
        "한.tscn",
        "한/a.tscn",
        "한/a.tscn",
    ];
    for name in before {
        scene(&p.at(name), name);
    }
    let mut t = p.start();
    let ids = before.map(|name| p.id(name).unwrap());
    assert_eq!(t.rows().unwrap().len(), ids.len());
    for (from, to) in [
        ("Scene.tscn", "scene.tscn"),
        ("Studio", "studio"),
        ("한.tscn", "renamed.tscn"),
        ("한", "renamed"),
    ] {
        fs::rename(p.at(from), p.at(to)).unwrap();
        settle(&mut t);
        assert!(t.location_changed(), "{to}");
        assert_eq!(t.rows().unwrap().len(), ids.len(), "{to}");
    }
    let after = [
        "scene.tscn",
        "studio/한.tscn",
        "studio/한.tscn",
        "renamed.tscn",
        "한.tscn",
        "한/a.tscn",
        "renamed/a.tscn",
    ];
    for ((old, new), id) in before.into_iter().zip(after).zip(ids) {
        if old != new {
            assert_eq!(p.id(old), None);
        }
        assert_eq!(p.id(new), Some(id), "{new}");
        scene(&p.at(new), "edited");
    }
    settle(&mut t);
    for (name, id) in after.into_iter().zip(ids) {
        assert_eq!(previous(&t, p.id(name).unwrap()), Some(id), "{name}");
    }
    let history = t.rows().unwrap();
    assert_eq!(history.len(), ids.len() * 2);
    drop(t);
    assert_eq!(p.start().rows().unwrap(), history);
}
