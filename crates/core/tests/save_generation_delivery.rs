//! Saves of many files that settle at the same moment. Every settled save
//! must be committed before the next one overwrites it, and handed to the
//! host exactly once in the very call that committed it, however slowly the
//! host refreshes its history. Synthetic files only.
#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
#[path = "../../../fixtures/mixed.rs"]
mod mixed;

use hhh_core::{
    scope::Scope,
    store::Store,
    watch::{Saved, Tracker},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

const KEY: [u8; 32] = [23; 32];
/// Work a host does after each delivering call: it reads the whole history
/// again. A large history on a busy computer takes this long.
const REFRESH: Duration = Duration::from_millis(40);
const LIMIT: Duration = Duration::from_secs(20);
/// The time between two saves of the same file. Windows takes an early sample
/// of these formats. Elsewhere some of them settle for a full second first.
fn pace(ms: u64) -> Duration {
    Duration::from_millis(if cfg!(windows) { ms } else { ms + 1000 })
}

/// The reader slots are shared by the process, so these tests take turns.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

fn step(t: &mut Tracker, wait: Duration) -> Vec<Saved> {
    t.tick_batch(wait).unwrap()
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Path, generation, digest and parent digest of one save.
type Generation = (String, usize, String, Option<String>);

struct Trial {
    _dir: tempfile::TempDir,
    root: PathBuf,
    db: PathBuf,
    written: BTreeMap<String, Vec<String>>,
    delivered: BTreeMap<String, Vec<(i64, String, Option<i64>)>>,
    calls: usize,
}

impl Trial {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("input");
        fs::create_dir(&root).unwrap();
        Self {
            root,
            db: base.join("history.sqlite"),
            _dir: dir,
            written: BTreeMap::new(),
            delivered: BTreeMap::new(),
            calls: 0,
        }
    }
    fn open(&self) -> Tracker {
        Tracker::with_key(&self.root, &self.db, &[], KEY).unwrap()
    }
    fn store(&self) -> Store {
        Store::open(&self.db, &self.root, KEY).unwrap()
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn note(&mut self, name: &str, bytes: &[u8]) {
        self.written
            .entry(name.into())
            .or_default()
            .push(hash(bytes));
    }
    fn write(&mut self, name: &str, bytes: &[u8]) {
        fs::write(self.path(name), bytes).unwrap();
        self.note(name, bytes);
    }
    /// One call into the watcher, then what a host does with its result.
    fn call(&mut self, t: &mut Tracker, store: &Store) -> usize {
        let saves = step(t, Duration::from_millis(20));
        if saves.is_empty() {
            return 0;
        }
        self.calls += 1;
        std::thread::sleep(REFRESH);
        let rows = t.rows().unwrap();
        for saved in &saves {
            let row = rows.iter().find(|r| r["id"] == saved.row).unwrap();
            let name = row["relative"].as_str().unwrap();
            let head = store.head(name).unwrap().unwrap();
            assert_eq!(head.id, saved.row, "a delivered save is already history");
            assert_eq!(saved.source, "local_snapshot");
            assert!(saved.received.is_some() && saved.generation.is_some());
            self.delivered.entry(name.into()).or_default().push((
                saved.row,
                head.hash,
                row["previous"].as_i64(),
            ));
        }
        saves.len()
    }
    fn pump(&mut self, t: &mut Tracker, store: &Store, until: Instant) {
        while Instant::now() < until {
            self.call(t, store);
        }
    }
    fn finish(&mut self, t: &mut Tracker, store: &Store) {
        let start = Instant::now();
        let mut quiet = Instant::now();
        while quiet.elapsed() < Duration::from_millis(1200) || t.pending() > 0 {
            assert!(start.elapsed() < LIMIT, "issues={:?}", t.issues());
            if self.call(t, store) > 0 {
                quiet = Instant::now();
            }
        }
    }
    fn expected(&self) -> Vec<Generation> {
        self.written
            .iter()
            .flat_map(|(name, all)| {
                all.iter().enumerate().map(|(i, hash)| {
                    let parent = i.checked_sub(1).map(|p| all[p].clone());
                    (name.clone(), i, hash.clone(), parent)
                })
            })
            .collect()
    }
    /// In the order the host received them. Never sorted by time.
    fn received(&self) -> Vec<Generation> {
        self.delivered
            .iter()
            .flat_map(|(name, all)| {
                all.iter().enumerate().map(|(i, (_, hash, previous))| {
                    let parent = previous.map(|id| {
                        let found = all.iter().find(|(row, ..)| *row == id);
                        found.expect("parent of another file").1.clone()
                    });
                    (name.clone(), i, hash.clone(), parent)
                })
            })
            .collect()
    }
    /// Everything written was delivered once, in order, on its own parent,
    /// and a restart changes nothing.
    fn check(&self, t: Tracker) {
        assert_eq!(
            self.received(),
            self.expected(),
            "missing, stale or duplicate generation"
        );
        let persisted_rows = t.rows().unwrap();
        assert_eq!(persisted_rows.len(), self.expected().len());
        drop(t);
        let mut again = self.open();
        again.reconcile().unwrap();
        let reopened_rows = again.rows().unwrap();
        assert_eq!(
            reopened_rows, persisted_rows,
            "restart changed committed history"
        );
        assert_eq!(self.store().queue_status().unwrap().pending, 0);
    }
}

fn scene(text: &str) -> Vec<u8> {
    format!("[gd_scene format=3]\n[node name=\"{text}\" type=\"Node\"]\n").into_bytes()
}

#[test]
fn a_slow_host_receives_every_file_of_a_burst_before_the_next_save() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    let staging = trial.db.with_extension("staging");
    fs::create_dir(&staging).unwrap();
    for state in 0..3 {
        mixed::write_set(&staging, &format!("state {state}"));
        let start = Instant::now();
        for entry in fs::read_dir(&staging).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            let bytes = fs::read(&path).unwrap();
            trial.write(&name, &bytes);
        }
        trial.pump(&mut t, &store, start + pace(1200));
    }
    trial.finish(&mut t, &store);
    eprintln!("delivering calls={} saves=39", trial.calls);
    trial.check(t);
}

#[test]
fn two_files_saved_together_keep_their_generations_apart() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    for state in 0..4 {
        let start = Instant::now();
        for name in ["left.tscn", "right.tscn"] {
            trial.write(name, &scene(&format!("{name} {state}")));
        }
        trial.pump(&mut t, &store, start + pace(1100));
    }
    trial.finish(&mut t, &store);
    trial.check(t);
}

/// Applications save by writing a temporary file and moving it into place.
#[test]
fn an_atomic_replacement_joins_the_burst_it_belongs_to() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    for state in 0..4 {
        let start = Instant::now();
        for name in ["a.tscn", "b.tscn", "c.tscn", "d.tscn"] {
            trial.write(name, &scene(&format!("{name} {state}")));
        }
        let bytes = scene(&format!("replaced {state}"));
        let swap = trial.path("swap.tmp");
        fs::write(&swap, &bytes).unwrap();
        fs::rename(&swap, trial.path("target.tscn")).unwrap();
        trial.note("target.tscn", &bytes);
        trial.pump(&mut t, &store, start + pace(1400));
    }
    trial.finish(&mut t, &store);
    trial.check(t);
}

/// The same way of saving, for every format and no slower than saves that
/// write into the file. Each version still follows the one it replaced.
#[cfg(windows)]
#[test]
fn replaced_documents_keep_every_save_one_second_apart() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    let staging = trial.db.with_extension("staging");
    fs::create_dir(&staging).unwrap();
    for state in 0..4 {
        mixed::write_set(&staging, &format!("state {state}"));
        let start = Instant::now();
        for entry in fs::read_dir(&staging).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            let bytes = fs::read(&path).unwrap();
            let swap = trial.path(&format!("{name}.tmp"));
            fs::write(&swap, &bytes).unwrap();
            fs::rename(&swap, trial.path(&name)).unwrap();
            trial.note(&name, &bytes);
        }
        trial.pump(&mut t, &store, start + Duration::from_millis(1000));
    }
    trial.finish(&mut t, &store);
    trial.check(t);
}

/// The size of a document changes nothing about how soon it may be read. The
/// small file saved with it is kept as well.
#[cfg(windows)]
#[test]
fn large_documents_keep_every_save_beside_a_small_one() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    // Without optimization the digests of both files take 0.7 s. Only the
    // pace of an optimized build tells the two schedules apart. The unit
    // tests of the watcher do so in every build.
    let pace = if cfg!(debug_assertions) { 1900 } else { 1000 };
    let mut bytes = vec![b'x'; 8 * 1024 * 1024];
    bytes[..12].copy_from_slice(b"BLENDER-v300");
    for state in 0..4u8 {
        let start = Instant::now();
        *bytes.last_mut().unwrap() = b'a' + state;
        trial.write("paint.blend", &bytes);
        let swap = trial.path("swap.tmp");
        fs::write(&swap, &bytes).unwrap();
        fs::rename(&swap, trial.path("swapped.blend")).unwrap();
        trial.note("swapped.blend", &bytes);
        trial.write("scene.tscn", &scene(&format!("state {state}")));
        trial.pump(&mut t, &store, start + Duration::from_millis(pace));
    }
    trial.finish(&mut t, &store);
    trial.check(t);
}

/// The new file can still be written after it took the document's name. Only
/// what stayed unchanged for the whole quiet period is a version.
#[cfg(windows)]
#[test]
fn a_replaced_document_still_being_written_is_not_a_version() {
    let _turn = turn();
    for late in [300, 600, 700] {
        let mut trial = Trial::new();
        let mut t = trial.open();
        let store = trial.store();
        trial.write("plan.tscn", &scene("before"));
        trial.finish(&mut t, &store);
        let whole = scene("replaced and completed");
        let (head, tail) = whole.split_at(whole.len() - 12);
        let swap = trial.path("swap.tmp");
        fs::write(&swap, head).unwrap();
        fs::rename(&swap, trial.path("plan.tscn")).unwrap();
        let start = Instant::now();
        trial.pump(&mut t, &store, start + Duration::from_millis(late));
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(trial.path("plan.tscn"))
            .unwrap();
        std::io::Write::write_all(&mut file, tail).unwrap();
        drop(file);
        let written = Instant::now();
        trial.note("plan.tscn", &whole);
        while trial.delivered["plan.tscn"].len() < 2 {
            assert!(written.elapsed() < LIMIT);
            trial.call(&mut t, &store);
        }
        assert!(
            written.elapsed() >= Duration::from_millis(750),
            "late={late}"
        );
        trial.finish(&mut t, &store);
        // Writing on after the rename withdraws the proof of the earlier
        // file, so only the contents are compared here.
        let kept: Vec<_> = trial.delivered["plan.tscn"].iter().map(|x| &x.1).collect();
        assert_eq!(kept, trial.written["plan.tscn"].iter().collect::<Vec<_>>());
    }
}

/// An empty file can take a new document's name before its contents are
/// written. That is no reason to skip the quiet period after the last write.
#[cfg(windows)]
#[test]
fn a_new_name_filled_later_still_waits_for_quiet() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    let staging = trial.db.with_extension("staging");
    fs::create_dir(&staging).unwrap();
    fixture::write_docx(&staging.join("new.docx"), "complete", "synthetic");
    let bytes = fs::read(staging.join("new.docx")).unwrap();
    let swap = trial.path("swap.tmp");
    fs::write(&swap, []).unwrap();
    fs::rename(&swap, trial.path("new.docx")).unwrap();
    let start = Instant::now();
    trial.pump(&mut t, &store, start + Duration::from_millis(600));
    trial.write("new.docx", &bytes);
    let written = Instant::now();
    while trial.delivered.is_empty() {
        assert!(written.elapsed() < LIMIT);
        trial.call(&mut t, &store);
    }
    assert!(written.elapsed() >= Duration::from_millis(750));
    trial.finish(&mut t, &store);
    trial.check(t);
}

/// Without a proof the contents are kept, but never linked to the file that
/// held the name before: an older file put where the document was set aside,
/// or one recorded document renamed onto another. A file written for the save
/// is covered in windows_live_rename.rs.
#[cfg(windows)]
#[test]
fn an_unproven_replacement_is_kept_without_a_link() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    for name in ["a.tscn", "b.tscn", "c.tscn"] {
        trial.write(name, &scene(name));
    }
    let bytes = scene("set aside and replaced");
    fs::write(trial.path("new.tmp"), &bytes).unwrap();
    trial.finish(&mut t, &store);
    fs::rename(trial.path("c.tscn"), trial.path("old.tmp")).unwrap();
    fs::rename(trial.path("new.tmp"), trial.path("c.tscn")).unwrap();
    fs::remove_file(trial.path("old.tmp")).unwrap();
    trial.note("c.tscn", &bytes);
    fs::rename(trial.path("a.tscn"), trial.path("b.tscn")).unwrap();
    trial.note("b.tscn", &scene("a.tscn"));
    trial.finish(&mut t, &store);
    for name in ["b.tscn", "c.tscn"] {
        let kept = &trial.delivered[name];
        assert_eq!(
            kept.iter().map(|x| &x.1).collect::<Vec<_>>(),
            trial.written[name].iter().collect::<Vec<_>>()
        );
        assert_eq!(kept[1].2, None, "{name}");
    }
}

/// A file that cannot be opened never joins the burst. One that is merely
/// slow to read is covered next to the deadline, in watch_batch.rs.
#[cfg(windows)]
#[test]
fn a_locked_last_file_holds_back_no_other_save() {
    use std::os::windows::fs::OpenOptionsExt;
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let store = trial.store();
    let names = ["a.tscn", "b.tscn", "c.tscn", "d.tscn", "z.tscn"];
    let start = Instant::now();
    for name in names {
        trial.write(name, &scene(name));
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(trial.path("z.tscn"))
        .unwrap();
    trial.pump(&mut t, &store, start + pace(1400));
    assert_eq!(
        trial.delivered.keys().collect::<Vec<_>>(),
        ["a.tscn", "b.tscn", "c.tscn", "d.tscn"]
    );
    drop(lock);
    trial.finish(&mut t, &store);
    trial.check(t);
}

/// The owner disappears at many moments around the commit: before the bytes
/// settle, while verified results wait, and after the commit but before the
/// host used the result. The history then holds each state exactly once.
#[test]
fn an_interruption_around_the_commit_loses_and_repeats_nothing() {
    let _turn = turn();
    for after in [600, 740, 770, 800, 830, 900] {
        let mut trial = Trial::new();
        let names: Vec<_> = (0..8).map(|n| format!("{n}.tscn")).collect();
        let mut t = trial.open();
        let start = Instant::now();
        for name in &names {
            trial.write(name, &scene(name));
        }
        while start.elapsed() < Duration::from_millis(after) {
            // The host never gets to use what this call returned.
            step(&mut t, Duration::from_millis(5));
        }
        let committed = t.rows().unwrap();
        drop(t);
        let mut again = trial.open();
        again.reconcile().unwrap();
        let rows = again.rows().unwrap();
        assert_eq!(rows[..committed.len()], committed, "after={after}");
        let mut found: Vec<_> = rows
            .iter()
            .map(|r| r["relative"].as_str().unwrap().to_owned())
            .collect();
        found.sort();
        assert_eq!(found, names, "after={after}");
        for name in &names {
            let head = trial.store().head(name).unwrap().unwrap();
            assert_eq!(head.hash, trial.written[name][0]);
        }
        assert_eq!(trial.store().queue_status().unwrap().pending, 0);
    }
}

fn is(rows: &[serde_json::Value], name: &str) -> usize {
    rows.iter().filter(|r| r["relative"] == name).count()
}

/// Withdrawing one file while its save is still settling must keep it out of
/// the history without costing the other files of the burst theirs.
#[test]
fn a_withdrawn_file_is_never_committed_with_its_burst() {
    let _turn = turn();
    let mut trial = Trial::new();
    let private = trial.root.join("private");
    fs::create_dir(&private).unwrap();
    let mut t = Tracker::with_key(&trial.root, &trial.db, &["private".into()], KEY).unwrap();
    let mut store = trial.store();
    for name in ["a.tscn", "b.tscn", "c.tscn", "withdrawn.tscn"] {
        trial.write(name, &scene(name));
    }
    fs::write(private.join("never.tscn"), scene("never")).unwrap();
    let start = Instant::now();
    let mut withdrawn = false;
    while start.elapsed() < Duration::from_millis(2500) {
        if !withdrawn && start.elapsed() >= Duration::from_millis(600) {
            let identity = Scope::new(&trial.root, &[])
                .unwrap()
                .root_identity()
                .unwrap();
            store
                .bind_scope(identity, &["withdrawn.tscn".into()])
                .unwrap();
            withdrawn = true;
        }
        let _ = t.tick_batch(Duration::from_millis(10));
    }
    drop(t);
    // Ask for the heads: the history view hides an excluded file even if it
    // was recorded. The others must not depend on the restart below.
    assert!(store.head("withdrawn.tscn").unwrap().is_none());
    assert!(store.head("private/never.tscn").unwrap().is_none());
    for name in ["a.tscn", "b.tscn", "c.tscn"] {
        let head = store.head(name).unwrap().expect(name);
        assert_eq!(head.hash, trial.written[name][0]);
    }
    let mut again = Tracker::with_key(
        &trial.root,
        &trial.db,
        &["private".into(), "withdrawn.tscn".into()],
        KEY,
    )
    .unwrap();
    again.reconcile().unwrap();
    let rows = again.rows().unwrap();
    let unapproved_reads = is(&rows, "withdrawn.tscn")
        + rows
            .iter()
            .filter(|r| r["relative"].as_str().unwrap().contains("never"))
            .count();
    assert_eq!(unapproved_reads, 0);
    for name in ["a.tscn", "b.tscn", "c.tscn"] {
        assert_eq!(is(&rows, name), 1, "{name}");
    }
}

fn database(path: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).unwrap()
}

/// A write failure takes back the whole transaction. Nothing is delivered,
/// and the admitted saves are found again after a restart.
#[test]
fn a_failed_commit_delivers_nothing_and_a_restart_recovers_every_file() {
    let _turn = turn();
    let mut trial = Trial::new();
    let mut t = trial.open();
    let names: Vec<_> = (0..5).map(|n| format!("{n}.tscn")).collect();
    for name in &names {
        trial.write(name, &scene(name));
    }
    database(&trial.db)
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON versions
             BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;",
        )
        .unwrap();
    let start = Instant::now();
    let error = loop {
        assert!(start.elapsed() < LIMIT);
        match t.tick_batch(Duration::from_millis(10)) {
            Ok(saves) => assert!(saves.is_empty()),
            Err(e) => break e,
        }
    };
    assert_eq!(error, "storage");
    assert!(t.rows().unwrap().is_empty());
    drop(t);
    database(&trial.db)
        .execute_batch("DROP TRIGGER refuse")
        .unwrap();
    let mut again = trial.open();
    again.reconcile().unwrap();
    let rows = again.rows().unwrap();
    assert_eq!(rows.len(), names.len());
    for name in &names {
        assert_eq!(is(&rows, name), 1);
    }
}
