//! Isolate process-wide admission from unrelated tests. Check content at each
//! generation, not just how many rows were visible at the end.
use super::*;
use crate::reader::Slot;
use std::fs;
#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
#[path = "../../../fixtures/mixed.rs"]
mod mixed;

#[test]
fn foreground_saves_survive_busy_readers() {
    const MARK: &str = "HHH_ISOLATED_SAVE_TEST";
    if std::env::var_os(MARK).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "watch::preservation::foreground_saves_survive_busy_readers",
                "--nocapture",
            ])
            .env(MARK, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    #[cfg(windows)]
    waiting::check();
    subtree_while_decoding();
    local_versions_while_decoding();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let root = dir.join("files");
    fs::create_dir(&root).unwrap();
    let db = dir.join("record.sqlite");
    let key = [19; 32];
    let mut t = Tracker::with_key(&root, &db, &[], key).unwrap();
    t.reconcile().unwrap();
    let _busy = [Slot::reserve().unwrap(), Slot::reserve().unwrap()];
    // Exercise inventory of already-present files followed by a real edit.
    // The optional suite checks the expected metric for each structured type.
    structured::automatic();
    // Hold a real decoder permit across the entire series. The second
    // background request is tested separately for waiting and cancellation.
    let stop = std::sync::atomic::AtomicBool::new(false);
    let _running = crate::reader::Execution::decode(&stop, false).unwrap();
    let mut heads = std::collections::BTreeMap::new();
    let count = crate::registry::supported_formats().len();
    for (stage, bytes) in ["first", "second longer", "first"].iter().enumerate() {
        mixed::write_set(&root, bytes);
        let end = Instant::now() + Duration::from_secs(12);
        while t.rows().unwrap().len() < count * (stage + 1) {
            t.tick(Duration::from_millis(25)).unwrap();
            assert!(
                Instant::now() < end,
                "stage {stage}: {} rows, {} pending",
                t.rows().unwrap().len(),
                t.pending()
            );
        }
        let rows = t.rows().unwrap();
        assert_eq!(rows.len(), count * (stage + 1));
        for p in fs::read_dir(&root).unwrap() {
            let p = p.unwrap().path();
            let k = p.file_name().unwrap().to_str().unwrap();
            let head = t.store.head(k).unwrap().unwrap();
            assert_eq!(
                head.hash,
                digest(&fs::File::open(&p).unwrap()).unwrap(),
                "{k}"
            );
            let row = rows.iter().find(|r| r["id"] == head.id).unwrap();
            assert_eq!(
                row["previous"],
                serde_json::json!(heads.insert(k.to_owned(), head.id)),
                "{k}"
            );
        }
        assert_eq!(heads.len(), count);
    }
    let recorded = t.rows().unwrap();
    drop(t);
    assert_eq!(
        Tracker::with_key(&root, &db, &[], key)
            .unwrap()
            .rows()
            .unwrap(),
        recorded
    );
}

mod structured {
    use crate as hhh_core;
    include!("../tests/support/optional_samples.rs");
}

// A slow local decoder must not prevent capture of the next generation.
// The control keeps both decoder permits until all three edits are stable.
fn local_versions_while_decoding() {
    use crate::{scope::Scope, store::catalog};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let root = dir.join("local");
    fs::create_dir(&root).unwrap();
    let db = dir.join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [71; 32];
    let query = |q| catalog::report(&db, &scope, key, serde_json::from_value(q).unwrap()).unwrap();
    query(
        serde_json::json!({"policy":{"enabled":true,"skip":true},"local":{"formats":["txt","svg"]}}),
    );
    let mut t =
        Tracker::start_selected_using(&root, &db, &[], &scope.root_identity().unwrap(), |_| {
            Ok(key)
        })
        .unwrap();
    t.prepare_recording().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !t.prepared() {
        assert!(Instant::now() < deadline);
        t.tick(Duration::from_millis(20)).unwrap();
    }
    t.activate_recording().unwrap();
    t.bind_session("preservation").unwrap();
    let stop = AtomicBool::new(false);
    let hold = [
        crate::reader::Execution::decode(&stop, true).unwrap(),
        crate::reader::Execution::decode(&stop, true).unwrap(),
    ];
    for content in ["A", "longer", "A"] {
        fs::write(root.join("a.txt"), content).unwrap();
        fs::write(
            root.join("b.svg"),
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><text>{content}</text></svg>"#),
        )
        .unwrap();
        let until = Instant::now() + Duration::from_millis(1100);
        while Instant::now() < until {
            t.tick(Duration::from_millis(25)).unwrap();
        }
    }
    assert!(
        query(serde_json::json!({}))["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    drop(hold);
    let until = Instant::now() + Duration::from_secs(8);
    let rows = loop {
        t.tick(Duration::from_millis(25)).unwrap();
        let data = query(serde_json::json!({}));
        let rows = data["rows"].as_array().unwrap();
        if rows.len() >= 6 {
            break rows.clone();
        }
        assert!(Instant::now() < until, "{rows:?}");
    };
    assert_eq!(rows.len(), 6);
    for name in ["a.txt", "b.svg"] {
        let chain: Vec<_> = rows.iter().rev().filter(|r| r["path"] == name).collect();
        assert_eq!(chain.len(), 3);
        assert_eq!(chain[0]["local"]["state"], "baseline");
        assert!(chain[1..].iter().all(|r| r["local"]["state"] == "compared"));
        assert_ne!(chain[0]["after"], chain[1]["after"]);
        assert_eq!(chain[0]["after"], chain[2]["after"]);
    }
    drop(t);
    assert_eq!(
        query(serde_json::json!({}))["rows"],
        serde_json::json!(rows)
    );
}

// Deliver the directory alone. A slow decoder must not block capture of
// siblings, even if an edit arrives before discovery finishes.
fn subtree_while_decoding() {
    use crate::{scope::Scope, store::catalog};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("local");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("record.sqlite");
    let scope = Scope::new(&root, &[]).unwrap();
    let key = [75; 32];
    let query = |q| catalog::report(&db, &scope, key, serde_json::from_value(q).unwrap()).unwrap();
    query(serde_json::json!({"policy":{"enabled":true,"skip":true},"local":{"formats":["txt"]}}));
    let mut w = index::Worker::start(
        &scope,
        &db,
        key,
        Some("live".into()),
        std::time::SystemTime::now(),
    )
    .unwrap();
    w.test_pass(false);
    let stop = AtomicBool::new(false);
    let hold = [
        crate::reader::Execution::decode(&stop, true).unwrap(),
        crate::reader::Execution::decode(&stop, true).unwrap(),
    ];
    let dir = root.join("arrived");
    fs::create_dir(&dir).unwrap();
    for name in ["a.txt", "b.txt"] {
        fs::write(dir.join(name), "A").unwrap();
    }
    w.hint(
        &dir,
        EventKind::Create(notify::event::CreateKind::Folder),
        Instant::now(),
        &stop,
    );
    for version in ["B", "ABC"] {
        std::thread::sleep(Duration::from_millis(850));
        assert_eq!(query(serde_json::json!({}))["rows"], serde_json::json!([]));
        for name in ["a.txt", "b.txt"] {
            let path = dir.join(name);
            fs::write(&path, version).unwrap();
            w.hint(
                &path,
                EventKind::Modify(ModifyKind::Any),
                Instant::now(),
                &stop,
            );
        }
    }
    std::thread::sleep(Duration::from_millis(850));
    drop(hold);
    assert!(w.test_pass(true).is_empty());
    let data = query(serde_json::json!({}));
    let rows = data["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 6, "{rows:?}");
    for name in ["a.txt", "b.txt"] {
        let path = Path::new("arrived").join(name);
        let chain: Vec<_> = rows
            .iter()
            .rev()
            .filter(|r| r["path"].as_str().map(Path::new) == Some(&path))
            .collect();
        assert_eq!(chain.len(), 3);
        assert_eq!(chain[0]["local"]["state"], "baseline");
        assert_eq!(chain[1]["before"], "1");
        assert_eq!(chain[1]["after"], "1");
        assert_eq!(chain[2]["after"], "3");
        assert!(chain[1..].iter().all(|r| r["local"]["state"] == "compared"));
    }
    assert!(!stop.load(Ordering::Acquire));
}

/// What waits behind a slow comparison, and what must not.
#[cfg(windows)]
mod waiting {
    use super::*;
    use crate::{reader::Execution, scope::Scope, store::catalog};
    use notify::event::{CreateKind, RemoveKind};
    use serde_json::{Value, json};

    struct Others {
        root: PathBuf,
        db: PathBuf,
        scope: Scope,
        worker: index::Worker,
        lost: AtomicBool,
        _tmp: tempfile::TempDir,
    }
    const KEY: [u8; 32] = [76; 32];
    impl Others {
        fn new(prepare: impl FnOnce(&Path)) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap().join("local");
            fs::create_dir(&root).unwrap();
            prepare(&root);
            let db = tmp.path().join("record.sqlite");
            let scope = Scope::new(&root, &[]).unwrap();
            let ask = json!({"policy":{"enabled":true,"skip":true},"local":{"formats":["txt"]}});
            catalog::report(&db, &scope, KEY, serde_json::from_value(ask).unwrap()).unwrap();
            let live = Some("live".into());
            let now = std::time::SystemTime::now();
            let worker = index::Worker::start(&scope, &db, KEY, live, now).unwrap();
            worker.test_pass(false);
            Self {
                root,
                db,
                scope,
                worker,
                lost: AtomicBool::new(false),
                _tmp: tmp,
            }
        }
        fn hint(&mut self, name: &str, kind: EventKind) {
            let path = self.root.join(name);
            self.worker.hint(&path, kind, Instant::now(), &self.lost);
        }
        fn save(&mut self, name: &str, bytes: impl AsRef<[u8]>) {
            fs::write(self.root.join(name), bytes).unwrap();
            self.hint(name, EventKind::Modify(ModifyKind::Any));
        }
        fn ask(&self, query: Value) -> Vec<Value> {
            let query = serde_json::from_value(query).unwrap();
            let data = catalog::report(&self.db, &self.scope, KEY, query).unwrap();
            data["rows"].as_array().unwrap().clone()
        }
        /// Rows of one file, oldest first.
        fn rows(&self, name: &str) -> Vec<Value> {
            let rows = self.ask(json!({}));
            let path = Path::new(name);
            let of = |r: &&Value| r["path"].as_str().map(Path::new) == Some(path);
            rows.iter().rev().filter(of).cloned().collect()
        }
        fn wait(&self, name: &str, count: usize) -> Vec<Value> {
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                let rows = self.rows(name);
                if rows.len() >= count {
                    return rows;
                }
                assert!(Instant::now() < end, "{name}: {rows:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    fn pause(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn decoders(stop: &AtomicBool) -> [Execution; 2] {
        [(); 2].map(|()| Execution::decode(stop, true).unwrap())
    }

    pub(super) fn check() {
        let stop = AtomicBool::new(false);
        // A file moved into a new folder is found by listing that folder.
        // Its old name is not judged before that.
        let mut t = Others::new(|root| {
            fs::create_dir(root.join("a")).unwrap();
            fs::write(root.join("a/x.wav"), "sound").unwrap();
        });
        let hold = decoders(&stop);
        t.save("slow.txt", "one");
        pause(300);
        fs::create_dir(t.root.join("new")).unwrap();
        fs::rename(t.root.join("a/x.wav"), t.root.join("new/x.wav")).unwrap();
        t.hint("a/x.wav", EventKind::Remove(RemoveKind::Any));
        t.hint("new", EventKind::Create(CreateKind::Any));
        pause(700);
        drop(hold);
        let row = t.wait("new/x.wav", 1).remove(0);
        assert_eq!(row["kind"], "moved", "{row}");
        assert!(t.rows("a/x.wav").is_empty());

        // The same for a folder that takes several turns to list.
        let mut t = Others::new(|root| {
            fs::create_dir(root.join("a")).unwrap();
            fs::write(root.join("a/x.wav"), "sound").unwrap();
        });
        let new = t.root.join("new");
        fs::create_dir(&new).unwrap();
        for n in 0..200 {
            fs::write(new.join(format!("{n}.wav")), "").unwrap();
        }
        fs::rename(t.root.join("a/x.wav"), new.join("x.wav")).unwrap();
        t.hint("a/x.wav", EventKind::Remove(RemoveKind::Any));
        pause(230);
        t.hint("new", EventKind::Create(CreateKind::Any));
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let deleted = t.ask(json!({"kind":"deleted"}));
            assert!(deleted.is_empty(), "{deleted:?}");
            if t.ask(json!({"kind":"moved"})).len() == 1 {
                break;
            }
            assert!(Instant::now() < end);
            pause(20);
        }

        // A save that cannot be read yet, behind one that is still being
        // compared, is not judged by where its folder went meanwhile.
        use std::os::windows::fs::OpenOptionsExt;
        let mut t = Others::new(|root| fs::create_dir(root.join("d")).unwrap());
        let hold = decoders(&stop);
        t.save("d/x.txt", "one");
        pause(300);
        let mut exclusive = fs::OpenOptions::new();
        let file = exclusive.write(true).share_mode(0);
        let file = file.open(t.root.join("d/x.txt")).unwrap();
        t.hint("d/x.txt", EventKind::Modify(ModifyKind::Any));
        pause(350);
        drop(file);
        fs::rename(t.root.join("d"), t.root.join("e")).unwrap();
        t.hint("d", EventKind::Remove(RemoveKind::Any));
        t.hint("e", EventKind::Create(CreateKind::Any));
        pause(150);
        drop(hold);
        let last = t.wait("e/x.txt", 1).pop().unwrap();
        assert_eq!(last["kind"], "moved", "{last}");

        // Nor is a removal judged while its new name cannot be read yet.
        let mut t = Others::new(|root| fs::write(root.join("x.wav"), "sound").unwrap());
        fs::rename(t.root.join("x.wav"), t.root.join("y.wav")).unwrap();
        let mut exclusive = fs::OpenOptions::new();
        let file = exclusive.write(true).share_mode(0);
        let file = file.open(t.root.join("y.wav")).unwrap();
        t.hint("x.wav", EventKind::Remove(RemoveKind::Any));
        t.hint("y.wav", EventKind::Create(CreateKind::Any));
        // Nor after a new notice of that name.
        pause(350);
        t.hint("y.wav", EventKind::Modify(ModifyKind::Any));
        pause(250);
        drop(file);
        let row = t.wait("y.wav", 1).remove(0);
        assert_eq!(row["kind"], "moved", "{row}");
        assert!(t.rows("x.wav").is_empty());

        // Files that need no comparison are read while others wait for one.
        let mut t = Others::new(|_| {});
        let hold = decoders(&stop);
        for n in 0..12 {
            t.save(&format!("{n}.txt"), "text");
        }
        pause(400);
        for bytes in ["one", "longer", "the last"] {
            t.save("x.wav", bytes);
            pause(600);
        }
        drop(hold);
        let sizes: Vec<_> = t
            .wait("x.wav", 3)
            .iter()
            .map(|r| r["after"].clone())
            .collect();
        assert_eq!(sizes, ["3", "6", "8"]);

        // One large file being read elsewhere does not stop the others.
        let mut t = Others::new(|_| {});
        let hold = Execution::large(&stop).unwrap();
        t.save("large.wav", vec![7; 9 * 1024 * 1024]);
        t.save("large.txt", vec![b'a'; 9 * 1024 * 1024]);
        pause(300);
        t.save("x.wav", "small");
        t.wait("x.wav", 1);
        t.wait("large.wav", 1);
        t.wait("large.txt", 1);
        drop(hold);

        // A deletion is recorded although files to compare never stop coming.
        const GONE: [&str; 2] = ["x.wav", "x.txt"];
        let mut t = Others::new(|root| {
            GONE.iter()
                .for_each(|name| fs::write(root.join(name), "old").unwrap());
        });
        for name in GONE {
            fs::remove_file(t.root.join(name)).unwrap();
            t.hint(name, EventKind::Remove(RemoveKind::Any));
        }
        let begun = Instant::now();
        let mut n = 0;
        while GONE.iter().any(|name| t.rows(name).is_empty()) {
            if begun.elapsed() > Duration::from_secs(4) {
                let done = (0..n).filter(|n| !t.rows(&format!("{n}.txt")).is_empty());
                panic!("{n} saves, {} recorded", done.count());
            }
            // Comparing one takes longer than the time to the next.
            for _ in 0..2 {
                n += 1;
                t.save(&format!("{n}.txt"), "word ".repeat(400 + n));
            }
            pause(15);
        }
        assert!(GONE.iter().all(|n| t.rows(n)[0]["kind"] == "deleted"));
        assert!(!t.lost.load(Ordering::Acquire));
    }
}
