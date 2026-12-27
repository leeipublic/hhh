//! Kill the real writer after validating every child but before SQLite commit.
//! Only event delivery is injected, using the identity of the renamed directory.
use super::Tracker;
#[cfg(target_os = "macos")]
use super::native_pairs;
use crate::store::Store;
use rusqlite::Connection;
use std::{
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const CHILD: &str = "HHH_TEST_FOLDER_WRITER_CHILD";
const KEY: [u8; 32] = [93; 32];
const FILES: [&str; 3] = ["a.tscn", "sub/b.tscn", "sub/deep/c.tscn"];

/// A name as the history stores it on this system.
fn stored(name: &str) -> String {
    name.replace('/', std::path::MAIN_SEPARATOR_STR)
}

pub(super) fn checkpoint() {
    if std::env::var_os(CHILD).is_some() {
        assert!(Path::new("isolated").is_file());
        let ready = if std::env::var(CHILD).unwrap() == "2" {
            "prepared-again"
        } else {
            "prepared"
        };
        fs::write(ready, []).unwrap();
        std::thread::sleep(Duration::from_secs(30));
        panic!("parent did not kill writer");
    }
}

fn open(base: &Path) -> Tracker {
    Tracker::with_key(&base.join("input"), &base.join("history"), &[], KEY).unwrap()
}

fn save(path: &Path, name: &str) {
    fs::write(
        path,
        format!("[gd_scene format=3]\n[node name=\"{name}\" type=\"Node\"]\n"),
    )
    .unwrap();
}

fn moves(db: &Path) -> i64 {
    let conn = Connection::open(db).unwrap();
    if !conn.table_exists(None, "live_folder_moves").unwrap() {
        return 0;
    }
    conn.query_row("SELECT count(*) FROM live_folder_moves", [], |row| {
        row.get(0)
    })
    .unwrap()
}

#[test]
fn killed_folder_writer_recovers_once_and_preserves_offline_parent() {
    if std::env::var_os(CHILD).is_some() {
        let base = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert!(base.join("isolated").is_file());
        let mut t = open(&base);
        t.reconcile().unwrap();
        assert_eq!(t.rows().unwrap().len(), FILES.len());
        let from = base.join("input/before");
        let to = base.join("input/after");
        #[cfg(target_os = "macos")]
        let inode = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&from).unwrap());
        fs::rename(&from, &to).unwrap();
        #[cfg(target_os = "macos")]
        t.folder_event(native_pairs::Directory {
            from,
            to,
            inode,
            at: Instant::now(),
        })
        .unwrap();
        #[cfg(windows)]
        t.folder_moved(from, to).unwrap();
        panic!("move never reached precommit checkpoint");
    }

    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("input");
    let db = base.join("history");
    fs::create_dir_all(root.join("before/sub/deep")).unwrap();
    fs::write(base.join("isolated"), []).unwrap();
    for (index, name) in FILES.iter().enumerate() {
        save(&root.join("before").join(name), &format!("Node{index}"));
    }
    // Crash once during the live move and again during automatic recovery.
    for (attempt, marker) in [("1", "prepared"), ("2", "prepared-again")] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .current_dir(&base)
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, attempt)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let ready = base.join(marker);
        while !ready.exists() && Instant::now() < deadline {
            assert!(child.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        child.kill().unwrap();
        let ended = child.wait().unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&ended),
            Some(9)
        );
        #[cfg(windows)]
        assert_eq!(ended.code(), Some(1));
        assert!(ready.exists());
        assert_eq!(moves(&db), 0);
    }

    let read = Store::open(&db, &root, KEY).unwrap();
    assert_eq!(moves(&db), 0);
    assert_eq!(read.rows().unwrap().len(), FILES.len());
    let original = FILES.map(|name| {
        assert!(
            read.head(&stored(&format!("after/{name}")))
                .unwrap()
                .is_none()
        );
        read.head(&stored(&format!("before/{name}")))
            .unwrap()
            .unwrap()
    });

    for _ in 0..2 {
        let mut resumed = open(&base);
        resumed.reconcile().unwrap();
        assert_eq!(
            resumed.rows().unwrap().len(),
            FILES.len(),
            "restart duplicated moved children"
        );
        assert_eq!(moves(&db), 1);
        for (name, old) in FILES.iter().zip(&original) {
            assert!(
                read.head(&stored(&format!("before/{name}")))
                    .unwrap()
                    .is_none()
            );
            let current = read
                .head(&stored(&format!("after/{name}")))
                .unwrap()
                .unwrap();
            assert_eq!(current.id, old.id);
            assert_eq!(current.identity, old.identity);
            assert_eq!(current.hash, old.hash);
        }
    }

    let edited = stored(&format!("after/{}", FILES[2]));
    save(&root.join(&edited), "Offline");
    let mut resumed = open(&base);
    resumed.reconcile().unwrap();
    let rows = resumed.rows().unwrap();
    assert_eq!(rows.len(), FILES.len() + 1);
    let row = rows.last().unwrap();
    assert_eq!(row["previous"], original[2].id);
    assert_eq!(row["record"]["observation"]["source"], "rescan");
    assert!(row["record"].get("observed_at").is_none());
    assert_eq!(row["id"], read.head(&edited).unwrap().unwrap().id);
    assert_eq!(moves(&db), 1);
}

#[test]
fn recovery_rechecks_the_grant_and_the_entire_tree_before_moving_any_child() {
    for change in [
        "source-returned",
        "new-parent",
        "new-file",
        "new-sibling",
        "excluded",
        "edit",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("input");
        let from = root.join("before");
        let to = root.join("after");
        fs::create_dir_all(from.join("sub/deep")).unwrap();
        for name in FILES {
            save(&from.join(name), "first");
        }
        let mut t = open(&base);
        t.reconcile().unwrap();
        fs::rename(&from, &to).unwrap();
        let children = t.scope.moved_children(&from, &to).unwrap();
        let tree = super::folder_recovery::signature(&t.scope, &from, &to, &children).unwrap();
        let members = FILES.map(|name| {
            (
                stored(&format!("before/{name}")),
                stored(&format!("after/{name}")),
                t.scope.open(&to.join(name)).unwrap().identity,
            )
        });
        let prior = t.store.head(&members[2].0).unwrap().unwrap().id;
        t.store
            .prepare_folder(t.epoch, "before", "after", &members, tree)
            .unwrap();
        drop(t);
        let mut exclusions = vec![];
        let child = to.join(FILES[2]);
        match change {
            "source-returned" => fs::create_dir(&from).unwrap(),
            "new-parent" => {
                fs::rename(to.join("sub/deep"), base.join("held")).unwrap();
                fs::create_dir(to.join("sub/deep")).unwrap();
                fs::rename(base.join("held/c.tscn"), &child).unwrap();
            }
            "new-file" => {
                fs::rename(&child, base.join("held")).unwrap();
                fs::copy(base.join("held"), &child).unwrap();
            }
            "new-sibling" => save(&to.join("extra.tscn"), "extra"),
            "excluded" => exclusions.push("after/sub".into()),
            "edit" => save(&child, "offline"),
            _ => unreachable!(),
        }
        let db = base.join("history");
        let mut resumed = Tracker::with_key(&root, &db, &exclusions, KEY).unwrap();
        assert!(resumed.store.pending_folder().unwrap().is_none());
        if change == "edit" {
            resumed.reconcile().unwrap();
            let rows = resumed.rows().unwrap();
            assert_eq!(rows.len(), 4);
            assert_eq!(rows[3]["previous"], prior);
            assert_eq!(rows[3]["record"]["observation"]["source"], "rescan");
            assert_eq!(moves(&db), 1);
        } else {
            assert_eq!(moves(&db), 0, "{change}");
            for (old, new, _) in &members {
                assert!(resumed.store.head(old).unwrap().is_some());
                assert!(resumed.store.head(new).unwrap().is_none());
            }
        }
    }
}
