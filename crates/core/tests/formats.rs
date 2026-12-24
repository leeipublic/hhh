#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
use hhh_core::{import::ImportBatch, scope::Scope, watch::Tracker};
use std::{fs, path::Path};
#[path = "../../../fixtures/mixed.rs"]
mod mixed;
use mixed::write_set;
#[cfg(debug_assertions)]
#[path = "support/save_latency.rs"]
mod save_latency;
/// Synthetic storage throughput only. Does not certify structural parsing or native editors.
#[test]
#[ignore = "AT04 wall-clock run on local SSD"]
fn concurrent_versions() {
    use hhh_core::store::Store;
    use sha2::{Digest, Sha256};
    use std::time::{Duration, Instant};
    let mut latencies = vec![];
    #[cfg(windows)]
    let mut one_second = 0;
    #[cfg(windows)]
    let mut late = 0;
    let mut final_heads = 0;
    let mut long = 0;
    for (run, ms) in [100, 500, 1000, 5000, 5000, 5000, 5000]
        .into_iter()
        .enumerate()
    {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let input = base.join("input");
        let staging = base.join("staging");
        fs::create_dir(&input).unwrap();
        fs::create_dir(&staging).unwrap();
        let db = base.join("history.sqlite");
        let mut watcher = Tracker::with_key(&input, &db, &[], [1; 32]).unwrap();
        watcher.overlap_checks();
        let store = Store::open(&db, &input, [1; 32]).unwrap();
        let mut matched = 0;
        #[cfg(debug_assertions)]
        let mut sample = save_latency::Sample::default();
        let mut seen = std::collections::HashSet::new();
        for state in 0..3 {
            write_set(&staging, &format!("wave{run}-{state}"));
            let mut expected = std::collections::HashMap::new();
            #[cfg(debug_assertions)]
            let mut missing = std::collections::HashMap::new();
            let start = Instant::now();
            for entry in fs::read_dir(&staging).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                let data = fs::read(&path).unwrap();
                #[cfg(debug_assertions)]
                missing.insert(name.clone(), Instant::now());
                fs::write(input.join(&name), &data).unwrap();
                expected.insert(
                    name,
                    Sha256::digest(&data)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>(),
                );
            }
            assert_eq!(expected.len(), 13);
            let duration = Duration::from_millis(if state == 2 { 5000 } else { ms });
            while start.elapsed() < duration {
                // The call both hosts make, from the observer they run it in.
                // The rows are read once per delivery, as the hosts do. The
                // synthetic writes above keep their ordinary priority.
                let saves = hhh_core::watch::run_observer(|| {
                    watcher.tick_batch(Duration::from_millis(20)).unwrap()
                });
                if saves.is_empty() {
                    continue;
                }
                // This thread also writes the next wave, so a call that runs
                // past the interval postpones it. An editor would not wait.
                // A save committed that late does not count as kept.
                #[cfg(windows)]
                if ms == 1000 && start.elapsed() >= duration {
                    late += saves.len();
                }
                let rows = watcher.rows().unwrap();
                for id in saves.into_iter().map(|saved| saved.row) {
                    let row = rows.iter().find(|r| r["id"] == id).unwrap();
                    let file = row["relative"].as_str().unwrap();
                    let head = store.head(file).unwrap().unwrap();
                    assert_eq!(head.id, id);
                    assert!(
                        seen.insert((file.to_owned(), head.hash.clone())),
                        "duplicate version"
                    );
                    assert!(head.hash == expected[file], "unmatched intermediate bytes");
                    #[cfg(debug_assertions)]
                    sample.record(&mut watcher, id, missing.remove(file).unwrap());
                    matched += 1;
                    if ms == 5000 {
                        long += 1;
                        latencies.push(start.elapsed().as_millis());
                    }
                }
            }
            #[cfg(debug_assertions)]
            for (name, since) in missing {
                let path = input.join(name);
                let stage = watcher.save_stage(&path, since);
                eprintln!(
                    "miss interval={ms} state={state} format={} stage={stage:?} hint_wait_fallback={:?}",
                    path.extension().unwrap().to_string_lossy(),
                    watcher.save_wait(&path, since)
                );
                sample.missed(stage);
            }
            if state == 2 {
                for (name, hash) in expected {
                    if store.head(&name).unwrap().is_some_and(|h| h.hash == hash) {
                        final_heads += 1;
                    }
                }
            }
        }
        #[cfg(debug_assertions)]
        sample.report(matched);
        #[cfg(windows)]
        if ms == 1000 {
            one_second = matched - late;
        }
        eprintln!(
            "interval={ms} matched={matched}/39 rows={}",
            watcher.rows().unwrap().len()
        );
    }
    latencies.sort();
    eprintln!(
        "5s group={long}/156 final={final_heads}/91 batch start to commit p95 ms={:?}",
        latencies.get((latencies.len() * 95).div_ceil(100).saturating_sub(1))
    );
    assert_eq!((long, final_heads), (156, 91));
    // Also require both intermediate waves on Windows. The 100/500 ms
    // diagnostics include limited packages inside the quiet window.
    #[cfg(windows)]
    assert_eq!(one_second, 39, "mixed one-second save generations");
    assert!(
        latencies[(latencies.len() * 95).div_ceil(100) - 1] <= 3000,
        "5s group exceeded 3s p95"
    );
}

#[test]
fn first_identical_changed_and_unrelated_media() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let db = temp.path().join("log.sqlite");
    write_set(&root, "a");
    fs::write(root.join("fake.dwg"), b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(root.join("no.psd.bak"), b"8BPS").unwrap();
    let mut watch = Tracker::with_key(&root, &db, &[], [6; 32]).unwrap();
    for (index, (v, n)) in [("a", 13), ("a", 13), ("b", 26)].into_iter().enumerate() {
        if index == 1 {
            let swap = root.join("replacement.tmp");
            let files = Scope::new(&root, &[]).unwrap().files().unwrap();
            for path in files {
                fs::copy(&path, &swap).unwrap();
                fs::rename(&swap, &path).unwrap();
            }
        } else {
            write_set(&root, v);
        }
        fs::write(root.join("ignored.wav"), v).unwrap();
        watch.reconcile().unwrap();
        let rows = watch.rows().unwrap();
        assert_eq!(rows.len(), n, "{v} {:?}", watch.issues());
        for row in rows {
            let obs = &row["record"]["observation"];
            if obs["format"] != "docx" {
                assert!(obs.get("metrics").is_none() && obs.get("changes").is_none());
                assert!(!obs.to_string().contains("ignored"));
            }
        }
    }
    drop(watch);
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let mut batch =
        ImportBatch::open(&root, &temp.path().join("import.sqlite"), [7; 32], &[], &id).unwrap();
    while batch.step().unwrap() {}
    assert_eq!(batch.report.new_versions, 13);
}
#[test]
fn only_an_explicit_backup_inside_the_granted_scope_is_imported() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    let folder = root.join("Adobe Premiere Pro Auto-Save");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("first.prproj");
    fs::write(
        &path,
        b"<?xml version=\"1.0\"?><PremiereData></PremiereData>",
    )
    .unwrap();
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let db = tmp.path().join("data.sqlite");
    assert!(Scope::new(&root, &[]).unwrap().files().unwrap().is_empty());
    let mut batch = ImportBatch::one(&root, &db, [5; 32], &[], &id, &path).unwrap();
    assert!(!batch.step().unwrap());
    assert_eq!(batch.report.new_versions, 1);
    assert!(ImportBatch::one(&root, &db, [5; 32], &[], &id, &db).is_err());
    let temp = folder.join("saving.tmp.prproj");
    fs::copy(&path, &temp).unwrap();
    assert!(ImportBatch::one(&root, &db, [5; 32], &[], &id, &temp).is_err());
    assert!(
        ImportBatch::one(
            &root,
            &db,
            [5; 32],
            &["Adobe Premiere Pro Auto-Save".into()],
            &id,
            &path
        )
        .is_err()
    );
}
#[test]
fn link_two_backups_without_estimating_structure() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    for name in ["a", "b"] {
        fs::write(root.join(format!("{name}.ai")), format!("%PDF-1.7\n{name}")).unwrap();
    }
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let db = tmp.path().join("test.sqlite");
    let mut batch = ImportBatch::open(&root, &db, [7; 32], &[], &id).unwrap();
    while batch.step().unwrap() {}
    let mut store = hhh_core::store::Store::open(&db, &root, [7; 32]).unwrap();
    let obs = store.confirm_edge(1, 2).unwrap();
    assert_eq!(obs["state"], "changed");
    assert!(obs.get("metrics").is_none() && obs.get("changes").is_none());
    assert!(
        obs["limits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "format_unconfirmed")
    );
    assert!(store.confirm_edge(2, 1).is_err());
    store.separate(2).unwrap();
    assert_eq!(
        store.rows().unwrap()[1]["record"]["observation"]["state"],
        "standalone"
    );
}
#[test]
fn limited_docx_retains_a_version_without_text_metrics() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let xml = format!(
        r#"<w:document xmlns:w="{}"><w:body>{}{}</w:body></w:document>"#,
        fixture::WORD,
        "<w:sdt>".repeat(256),
        "</w:sdt>".repeat(256)
    );
    fixture::write_package(&root.join("deep.docx"), &xml, "test");
    let mut watch =
        Tracker::with_key(&root, &tmp.path().join("data.sqlite"), &[], [8; 32]).unwrap();
    watch.reconcile().unwrap();
    let rows = watch.rows().unwrap();
    assert_eq!(rows.len(), 1);
    let obs = &rows[0]["record"]["observation"];
    assert!(
        obs["limits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "limited")
    );
    assert!(obs.get("metrics").is_none());
}

#[test]
fn external_assets_alone_do_not_create_scene_or_project_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("work.tscn"),"[gd_scene format=3]\n[ext_resource type=\"Texture2D\" path=\"res://external.png\" id=\"1\"]\n[node name=\"Root\" type=\"Node\"]\n").unwrap();
    fs::write(root.join("work.rpp"),"<REAPER_PROJECT 0.1\n <TRACK\n  <ITEM\n   <SOURCE WAVE\n    FILE \"external.wav\"\n   >\n  >\n >\n>\n").unwrap();
    let mut tracker = Tracker::with_key(&root, &tmp.path().join("test.db"), &[], [1; 32]).unwrap();
    for state in [b"A", b"B"] {
        for name in ["external.png", "external.wav"] {
            fs::write(root.join(name), state).unwrap();
        }
        tracker.reconcile().unwrap();
        assert_eq!(tracker.rows().unwrap().len(), 2);
    }
}

/// AT01 storage matrix. Separate databases prevent import deduplication
/// from concealing a missed observation. No claim about structural metrics.
#[test]
fn synthetic_matrix_for_both_ingress_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let id = scope.root_identity().unwrap();
    let hist = tmp.path().join("import.sqlite");
    let mut live =
        Tracker::with_key(&root, &tmp.path().join("watch.sqlite"), &[], [9; 32]).unwrap();
    for (state, n, new, duplicates, failed) in [
        ("A", 1, 13, 0, 0),
        ("A", 1, 0, 13, 0),
        ("B", 2, 13, 0, 0),
        ("broken", 2, 0, 0, 13),
    ] {
        if state == "broken" {
            for path in scope.files().unwrap() {
                fs::write(path, b"not a project").unwrap();
            }
        } else {
            write_set(&root, state);
        }
        let files = scope.files().unwrap();
        assert_eq!(files.len(), 13);
        let fingerprints = || {
            files
                .iter()
                .map(|p| fs::read(p).unwrap())
                .collect::<Vec<_>>()
        };
        let before = fingerprints();
        live.reconcile().unwrap();
        let mut batch = ImportBatch::open(&root, &hist, [8; 32], &[], &id).unwrap();
        while batch.step().unwrap() {}
        assert_eq!(
            (
                batch.report.new_versions,
                batch.report.duplicates,
                batch.report.failed
            ),
            (new, duplicates, failed)
        );
        assert_eq!(live.issues().len(), failed);
        assert_eq!(before, fingerprints());
        for rows in [
            live.rows().unwrap(),
            hhh_core::store::Store::open(&hist, &root, [8; 32])
                .unwrap()
                .rows()
                .unwrap(),
        ] {
            for rule in hhh_core::registry::supported_formats() {
                assert_eq!(
                    rows.iter()
                        .filter(|row| row["record"]["observation"]["format"] == rule.extension)
                        .count(),
                    n,
                    "{} {state}",
                    rule.extension
                );
            }
        }
    }
}

#[test]
fn historical_130_inputs_replay_without_new_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("history");
    fs::create_dir(&root).unwrap();
    for i in 0..9 {
        let dir = root.join(format!("part{i}"));
        fs::create_dir(&dir).unwrap();
        write_set(&dir, &format!("state{i}"));
        for item in fs::read_dir(&dir).unwrap() {
            let p = item.unwrap().path();
            if i == 8 {
                fs::write(p, b"broken").unwrap();
            } else if i == 0 {
                fs::copy(
                    &p,
                    p.with_file_name(format!(
                        "{} copy.{}",
                        p.file_stem().unwrap().to_str().unwrap(),
                        p.extension().unwrap().to_str().unwrap()
                    )),
                )
                .unwrap();
            }
        }
    }
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let db = tmp.path().join("history.sqlite");
    let open = || ImportBatch::open(&root, &db, [4; 32], &[], &id).unwrap();
    let mut partial = open();
    while partial.report.processed < 27 {
        assert!(partial.step().unwrap());
    }
    drop(partial);
    let mut store = hhh_core::store::Store::open(&db, &root, [4; 32]).unwrap();
    let progress = store.import_progress().unwrap().unwrap();
    assert_eq!(
        (progress.total, progress.processed, progress.rechecking),
        (130, 27, 27)
    );
    for totals in [(104, 13, 13), (0, 117, 13)] {
        let mut batch = open();
        if totals.0 > 0 {
            assert_eq!((batch.report.processed, batch.report.rechecking), (27, 27));
        }
        while batch.step().unwrap() {}
        let r = batch.report;
        assert_eq!((r.total, r.processed, r.rechecking), (130, 130, 0));
        assert_eq!((r.new_versions, r.duplicates, r.failed), totals);
        assert!(store.import_progress().unwrap().is_none());
    }
    let names = fs::read_dir(root.join("part1"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 13);
    for name in &names {
        let mut single = ImportBatch::one(
            &root,
            &db,
            [4; 32],
            &[],
            &id,
            &root.join("part1").join(name),
        )
        .unwrap();
        while single.step().unwrap() {}
        assert_eq!(
            (
                single.report.new_versions,
                single.report.duplicates,
                single.report.failed
            ),
            (0, 1, 0)
        );
        let [a, b, c] = [1, 2, 3].map(|n| {
            let path = Path::new(&format!("part{n}")).join(name);
            store.head(path.to_str().unwrap()).unwrap().unwrap().id
        });
        store.confirm_edge(a, c).unwrap();
        use hhh_core::store::HistoryEdit;
        store
            .edit_history(
                c,
                Some(1),
                HistoryEdit::Insert {
                    middle: b,
                    middle_revision: 0,
                },
            )
            .unwrap();
        store.edit_history(c, Some(2), HistoryEdit::Undo).unwrap();
        store.separate(c).unwrap();
        store.confirm_edge(a, b).unwrap();
        store.confirm_edge(b, c).unwrap();
        store.assign_day(c, Some("2018-01-02")).unwrap();
        store.assign_day(c, Some("2019-02-03")).unwrap();
        let rows = store.rows().unwrap();
        let find = |id| rows.iter().find(|r| r["id"] == id).unwrap();
        assert_eq!(find(b)["earlier"], a);
        assert_eq!(find(c)["earlier"], b);
        assert_eq!(find(c)["record"]["observation"]["date"], "2019-02-03");
    }
    let before = store.rows().unwrap();
    assert_eq!(before.len(), 104);
    let mut batch = open();
    for _ in 0..27 {
        assert!(batch.step().unwrap());
    }
    drop(batch);
    let mut restarted = open();
    while restarted.step().unwrap() {}
    assert_eq!(restarted.report.new_versions, 0);
    drop(restarted);
    let mut tracker = Tracker::with_key(&root, &db, &[], [4; 32]).unwrap();
    tracker.reconcile().unwrap();
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 104);
    for (row, original) in rows.iter().zip(&before) {
        assert_eq!(row, original);
    }
    eprintln!(
        "AT09 resumed=27/130 new=104 duplicates=13 failed=13 repeated_new=0 single_duplicates=13 relinked=13 dated=13 after_watch=104/104"
    );
}

/// Characterize real notify evidence separately from the injected-pair
/// resolver. Run explicitly on a native volume with file events enabled.
#[test]
#[ignore = "AT02/03 native live writer release gate"]
fn native_lineage_release_gate() {
    use std::time::{Duration, Instant};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let input = base.join("input");
    let staging = base.join("staging");
    let moved = input.join("moved");
    fs::create_dir_all(&moved).unwrap();
    fs::create_dir(&staging).unwrap();
    let db = base.join("watch.sqlite");
    let mut tracker = Tracker::with_key(&input, &db, &[], [17; 32]).unwrap();
    tracker.compare_hints();
    let store = hhh_core::store::Store::open(&db, &input, [17; 32]).unwrap();
    let conn =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let settle = |t: &mut Tracker| {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(6) || t.pending() > 0 {
            assert!(start.elapsed() < Duration::from_secs(30));
            t.tick(Duration::from_millis(50)).unwrap();
        }
    };
    let mut linked = 0;
    use sha2::{Digest, Sha256};
    let matches_bytes = |p: &Path, src: &Path| {
        let expected = Sha256::digest(fs::read(src).unwrap())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        store
            .head(p.strip_prefix(&input).unwrap().to_str().unwrap())
            .unwrap()
            .is_some_and(|v| v.hash == expected)
    };
    for i in 0..3 {
        let dir = input.join(format!("set{i}"));
        fs::create_dir(&dir).unwrap();
        write_set(&dir, "a");
    }
    settle(&mut tracker);
    let names = Scope::new(&input, &[]).unwrap().files().unwrap();
    let head = |p: &Path| {
        store
            .head(p.strip_prefix(&input).unwrap().to_str().unwrap())
            .unwrap()
            .map(|v| v.id)
    };
    let before: Vec<_> = names.iter().map(|p| head(p)).collect();
    let initial = tracker.rows().unwrap().len();
    write_set(&staging, "b");
    for (index, p) in names.iter().enumerate() {
        let tmp = p.with_file_name(format!("save{index}.tmp"));
        fs::copy(staging.join(p.file_name().unwrap()), &tmp).unwrap();
        fs::rename(tmp, p).unwrap();
    }
    settle(&mut tracker);
    for (p, old) in names.iter().zip(before) {
        if let (Some(old), Some(new)) = (old, head(p)) {
            let previous: Option<i64> = conn
                .query_row("SELECT previous FROM versions WHERE id=?", [new], |r| {
                    r.get(0)
                })
                .unwrap();
            if new != old
                && previous == Some(old)
                && matches_bytes(p, &staging.join(p.file_name().unwrap()))
            {
                linked += 1;
            }
        }
    }
    let replaced = tracker.rows().unwrap().len();
    let mut destinations = Vec::new();
    for p in names.iter().filter(|p| p.starts_with(input.join("set0"))) {
        let name = p.file_name().unwrap();
        let dest = p.with_file_name(format!("renamed-{}", name.to_str().unwrap()));
        let original = head(p).unwrap();
        fs::rename(p, &dest).unwrap();
        destinations.push((dest, original, staging.join(name)));
    }
    settle(&mut tracker);
    let renamed = tracker.rows().unwrap().len();
    let correct = |paths: &[(std::path::PathBuf, i64, std::path::PathBuf)]| {
        paths
            .iter()
            .filter(|(p, id, _)| head(p) == Some(*id))
            .count()
    };
    let renames = correct(&destinations);
    for (path, _, _) in &mut destinations {
        let dest = moved.join(path.file_name().unwrap());
        fs::rename(&*path, &dest).unwrap();
        *path = dest;
    }
    settle(&mut tracker);
    let end = tracker.rows().unwrap().len();
    let moves = correct(&destinations);
    write_set(&staging, "c");
    for (path, _, src) in &destinations {
        fs::copy(src, path).unwrap();
    }
    settle(&mut tracker);
    let mut edits = 0;
    for (path, id, src) in &destinations {
        if let Some(new) = head(path) {
            let previous: Option<i64> = conn
                .query_row("SELECT previous FROM versions WHERE id=?", [new], |r| {
                    r.get(0)
                })
                .unwrap();
            if previous == Some(*id) && matches_bytes(path, src) {
                edits += 1;
            }
        }
    }
    eprintln!(
        "initial={initial}/39 replacement_rows={} correct_parent={linked}/39 rename_extra={} rename_heads={renames}/13 move_extra={} move_heads={moves}/13 edit_parent={edits}/13 shadow_pairs_gaps={:?}",
        replaced - initial,
        renamed - replaced,
        end - renamed,
        tracker.hint_counts()
    );
    assert_eq!(
        (
            initial,
            replaced,
            linked,
            renames,
            moves,
            renamed,
            end,
            edits,
            tracker.rows().unwrap().len()
        ),
        (39, 78, 39, 13, 13, 78, 78, 13, 91)
    );
}

/// AT03: the same bytes, names and even a preserved inode cannot cross a grant.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "two independent native macOS watchers and 13 synthetic formats"]
fn native_copies_save_as_and_cross_root_moves_stay_independent() {
    use std::time::{Duration, Instant};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let a = base.join("a");
    let b = base.join("b");
    let original = a.join("original");
    let copy = a.join("copy");
    let saved = a.join("saved");
    let existing = b.join("existing");
    let incoming = b.join("incoming");
    for dir in [&original, &copy, &saved, &existing, &incoming] {
        fs::create_dir_all(dir).unwrap();
    }
    let mut left = Tracker::with_key(&a, &base.join("a.db"), &[], [31; 32]).unwrap();
    let mut right = Tracker::with_key(&b, &base.join("b.db"), &[], [32; 32]).unwrap();
    let settle = |left: &mut Tracker, right: &mut Tracker| {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) || left.pending() + right.pending() > 0 {
            assert!(start.elapsed() < Duration::from_secs(30));
            left.tick(Duration::from_millis(10)).unwrap();
            right.tick(Duration::from_millis(10)).unwrap();
        }
    };
    write_set(&original, "start");
    let names: Vec<_> = fs::read_dir(&original)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 13);
    for name in &names {
        fs::copy(original.join(name), existing.join(name)).unwrap();
    }
    settle(&mut left, &mut right);
    let originals = left.rows().unwrap();
    let other = right.rows().unwrap();
    assert_eq!((originals.len(), other.len()), (13, 13));
    for name in &names {
        fs::copy(original.join(name), copy.join(name)).unwrap();
    }
    write_set(&saved, "save-as");
    settle(&mut left, &mut right);
    let before = left.rows().unwrap();
    assert_eq!(&before[..13], originals.as_slice());
    assert_eq!(before.len(), 39);
    assert!(before.iter().all(|r| r["previous"].is_null()));
    for name in &names {
        fs::rename(original.join(name), incoming.join(name)).unwrap();
    }
    settle(&mut left, &mut right);
    assert_eq!(left.rows().unwrap(), before);
    let received = right.rows().unwrap();
    assert_eq!(&received[..13], other.as_slice());
    assert_eq!(received.len(), 26);
    for name in &names {
        let rel = format!("incoming/{}", name.to_str().unwrap());
        assert!(
            received[13..]
                .iter()
                .any(|r| r["relative"] == rel && r["previous"].is_null())
        );
    }
    write_set(&incoming, "local edit");
    settle(&mut left, &mut right);
    let edited = right.rows().unwrap();
    assert_eq!(edited.len(), 39);
    for row in &received[13..] {
        let child = edited[26..]
            .iter()
            .find(|r| r["relative"] == row["relative"])
            .unwrap();
        assert!(row["id"].is_i64());
        assert_eq!(child["previous"], row["id"]);
    }
    assert_eq!(left.rows().unwrap(), before);
    eprintln!("independent copies=13 save_as=13 cross_root=13 local_parents=13");
}

#[path = "support/t17_matrix.rs"]
mod t17_checks;
#[path = "support/t17_samples.rs"]
mod t17_samples;

#[test]
#[ignore = "AT01 synthetic live filesystem events and historical import"]
fn t17_matrix() {
    t17_checks::run();
}
