#![cfg(windows)]
use hhh_core::watch::Tracker;
use std::{
    fs,
    time::{Duration, Instant},
};

fn settle(t: &mut Tracker) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1600) || t.pending() > 0 {
        assert!(start.elapsed() < Duration::from_secs(20));
        t.tick(Duration::from_millis(30)).unwrap();
    }
}
#[test]
fn proven_live_moves_keep_a_single_history_and_copies_do_not() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("draft");
    fs::create_dir_all(root.join("inner")).unwrap();
    let mut t = Tracker::with_key(&root, &base.join("db"), &[], [36; 32]).unwrap();
    t.reconcile().unwrap();
    let a = root.join("a.tscn");
    let b = root.join("b.tscn");
    let c = root.join("inner/c.tscn");
    fs::write(
        &a,
        b"[gd_scene format=3]\n[node name=\"a\" type=\"Node\"]\n",
    )
    .unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1);
    fs::rename(&a, &b).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1, "rename added a second baseline");
    assert!(t.location_changed());
    fs::rename(&b, &c).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 1);
    assert!(t.location_changed());
    fs::copy(&c, &a).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 2);
    assert!(!t.location_changed());
    // Unrelated replacement with the same bytes and a different file ID.
    fs::remove_file(&a).unwrap();
    fs::copy(&c, root.join("other.tscn")).unwrap();
    settle(&mut t);
    assert_eq!(t.rows().unwrap().len(), 3);
    assert!(!t.location_changed());
}

#[test]
fn a_live_temp_save_needs_a_complete_chain_and_an_existing_head() {
    use hhh_core::store::Store;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("draft");
    fs::create_dir_all(root.join("inner")).unwrap();
    let db = base.join("db");
    let mut t = Tracker::with_key(&root, &db, &[], [37; 32]).unwrap();
    let store = Store::open(&db, &root, [37; 32]).unwrap();
    let conn =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let old = b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n";
    let new = b"[gd_scene format=3]\n[node name=\"B\" type=\"Node\"]\n";
    let names = [
        "live.tscn",
        "direct.tscn",
        "stale.tscn",
        "other.tscn",
        "copy.tscn",
        "disabled.tscn",
    ];
    for name in names {
        fs::write(root.join(name), old).unwrap();
    }
    fs::write(root.join("stale.tmp"), new).unwrap();
    settle(&mut t);
    let id = |name| store.head(name).unwrap().unwrap().id;
    let before = names.map(id);
    let swap = |from: &str, dest: &str| {
        fs::write(root.join(from), new).unwrap();
        fs::rename(root.join(from), root.join(dest)).unwrap();
    };
    swap("new.tmp", names[0]);
    fs::remove_file(root.join(names[1])).unwrap();
    fs::write(root.join(names[1]), new).unwrap();
    fs::rename(root.join("stale.tmp"), root.join(names[2])).unwrap();
    swap("inner/cross.tmp", names[3]);
    swap("copy.bak", names[4]);
    settle(&mut t);
    t.disable_replacement_links();
    swap("disabled.tmp", names[5]);
    settle(&mut t);
    for (index, name) in names.iter().enumerate() {
        let now = id(name);
        assert_ne!(now, before[index], "{name}");
        let previous: Option<i64> = conn
            .query_row("SELECT previous FROM versions WHERE id=?", [now], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(previous, (index == 0).then_some(before[index]), "{name}");
    }
}

#[test]
fn changed_bytes_before_the_quiet_period_do_not_inherit_a_save_time() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("draft");
    fs::create_dir(&root).unwrap();
    let mut t = Tracker::with_key(&root, &base.join("db"), &[], [38; 32]).unwrap();
    let path = root.join("fast.tscn");
    fs::write(
        &path,
        b"[gd_scene format=3]\n[node name=\"A\" type=\"Node\"]\n",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while t.pending() == 0 {
        assert!(Instant::now() < deadline);
        t.tick(Duration::from_millis(10)).unwrap();
    }
    let rewrite = Instant::now();
    fs::write(
        &path,
        b"[gd_scene format=3]\n[node name=\"second\" type=\"Node\"]\n",
    )
    .unwrap();
    let mut saves = Vec::new();
    while t.pending() > 0 || rewrite.elapsed() < Duration::from_millis(1600) {
        assert!(Instant::now() < deadline);
        t.tick(Duration::from_millis(30)).unwrap();
        if let Some(saved) = t.take_saved() {
            saves.push(saved);
        }
    }
    assert_eq!(saves.len(), 1);
    assert!(saves[0].received.is_some_and(|at| at >= rewrite));
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReplaceFileW(
        to: *const u16,
        from: *const u16,
        backup: *const u16,
        flags: u32,
        a: *const u8,
        b: *const u8,
    ) -> i32;
}
fn replace_file(from: &std::path::Path, to: &std::path::Path, backup: Option<&std::path::Path>) {
    use std::os::windows::ffi::OsStrExt;
    let wide =
        |p: &std::path::Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to, backup) = (wide(from), wide(to), backup.map(wide));
    let backup = backup.as_ref().map_or(std::ptr::null(), |b| b.as_ptr());
    let start = Instant::now();
    // SAFETY: every name is NUL-terminated and outlives the call.
    while unsafe {
        ReplaceFileW(
            to.as_ptr(),
            from.as_ptr(),
            backup,
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    } == 0
    {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_save_that_moves_the_document_aside_keeps_its_previous_version() {
    use hhh_core::store::Store;
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("draft");
    fs::create_dir_all(root.join("inner")).unwrap();
    let db = base.join("db");
    let scene = |n: &str| format!("[gd_scene format=3]\n[node name=\"{n}\" type=\"Node\"]\n");
    let names = [
        "replace.tscn",
        "backup.tscn",
        "office.tscn",
        "numbered.tscn",
        // No proof of the same work below.
        "first.tscn",
        "second.tscn",
        "copied.tscn",
        "cross.tscn",
        "kept.tscn",
        "rewritten.tscn",
        "left.tscn",
        "right.tscn",
        "template.tscn",
    ];
    fs::write(root.join("template.txt"), scene("template")).unwrap();
    let mut t = Tracker::with_key(&root, &db, &[], [39; 32]).unwrap();
    let store = Store::open(&db, &root, [39; 32]).unwrap();
    for name in names {
        fs::write(root.join(name), scene(name)).unwrap();
    }
    settle(&mut t);
    let head = |name: &str| store.head(name).unwrap().unwrap().id;
    let previous = |t: &Tracker, id: i64| {
        let rows = t.rows().unwrap();
        rows.iter().find(|r| r["id"] == id).unwrap()["previous"].as_i64()
    };
    let at = |name: &str| root.join(name);
    let put = |name: &str, text: &str| fs::write(at(name), scene(text)).unwrap();
    let mv = |from: &str, to: &str| fs::rename(at(from), at(to)).unwrap();
    for round in 1..=2 {
        let before = names.map(head);
        put("replace.tscn.tmp", &format!("replace {round}"));
        replace_file(&at("replace.tscn.tmp"), &at("replace.tscn"), None);
        put("new.data", &format!("backup {round}"));
        replace_file(&at("new.data"), &at("backup.tscn"), Some(&at("backup.bak")));
        put("~WRD0000.tmp", &format!("office {round}"));
        mv("office.tscn", "~WRL0001.tmp");
        mv("~WRD0000.tmp", "office.tscn");
        fs::remove_file(at("~WRL0001.tmp")).unwrap();
        put("numbered.tscn@", &format!("numbered {round}"));
        mv("numbered.tscn", "numbered.tscn1");
        mv("numbered.tscn@", "numbered.tscn");
        settle(&mut t);
        for (name, old) in names.iter().zip(before).take(4) {
            let now = head(name);
            assert_ne!(now, old, "{name}");
            assert_eq!(previous(&t, now), Some(old), "{name} {round}");
        }
    }
    // Two saves before the first one could be recorded: the second follows
    // the recorded version, through the first.
    let before = names.map(head);
    for text in ["quick 1", "quick 2", "quick 3"] {
        put("replace.tscn.tmp", text);
        replace_file(&at("replace.tscn.tmp"), &at("replace.tscn"), None);
        put("numbered.tscn@", text);
        let _ = fs::remove_file(at("numbered.tscn1"));
        mv("numbered.tscn", "numbered.tscn1");
        mv("numbered.tscn@", "numbered.tscn");
        put("office.tmp", text);
        mv("office.tmp", "office.tscn");
        let until = Instant::now() + Duration::from_millis(150);
        while Instant::now() < until {
            t.tick(Duration::from_millis(5)).unwrap();
        }
    }
    settle(&mut t);
    for i in [0, 2, 3] {
        let now = head(names[i]);
        assert_ne!(now, before[i], "{}", names[i]);
        assert_eq!(previous(&t, now), Some(before[i]), "quick {}", names[i]);
    }
    let before = names.map(head);
    // Two documents trade places.
    mv("first.tscn", "hold.tmp");
    mv("second.tscn", "first.tscn");
    mv("hold.tmp", "second.tscn");
    // Another document is written under the freed name.
    mv("copied.tscn", "copied.old");
    put("copied.tscn", "independent");
    // The replacement comes from another folder.
    put("inner/cross.tmp", "from elsewhere");
    mv("cross.tscn", "cross.old");
    mv("inner/cross.tmp", "cross.tscn");
    // The document itself stays as a second document.
    put("kept.tmp", "new work");
    mv("kept.tscn", "kept-before.tscn");
    mv("kept.tmp", "kept.tscn");
    // Unseen bytes were in place before the exchange.
    put("rewritten.tscn", "never recorded");
    put("rewritten.tmp", "final");
    mv("rewritten.tscn", "rewritten.old");
    mv("rewritten.tmp", "rewritten.tscn");
    // Two documents trade places through two other names.
    mv("left.tscn", "one.tmp");
    mv("right.tscn", "two.tmp");
    mv("one.tmp", "right.tscn");
    mv("two.tmp", "left.tscn");
    // A file nobody wrote for this save takes the name.
    mv("template.tscn", "template.old");
    mv("template.txt", "template.tscn");
    settle(&mut t);
    for (name, old) in names.iter().zip(before).skip(4) {
        let now = head(name);
        assert_ne!(previous(&t, now), Some(old), "false parent for {name}");
    }
}
