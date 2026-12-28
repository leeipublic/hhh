//! Saves of many files at once, with the list of other files in use.
#![cfg(windows)]
use hhh_core::{
    scope::Scope,
    store::catalog::{self, Policy, Query},
    watch::Tracker,
};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
const KEY: [u8; 32] = [61; 32];

/// Longer than any connection waits for a lock.
const HELD: Duration = Duration::from_secs(6);

fn list_other_files(db: &Path, root: &Path) {
    let policy = Some(Policy {
        enabled: true,
        skip: true,
    });
    let query = Query {
        policy,
        ..Default::default()
    };
    catalog::report(db, &Scope::new(root, &[]).unwrap(), KEY, query).unwrap();
}

/// The list of other files is written by its own thread. The observer must not
/// wait for that thread's disk, or it misses the saves of every file.
#[test]
fn a_busy_list_of_other_files_never_stops_the_observer() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    let mut t = record(&db, &root);
    let end = Instant::now() + Duration::from_secs(20);
    while t.pending() > 0 || t.inventory().unwrap()["pending"] == true {
        assert!(Instant::now() < end);
        t.tick(Duration::from_millis(10)).unwrap();
    }
    let busy = rusqlite::Connection::open(db.with_extension("activity-index")).unwrap();
    busy.execute_batch("BEGIN EXCLUSIVE").unwrap();
    fs::write(root.join("a.ai"), b"%PDF-1.7\n%1\n").unwrap();
    // Noting this one after its version is stored must not need the lock.
    fs::write(root.join("b.tscn"), b"[gd_scene format=3]\n").unwrap();
    let start = Instant::now();
    let mut longest = Duration::ZERO;
    let mut held = Some(busy);
    while t.rows().unwrap().len() < 2 || held.is_some() {
        assert!(start.elapsed() < Duration::from_secs(20));
        if start.elapsed() >= HELD {
            held = None;
        }
        let call = Instant::now();
        t.tick(Duration::from_millis(10)).unwrap();
        longest = longest.max(call.elapsed());
    }
    // The thread that lists other files is still at work.
    let end = Instant::now() + Duration::from_secs(20);
    while t.inventory().unwrap()["pending"] == true {
        assert!(Instant::now() < end);
        t.tick(Duration::from_millis(10)).unwrap();
    }
    // Far more than one slow disk sync, far less than the lock lasted.
    assert!(longest < HELD * 3 / 5, "stopped for {longest:?}");
}

fn record(db: &Path, root: &Path) -> Tracker {
    let id = Scope::new(root, &[]).unwrap().root_identity().unwrap();
    let mut t = Tracker::start_selected_using(root, db, &[], &id, |_| Ok(KEY)).unwrap();
    t.prepare_recording().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while !t.prepared() {
        assert!(Instant::now() < end);
        t.tick(Duration::from_millis(5)).unwrap();
    }
    t.activate_recording().unwrap();
    t.bind_session("one").unwrap();
    t
}

/// Every commit in the header of a database that keeps a rollback journal.
fn commits(db: &Path) -> u32 {
    let bytes = fs::read(db).unwrap();
    u32::from_be_bytes(bytes[24..28].try_into().unwrap())
}

/// One disk sync per file made the last files of a burst wait until the next
/// save had overwritten them.
#[test]
fn files_saved_together_share_the_commits_of_their_list() {
    const FILES: usize = 40;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    let scope = Scope::new(&root, &[]).unwrap();
    let mut t = record(&db, &root);
    let end = Instant::now() + Duration::from_secs(30);
    let settle = |t: &mut Tracker| {
        let quiet = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < quiet || t.pending() > 0 || t.inventory().unwrap()["pending"] == true
        {
            assert!(Instant::now() < end);
            t.tick(Duration::from_millis(10)).unwrap();
        }
    };
    settle(&mut t);
    let files = [
        db.with_extension("activity-index"),
        db.with_extension("inventory"),
    ];
    let mut before = files.each_ref().map(|f| commits(f));
    for round in 1..=2 {
        for n in 0..FILES {
            fs::write(root.join(format!("{n}.wav")), vec![b'a'; n + round]).unwrap();
            let scene = format!("[gd_scene format=3]\n[node name=\"{round}\" type=\"Node\"]\n");
            fs::write(root.join(format!("{n}.tscn")), scene).unwrap();
        }
        settle(&mut t);
        let now = files.each_ref().map(|f| commits(f));
        // One commit for each file and each note would be twice the files.
        // Notes follow the versions, so a slow disk spreads them more.
        for (n, limit) in [FILES / 2, FILES * 3 / 2].into_iter().enumerate() {
            let used = now[n] - before[n];
            assert!(used < limit as u32, "{used} commits in round {round}");
        }
        before = now;
    }
    // Sharing a commit loses nothing.
    let report = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(report["totals"]["added"], FILES as u64);
    assert_eq!(report["totals"]["changed"], FILES as u64);
    assert_eq!(t.rows().unwrap().len(), 2 * FILES);
}

/// A burst of deletions must not wait for one disk sync per name.
#[test]
fn files_deleted_together_share_catalog_commits() {
    const FILES: usize = 40;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    for n in 0..FILES {
        fs::write(root.join(format!("{n}.wav")), b"old").unwrap();
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let mut t = record(&db, &root);
    let index = db.with_extension("activity-index");
    let before = commits(&index);
    for n in 0..FILES {
        fs::remove_file(root.join(format!("{n}.wav"))).unwrap();
    }
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(10));
        t.tick(Duration::from_millis(10)).unwrap();
        if start.elapsed() > Duration::from_millis(800) && t.inventory().unwrap()["pending"] != true
        {
            let report = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
            if report["totals"]["deleted"] == FILES as u64 {
                break;
            }
        }
    }
    let used = commits(&index) - before;
    eprintln!("{FILES} deletions in {used} commits, {:?}", start.elapsed());
    assert!(used < FILES as u32 / 2);
}

/// A program that keeps writing files must not hold back what was deleted.
#[test]
fn deleted_files_are_listed_while_others_keep_being_saved() {
    const FILES: usize = 40;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    for n in 0..FILES {
        fs::write(root.join(format!("{n}.wav")), b"old").unwrap();
    }
    let mut t = record(&db, &root);
    for n in 0..FILES {
        fs::remove_file(root.join(format!("{n}.wav"))).unwrap();
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let start = Instant::now();
    let mut listed = 0;
    for n in 0.. {
        fs::write(root.join(format!("new{n}.wav")), b"new").unwrap();
        t.tick(Duration::from_millis(10)).unwrap();
        if n % 32 == 0 {
            let query = Query {
                kind: Some("deleted".into()),
                ..Default::default()
            };
            let report = catalog::report(&db, &scope, KEY, query).unwrap();
            listed = report["rows"].as_array().unwrap().len();
        }
        if listed == FILES || start.elapsed() > Duration::from_secs(10) {
            break;
        }
    }
    assert_eq!(listed, FILES);
}

/// Large files are never read, but each still has to be compared under its
/// new name before the old name is judged, however many are waiting.
#[test]
fn many_large_files_renamed_at_once_are_moves() {
    const FILES: usize = 40;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    for n in 0..FILES {
        let file = fs::File::create(root.join(format!("a{n}.wav"))).unwrap();
        file.set_len(17 << 20).unwrap();
    }
    let mut t = record(&db, &root);
    for n in 0..FILES {
        let (from, to) = (format!("a{n}.wav"), format!("b{n}.wav"));
        fs::rename(root.join(from), root.join(to)).unwrap();
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) || t.inventory().unwrap()["pending"] == true {
        assert!(start.elapsed() < Duration::from_secs(30));
        t.tick(Duration::from_millis(10)).unwrap();
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let report = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    assert_eq!(report["totals"], serde_json::json!({ "moved": FILES }));
}

/// A write to the separate list can lock its settings longer than a version
/// lasts. The optional comparison must not tie up both live readers while
/// that happens. The next save replaces the first even if it was never seen.
#[test]
fn busy_optional_settings_do_not_cost_an_intermediate_save() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    // A previously selected format might have been revoked. If the list
    // cannot be checked now, its earlier answer must not be reused.
    catalog::report(
        &db,
        &Scope::new(&root, &[]).unwrap(),
        KEY,
        Query {
            local: Some(catalog::LocalPolicy {
                formats: ["ai", "clip", "dwg", "blend", "prproj", "rpp"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let mut t = record(&db, &root);
    let idle = |t: &mut Tracker| {
        let end = Instant::now() + Duration::from_secs(30);
        while t.pending() > 0 || t.inventory().unwrap()["pending"] == true {
            assert!(Instant::now() < end);
            t.tick_batch(Duration::from_millis(10)).unwrap();
        }
    };
    idle(&mut t);
    let busy = rusqlite::Connection::open(db.with_extension("activity-index")).unwrap();
    busy.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let save = |n| {
        for (ext, data) in [
            ("ai", format!("%PDF-1.7\n%{n}\n")),
            ("clip", format!("CSFCHUNK{n}")),
            ("dwg", format!("AC1032{n}")),
            ("blend", format!("BLENDER-v405{n}")),
            (
                "prproj",
                format!("<PremiereData><Project>{n}</Project></PremiereData>"),
            ),
            (
                "rpp",
                format!("<REAPER_PROJECT 0.1 \"7.0\"\n  TEMPO {n} 4 4\n>\n"),
            ),
        ] {
            fs::write(root.join(format!("편집.{ext}")), data).unwrap();
        }
    };
    save(1);
    let start = Instant::now();
    let mut delivered = Vec::new();
    while start.elapsed() < Duration::from_secs(2) {
        delivered.extend(t.tick_batch(Duration::from_millis(10)).unwrap());
    }
    let first = t.rows().unwrap();
    assert_eq!(first.len(), 6);
    assert!(first.iter().all(|row| row.get("detail_v2").is_none()));
    save(2);
    drop(busy);
    while start.elapsed() < Duration::from_secs(3) || t.pending() > 0 {
        assert!(start.elapsed() < Duration::from_secs(30));
        delivered.extend(t.tick_batch(Duration::from_millis(10)).unwrap());
    }
    idle(&mut t);
    assert_eq!(delivered.len(), 12);
    assert_eq!(t.rows().unwrap().len(), 12);
}

/// A slow ReplaceFile can leave a name empty longer than an ordinary unlink.
/// A fresh file created at a vacated name and a real deletion are not saves.
#[test]
fn a_slow_replacement_does_not_invent_or_hide_a_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    let saved = root.join("saved.wav");
    let reused = root.join("reused.wav");
    let deleted = root.join("deleted.wav");
    let native = root.join("native.wav");
    for path in [&saved, &reused, &deleted, &native] {
        fs::write(path, b"before").unwrap();
    }
    let mut t = record(&db, &root);
    let tick = |t: &mut Tracker, ms| {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            t.tick_batch(Duration::from_millis(5)).unwrap();
        }
    };
    let new = root.join("new.tmp");
    fs::write(&new, b"after").unwrap();
    fs::rename(&saved, root.join("old.tmp")).unwrap();
    tick(&mut t, 550);
    fs::rename(&new, &saved).unwrap();
    // A reserved Windows backup can be held inside ReplaceFile itself.
    let backup = root.join("native.wav~RF1234.TMP");
    fs::write(&new, b"after").unwrap();
    drop(fs::File::create_new(&backup).unwrap());
    fs::remove_file(&backup).unwrap();
    fs::rename(&native, &backup).unwrap();
    tick(&mut t, 1200);
    fs::rename(&new, &native).unwrap();
    fs::remove_file(&backup).unwrap();
    fs::rename(&reused, root.join("other.tmp")).unwrap();
    tick(&mut t, 550);
    fs::write(&reused, b"unrelated").unwrap();
    fs::remove_file(&deleted).unwrap();
    tick(&mut t, 1000);
    let end = Instant::now() + Duration::from_secs(20);
    while t.inventory().unwrap()["pending"] == true {
        assert!(Instant::now() < end);
        t.tick_batch(Duration::from_millis(5)).unwrap();
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let report = catalog::report(&db, &scope, KEY, Query::default()).unwrap();
    let kinds = |path: &str| {
        report["rows"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .filter(|row| row["path"] == path)
            .map(|row| row["kind"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds("saved.wav"), ["changed"]);
    assert_eq!(kinds("native.wav"), ["changed"]);
    assert_eq!(kinds("reused.wav"), ["deleted", "added"]);
    assert_eq!(kinds("deleted.wav"), ["deleted"]);
}

/// A close need not cause another content notice. Keep genuine empty saves,
/// including a writer that stays idle, without logging a preempted truncation.
#[test]
fn an_open_truncation_is_not_a_completed_empty_save() {
    use std::io::Write;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    fs::create_dir(&root).unwrap();
    let db = base.join("history.sqlite");
    list_other_files(&db, &root);
    let mut t = record(&db, &root);
    let pump = |t: &mut Tracker, ms| {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(ms) {
            t.tick_batch(Duration::from_millis(10)).unwrap();
            std::thread::sleep(Duration::from_millis(3));
        }
    };
    let report = || {
        catalog::report(&db, &Scope::new(&root, &[]).unwrap(), KEY, Query::default()).unwrap()["rows"].clone()
    };
    let names = [
        "writing.clip",
        "writing.bin",
        "closed.clip",
        "closed.bin",
        "idle.clip",
        "idle.bin",
    ];
    for name in names {
        fs::write(root.join(name), b"CSFCHUNK1").unwrap();
    }
    pump(&mut t, 3500);
    assert_eq!(t.rows().unwrap().len(), 3);
    let [
        mut clip,
        mut bin,
        closed_clip,
        closed_bin,
        idle_clip,
        idle_bin,
    ] = names.map(|name| fs::File::create(root.join(name)).unwrap());
    drop((closed_clip, closed_bin));
    let began = Instant::now();
    pump(&mut t, 2300);
    eprintln!("truncation held for {:?}", began.elapsed());
    clip.write_all(b"CSFCHUNK2").unwrap();
    bin.write_all(b"second-binary").unwrap();
    drop((clip, bin, idle_clip, idle_bin));
    pump(&mut t, 5500);
    let rows = t.rows().unwrap();
    let events = report();
    drop(t);
    let mut again = record(&db, &root);
    pump(&mut again, 1500);
    assert_eq!(again.rows().unwrap(), rows);
    assert_eq!(report(), events);
    assert_eq!(rows.len(), 4);
    assert_eq!(again.pending(), 0);
    assert_eq!(
        rows.iter()
            .filter(|r| r["relative"] == "writing.clip")
            .count(),
        2
    );
    let events = events.as_array().unwrap();
    assert_eq!(events.len(), 8, "{events:?}");
    for name in names {
        let empty = events
            .iter()
            .filter(|row| row["path"] == name && row["before"] == "9" && row["after"] == "0")
            .count();
        eprintln!("{name} 9-to-0 rows {empty}");
        assert_eq!(empty, usize::from(!name.starts_with("writing")), "{name}");
    }
    assert!(
        events.iter().any(|row| row["path"] == "writing.bin"
            && row["before"] == "9"
            && row["after"] == "13")
    );
}
