use super::*;
use crate::{
    scope::{FileCounts, InventoryPage, Stamp},
    store::catalog::{Catalog, IO, suggested},
};
use std::collections::BTreeSet;
enum Command {
    Fallback(PathBuf, Action, Option<Stamp>),
    Prepare,
    Bind(String, std::time::SystemTime),
    Scan,
    Touch(PathBuf, bool, bool, u64),
}
struct Page {
    files: Vec<(PathBuf, Option<Stamp>)>,
    counts: FileCounts,
    partial: bool,
    done: bool,
    incomplete: bool,
}
pub(super) struct Worker {
    task: Option<std::thread::JoinHandle<()>>,
    send: mpsc::SyncSender<Command>,
    recv: Receiver<Result<Page>>,
    cancel: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    incoming: Arc<std::sync::atomic::AtomicUsize>,
    enabled: Arc<AtomicBool>,
    skip: Arc<AtomicBool>,
    tracked: Arc<std::sync::atomic::AtomicUsize>,
    untracked: Arc<std::sync::atomic::AtomicUsize>,
    pub scanning: bool,
    source: Source,
    touched: BTreeSet<PathBuf>,
    counts: FileCounts,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Worker {
    pub fn start(
        scope: &Scope,
        path: &Path,
        key: [u8; 32],
        session: Option<String>,
        started: std::time::SystemTime,
    ) -> Result<Self> {
        let (send, rx) = mpsc::sync_channel(4096);
        let (tx, recv) = mpsc::sync_channel(8);
        let cancel = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        let incoming = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let enabled = Arc::new(AtomicBool::new(true));
        let untracked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tracked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let skip = Arc::new(AtomicBool::new(true));
        let mut state = State {
            skip: skip.clone(),
            tracked: tracked.clone(),
            untracked: untracked.clone(),
            rx,
            tx: tx.clone(),
            cancel: cancel.clone(),
            pending: pending.clone(),
            incoming: incoming.clone(),
            enabled: enabled.clone(),
            session,
            started,
        };
        let id = scope.root_identity()?;
        let (root, excluded, path) = (scope.root().to_owned(), scope.exclusions(), path.to_owned());
        let task = std::thread::Builder::new()
            .name("inventory".into())
            .spawn(move || {
                let result = (|| {
                    let scope = Scope::new(&root, &excluded)?;
                    if scope.root_identity()? != id {
                        return Err("root_changed");
                    }
                    state.run(&scope, &path, key)
                })();
                if let Err(e) = result {
                    let _ = tx.send(Err(e));
                }
            })
            .map_err(|_| "index")?;
        Ok(Self {
            task: Some(task),
            send,
            recv,
            cancel,
            pending,
            incoming,
            enabled,
            skip,
            tracked,
            untracked,
            scanning: true,
            source: Source::Recovery,
            touched: Default::default(),
            counts: Default::default(),
        })
    }
    pub(super) fn accepts_repair(&self, relative: &Path) -> bool {
        self.enabled.load(Ordering::Acquire)
            && !(self.skip.load(Ordering::Acquire) && suggested(relative))
    }
    pub fn busy(&self) -> bool {
        self.scanning
            || self.incoming.load(Ordering::Acquire) != 0
            || self.pending.load(Ordering::Acquire)
    }
    pub fn restart(&mut self) -> Result<()> {
        self.source = Source::Periodic;
        self.scanning = true;
        self.counts = Default::default();
        self.touched.clear();
        self.send.try_send(Command::Scan).map_err(|_| "index")
    }
    pub(super) fn fallback(
        &self,
        path: &Path,
        action: Action,
        stamp: Option<Stamp>,
        lost: &AtomicBool,
    ) {
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        self.incoming.fetch_add(1, Ordering::AcqRel);
        if self
            .send
            .try_send(Command::Fallback(path.to_owned(), action, stamp))
            .is_err()
        {
            self.incoming.fetch_sub(1, Ordering::AcqRel);
            lost.store(true, Ordering::Release);
        }
    }
    pub fn hint(&mut self, path: &Path, kind: EventKind, received: Instant, lost: &AtomicBool) {
        if eligible(path) && self.scanning && !matches!(kind, EventKind::Access(_)) {
            self.touched.insert(path.to_owned());
        }
        if !self.enabled.load(Ordering::Acquire)
            || !crate::scope::other(path)
            || matches!(kind, EventKind::Access(_))
        {
            return;
        }
        let create = matches!(
            kind,
            EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To))
        );
        let remove = matches!(
            kind,
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From))
        );
        self.incoming.fetch_add(1, Ordering::AcqRel);
        if self
            .send
            .try_send(Command::Touch(
                path.to_owned(),
                create,
                remove,
                std::time::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .saturating_sub(received.elapsed())
                    .as_millis() as u64,
            ))
            .is_err()
        {
            self.incoming.fetch_sub(1, Ordering::AcqRel);
            lost.store(true, Ordering::Release);
        }
    }
}
struct State {
    rx: Receiver<Command>,
    tx: mpsc::SyncSender<Result<Page>>,
    cancel: Arc<AtomicBool>,
    pending: Arc<AtomicBool>,
    incoming: Arc<std::sync::atomic::AtomicUsize>,
    enabled: Arc<AtomicBool>,
    skip: Arc<AtomicBool>,
    tracked: Arc<std::sync::atomic::AtomicUsize>,
    untracked: Arc<std::sync::atomic::AtomicUsize>,
    session: Option<String>,
    started: std::time::SystemTime,
}
struct Change {
    due: Instant,
    create: bool,
    remove: bool,
    at: u64,
    attempt: u8,
}
impl State {
    fn run(&mut self, scope: &Scope, path: &Path, key: [u8; 32]) -> Result<()> {
        let mut cat = Catalog::open(path, scope, key)?;
        self.skip.store(cat.policy.skip, Ordering::Release);
        self.enabled.store(cat.policy.enabled, Ordering::Release);
        cat.flush_repairs(path, scope, true)?;
        let mut pass = Some(InventoryPage::start(scope));
        let mut queue = BTreeMap::<PathBuf, Change>::new();
        let mut retired = BTreeSet::new();
        // Local diagnostics only. Never use these compact keys to decide eligibility.
        use std::hash::BuildHasher;
        let codes = std::collections::hash_map::RandomState::new();
        let mut unavailable = std::collections::HashSet::<u64>::new();
        let mut periodic = false;
        let mut partial = false;
        let mut tracked = BTreeSet::new();
        let mut removals = BTreeMap::<PathBuf, Instant>::new();
        let mut warmed = BTreeMap::new();
        for p in cat.candidates(scope)? {
            if self.cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            if let Ok(f) = scope.open(&p) {
                warmed.insert(p, f.into_stamp());
            }
        }
        if !warmed.is_empty() {
            self.tx
                .send(Ok(Page {
                    files: warmed
                        .iter()
                        .map(|(p, s)| (p.clone(), Some(s.clone())))
                        .collect(),
                    counts: FileCounts::default(),
                    partial: false,
                    done: false,
                    incomplete: false,
                }))
                .map_err(|_| "cancelled")?;
        }
        let mut directories = BTreeSet::new();
        while !self.cancel.load(Ordering::Acquire) {
            let delay = if pass.is_some() {
                Duration::ZERO
            } else {
                Duration::from_millis(40)
            };
            for i in 0..128 {
                match self
                    .rx
                    .recv_timeout(if i == 0 { delay } else { Duration::ZERO })
                {
                    Ok(Command::Fallback(p, action, stamp)) => {
                        if cat.policy.enabled
                            && !(cat.policy.skip && suggested(scope.approved(&p)?))
                        {
                            if action == Action::Remove {
                                self.pending.store(true, Ordering::Release);
                                self.incoming.fetch_sub(1, Ordering::AcqRel);
                                if removals.len() >= 4096 {
                                    self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                                    return Ok(());
                                }
                                removals.insert(p, Instant::now() + Duration::from_millis(1450));
                                continue;
                            }
                            removals.remove(&p);
                            if action == Action::Recover {
                                cat.flush_repairs(path, scope, true)?;
                            }
                            let result = cat.promote_skipped(
                                scope,
                                &p,
                                stamp,
                                action,
                                self.session.as_deref(),
                            );
                            match result {
                                Ok(true) => {
                                    tracked.insert(p);
                                }
                                Ok(false) => {
                                    tracked.remove(&p);
                                }
                                Err("unstable" | "locked")
                                    if !cat.quiet || action == Action::Detailed =>
                                {
                                    tracked.remove(&p);
                                }
                                Err("locked" | "unstable") => {
                                    self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                                    return Ok(());
                                }
                                Err(e) => return Err(e),
                            }
                            self.tracked.store(tracked.len(), Ordering::Release);
                        }
                        self.incoming.fetch_sub(1, Ordering::AcqRel);
                    }
                    Ok(Command::Prepare) => {
                        cat.quiet = true;
                        self.session = None;
                    }
                    Ok(Command::Bind(s, bound)) => {
                        if cat.quiet {
                            self.started = bound;
                        }
                        cat.quiet = false;
                        self.session = Some(s)
                    }
                    Ok(Command::Scan) => {
                        periodic = true;
                        partial = false;
                        pass = Some(InventoryPage::start(scope));
                        retired.clear();
                        cat.suggested = 0;
                        cat.bytes = 0;
                    }
                    Ok(Command::Touch(p, create, remove, at)) => {
                        self.pending.store(true, Ordering::Release);
                        self.incoming.fetch_sub(1, Ordering::AcqRel);
                        if !cat.policy.enabled || cat.policy.skip && suggested(scope.approved(&p)?)
                        {
                            continue;
                        }
                        if queue.len() >= 4096 {
                            self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                            return Ok(());
                        }
                        let at = queue.get(&p).map_or(at, |e| e.at);
                        let create = create || queue.get(&p).is_some_and(|e| e.create);
                        queue.insert(
                            p,
                            Change {
                                due: Instant::now()
                                    + Duration::from_millis(if remove { 430 } else { 200 }),
                                create,
                                remove,
                                at,
                                attempt: 0,
                            },
                        );
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Err(_) => break,
                }
            }
            for _ in 0..8 {
                let Some(p) = queue
                    .iter()
                    .filter(|(_, e)| e.due <= Instant::now())
                    .min_by_key(|(_, e)| (e.remove, e.due))
                    .map(|(p, _)| p.clone())
                else {
                    break;
                };
                let mut e = queue.remove(&p).unwrap();
                if self.cancel.load(Ordering::Acquire) {
                    return Ok(());
                }
                if !e.remove && scope.folder_id(&p).is_ok() {
                    if e.create {
                        directories.insert(p);
                        if directories.len() > 256 {
                            self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                            return Ok(());
                        }
                    }
                    continue;
                }
                // A verified rename retires the source. Do not count the trailing remove twice.
                if e.remove && cat.missing(scope, &p)? {
                    unavailable.remove(&codes.hash_one(&p));
                    continue;
                }
                scope.verified_selection()?;
                let (sample, creation) = cat.sample_hint(scope, &p, e.create, self.started);
                // An undirected rename can deliver the missing source first.
                // Give the destination the same head start as a paired rename.
                // observe() still verifies identity and absence before logging.
                if !e.remove
                    && sample.is_err()
                    && scope
                        .parent_identity(&p)
                        .is_ok_and(|parent| scope.confirmed_absent(&p, &parent) == Ok(true))
                {
                    e.remove = true;
                    e.due = Instant::now() + Duration::from_millis(230);
                    queue.insert(p, e);
                    continue;
                }
                let denied = matches!(sample, Err("outside_scope"));
                let readable = sample.is_ok();
                let observed = cat.transaction(|cat| {
                    let result = cat.observe(
                        scope,
                        &p,
                        self.session.as_deref(),
                        creation,
                        e.at,
                        (e.attempt >= 4, sample),
                    );
                    if self.cancel.load(Ordering::Acquire) {
                        return Err("cancelled");
                    }
                    scope.verified_selection()?;
                    result
                });
                if observed == Err("locked") && !denied && e.attempt < 4 {
                    e.attempt += 1;
                    e.due = Instant::now() + Duration::from_millis(250);
                    queue.insert(p, e);
                } else {
                    if observed == Err("locked") && !readable {
                        // Scope was rechecked in the transaction. A single inaccessible
                        // leaf must not kill the worker or reuse its old size.
                        cat.forget(scope, &p)?;
                        unavailable.insert(codes.hash_one(&p));
                    } else {
                        observed?;
                        if readable || e.remove {
                            unavailable.remove(&codes.hash_one(&p));
                        } else {
                            unavailable.insert(codes.hash_one(&p));
                        }
                    }
                    if pass.is_some() {
                        retired.insert(p);
                    }
                }
            }
            if !removals.is_empty() {
                let now = Instant::now();
                let expired: Vec<_> = removals
                    .iter()
                    .filter(|(_, due)| **due <= now)
                    .take(8)
                    .map(|(p, _)| p.clone())
                    .collect();
                for p in expired {
                    removals.remove(&p);
                    cat.promote_skipped(scope, &p, None, Action::Remove, self.session.as_deref())?;
                    tracked.remove(&p);
                }
                self.tracked.store(tracked.len(), Ordering::Release);
            }
            self.untracked.store(unavailable.len(), Ordering::Release);
            self.pending.store(
                !removals.is_empty()
                    || !queue.is_empty()
                    || !directories.is_empty()
                    || pass.is_some() && periodic,
                Ordering::Release,
            );
            if pass.is_none() && !directories.is_empty() {
                periodic = true;
                // A new directory is not a reason to revisit the whole project.
                partial = true;
                pass = Some(InventoryPage::subtrees(
                    scope,
                    std::mem::take(&mut directories),
                ));
            }
            let Some(page) = &mut pass else { continue };
            #[cfg(windows)]
            if cat.policy.enabled && cat.policy.skip {
                page.suggested = Some((0, 0));
            }
            if cat.policy.enabled {
                page.extra = Some(vec![])
            }
            let mut files = vec![];
            let mut candidates = vec![];
            {
                // Batch small directory slices into one catalog transaction.
                // Release the cross-project enumeration lock after each slice,
                // and never accumulate multiple batches of open documents.
                let bulk = !periodic && queue.is_empty() && removals.is_empty();
                let start = Instant::now();
                loop {
                    {
                        let _guard = IO.lock().map_err(|_| "index")?;
                        page.step_bounded(scope, bulk, |p, f| files.push((p, f)))?;
                    }
                    if !bulk
                        || !files.is_empty()
                        || !page.more()
                        || page.extra.as_ref().is_none_or(|v| v.len() >= 512)
                        || start.elapsed() >= Duration::from_millis(40)
                        || self.incoming.load(Ordering::Acquire) != 0
                        || self.cancel.load(Ordering::Acquire)
                    {
                        break;
                    }
                }
                #[cfg(windows)]
                if let Some((count, bytes)) = page.suggested.take() {
                    cat.suggested += count;
                    cat.bytes += bytes;
                }
                let mut extra = vec![];
                let mut batch = vec![];
                let mut suggestions = crate::scope::PageDirectory::default();
                if let Some(paths) = &mut page.extra {
                    for p in paths.drain(..) {
                        if self.cancel.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        // FSEvents may deliver an old create while the first
                        // page is pending. Keep its baseline for comparison.
                        let queued = queue.get(&p).is_some_and(|e| {
                            !cfg!(target_os = "macos") || periodic || !e.create || e.remove
                        });
                        if queued || retired.contains(&p) {
                            continue;
                        }
                        // Suggested directories still report readable sizes. Reuse
                        // the checked parent, and never read contents just for counts.
                        if (cat.policy.skip || periodic) && suggested(scope.approved(&p)?) {
                            if let Ok(file) = suggestions.open(scope, &p) {
                                cat.suggested += 1;
                                cat.bytes += u128::from(file.size)
                            }
                            if cat.policy.skip {
                                continue;
                            }
                        }
                        if periodic && !cat.missing(scope, &p)? {
                            cat.recheck(scope, &p)?;
                            continue;
                        }
                        batch.push(p);
                    }
                    let samples = cat.sample_page(scope, &batch, &self.cancel)?;
                    for (p, sample) in batch.into_iter().zip(samples) {
                        match sample {
                            Ok(entry) => {
                                if !cat.policy.skip && !periodic && suggested(scope.approved(&p)?) {
                                    cat.suggested += 1;
                                    cat.bytes += u128::from(entry.size);
                                }
                                unavailable.remove(&codes.hash_one(&p));
                                extra.push((p, entry));
                            }
                            Err(reason) => {
                                // Do not retry forbidden aliases. Give temporary sharing
                                // failures a bounded retry without stalling other pages.
                                unavailable.insert(codes.hash_one(&p));
                                if reason != "outside_scope" && queue.len() < 256 {
                                    self.pending.store(true, Ordering::Release);
                                    queue.insert(
                                        p,
                                        Change {
                                            due: Instant::now() + Duration::from_millis(250),
                                            create: false,
                                            remove: false,
                                            at: 0,
                                            attempt: 1,
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
                if !files.is_empty() || !extra.is_empty() {
                    cat.transaction(|cat| {
                        for (p, f) in files {
                            let stamp = f.as_ref().map(crate::scope::Opened::stamp);
                            if let Some(file) = f
                                && cat.baseline(scope, &p, file, true, false).is_err()
                            {
                                page.incomplete = true;
                            }
                            if stamp.is_none() || warmed.remove(&p).as_ref() != stamp.as_ref() {
                                candidates.push((p, stamp));
                            }
                        }
                        for (p, e) in extra {
                            cat.save_sample(scope, &p, e)?;
                        }
                        if self.cancel.load(Ordering::Acquire) {
                            return Err("cancelled");
                        }
                        scope.verified_selection()?;
                        Ok(())
                    })?;
                }
            }
            self.untracked.store(unavailable.len(), Ordering::Release);
            let done = !page.more();
            if done {
                scope.verified_selection()?;
            }
            if done && !partial && !self.cancel.load(Ordering::Acquire) {
                cat.summary(&page.counts, !page.incomplete)?;
            }
            self.tx
                .send(Ok(Page {
                    files: candidates,
                    counts: page.counts.clone(),
                    partial,
                    done,
                    incomplete: page.incomplete,
                }))
                .map_err(|_| "cancelled")?;
            if done {
                pass = None;
                retired.clear();
            }
        }
        Ok(())
    }
}
impl Tracker {
    /// Release the attached catalog before the desktop changes its policy.
    pub fn release_inventory(&mut self) {
        if let Some(mut worker) = self.index.take() {
            let task = worker.task.take();
            drop(worker); // disconnect both channels before joining a blocked sender
            if let Some(task) = task {
                let _ = task.join();
            }
        }
    }
    pub(super) fn quiet(&self) -> Result<()> {
        self.index
            .as_ref()
            .ok_or("index")?
            .send
            .try_send(Command::Prepare)
            .map_err(|_| "index")
    }
    pub fn bind_session(&mut self, s: &str) -> Result<()> {
        if let Some(w) = &self.index {
            w.send
                .try_send(Command::Bind(s.to_owned(), std::time::SystemTime::now()))
                .map_err(|_| "index")?;
        }
        self.session = Some(s.to_owned());
        Ok(())
    }
    pub fn inventory(&self) -> Option<Value> {
        self.index.as_ref().map(|w| {
            json!({
                "scanning": w.scanning,
                "counts": w.counts,
                "incomplete": self.incomplete,
                "pending": w.busy(),
                "untrackedOther":w.untracked.load(Ordering::Acquire),
                "skipped": self.skipped.len(), "byteTrackedSkipped":w.tracked.load(Ordering::Acquire).min(self.skipped.len()),
            })
        })
    }
    pub(super) fn read_index(&mut self) -> Result<()> {
        for _ in 0..4 {
            let Some(w) = &mut self.index else { break };
            let page = match w.recv.try_recv() {
                Ok(Err("overflow")) => {
                    self.lost.store(true, Ordering::Release);
                    break;
                }
                Ok(v) => v?,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => return Err("index"),
            };
            if !w.scanning {
                self.store.set_scan_dirty(self.epoch, true)?;
                self.checkpoint_open = true;
                w.scanning = true;
                w.source = Source::Periodic;
            }
            if !page.partial {
                w.counts = page.counts;
            }
            let source = w.source;
            let mut add = vec![];
            for (p, stamp) in page.files {
                if w.touched.contains(&p) || self.pending.jobs.contains_key(&p) {
                    continue;
                }
                if source == Source::Periodic
                    && !self.failed.contains_key(&p)
                    && self
                        .present
                        .get(&p)
                        .and_then(Option::as_ref)
                        .zip(stamp.as_ref())
                        .is_some_and(|(a, b)| a == b)
                {
                    continue;
                }
                if source == Source::Recovery
                    && let Some(stamp) = stamp
                {
                    self.recovery
                        .entry(p.clone())
                        .or_insert((Instant::now(), stamp));
                }
                add.push(p);
            }
            if page.done {
                w.scanning = false;
                w.touched.clear();
                if page.partial {
                    self.incomplete |= page.incomplete;
                } else {
                    self.incomplete = page.incomplete;
                    self.next_scan = Instant::now() + INTERVAL;
                }
            }
            for p in add {
                self.queue(p, source, None);
            }
        }
        Ok(())
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn initial_inventory_coalesces_progress_without_losing_a_baseline() {
    use crate::store::catalog::{Policy, Query, report};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    for i in 0..513 {
        std::fs::write(root.join(format!("{i}.bin")), []).unwrap();
    }
    let scope = Scope::new(&root, &[]).unwrap();
    for enabled in [false, true] {
        let key = [53; 32];
        let db = temp.path().join(format!("{enabled}.sqlite"));
        report(
            &db,
            &scope,
            key,
            Query {
                policy: Some(Policy {
                    enabled,
                    skip: true,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let mut w = Worker::start(&scope, &db, key, None, std::time::SystemTime::now()).unwrap();
        // The report needs fewer than one channel's worth of pages, and
        // completion must include the trailing entry of the partial batch.
        let mut messages = 0;
        loop {
            let pg = w
                .recv
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            messages += 1;
            if pg.done {
                assert_eq!(pg.counts.checked, 513);
                break;
            }
        }
        assert!(messages <= 8, "{enabled} generated {messages} messages");
        let con = rusqlite::Connection::open(db.with_extension("inventory")).unwrap();
        let rows: i64 = con
            .query_row("SELECT count(*) FROM files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, if enabled { 513 } else { 0 });
        w.cancel.store(true, Ordering::Release);
        w.task.take().unwrap().join().unwrap();
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn parked_watcher_gap_requires_a_new_verified_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("isolated.sqlite");
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    let mut t = Tracker::start_selected_using(&root, &db, &[], &id, |_| Ok([13; 32])).unwrap();
    let activate = |t: &mut Tracker| {
        let deadline = Instant::now() + Duration::from_secs(6);
        while !t.prepared() {
            assert!(Instant::now() < deadline);
            t.tick(Duration::from_millis(5)).unwrap();
        }
        t.activate_recording().unwrap();
    };
    t.prepare_recording().unwrap();
    activate(&mut t);
    t.park_recording().unwrap();
    t.lost.store(true, Ordering::Release);
    assert!(!t.prepared());
    activate(&mut t);
    t.release_inventory();
    let n: i64 = rusqlite::Connection::open(db.with_extension("inventory"))
        .unwrap()
        .query_row("SELECT max(n) FROM pass", [], |r| r.get(0))
        .unwrap();
    assert!(n > 1);
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn new_directory_scan_only_visits_its_subtree_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let new = root.join("added");
    let nested = new.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(root.join("unrelated.bin"), []).unwrap();
    std::fs::write(nested.join("item.bin"), []).unwrap();
    let scope = Scope::new(root, &[]).unwrap();
    let mut page = InventoryPage::subtrees(&scope, BTreeSet::from([new, nested]));
    while page.more() {
        page.step(&scope, |_, _| {}).unwrap();
    }
    assert_eq!(page.counts.checked, 1);
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod delayed_hints {
    use super::*;
    use crate::store::catalog::{Policy, Query, report};
    use notify::event::CreateKind;
    use std::fs;

    const KEY: [u8; 32] = [37; 32];

    fn project() -> (tempfile::TempDir, Scope, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("music");
        fs::create_dir(&root).unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        let db = base.join("records.sqlite");
        report(
            &db,
            &scope,
            KEY,
            Query {
                policy: Some(Policy {
                    enabled: true,
                    skip: true,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        (temp, scope, db)
    }

    fn finish_scan(worker: &mut Worker) {
        loop {
            if worker
                .recv
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap()
                .done
            {
                worker.scanning = false;
                return;
            }
        }
    }

    fn settle(worker: &Worker) {
        let deadline = Instant::now() + Duration::from_secs(6);
        while worker.busy() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn rename_any_preserves_identity_even_when_the_source_arrives_first() {
        let (_temp, scope, db) = project();
        let src = scope.root().join("source.wav");
        let dst = scope.root().join("target.wav");
        fs::write(&src, b"123").unwrap();
        let mut worker = Worker::start(
            &scope,
            &db,
            KEY,
            Some("session".into()),
            std::time::SystemTime::now(),
        )
        .unwrap();
        finish_scan(&mut worker);
        fs::rename(&src, &dst).unwrap();
        let lost = AtomicBool::new(false);
        let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Any));
        worker.hint(&src, rename, Instant::now(), &lost);
        std::thread::sleep(Duration::from_millis(40));
        worker.hint(&dst, rename, Instant::now(), &lost);
        settle(&worker);
        let r = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(r["totals"], json!({"moved":1}), "{r}");
        assert_eq!(r["net"], "0");
    }

    #[test]
    fn delayed_creation_distinguishes_a_new_file_from_an_old_large_file() {
        let (_temp, scope, db) = project();
        let old = scope.root().join("old.bin");
        let fresh = scope.root().join("live.bin");
        fs::write(&old, vec![1; 1024 * 1024 + 1]).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        // Hold the enumeration lock until the new file exists, then deliver
        // both notifications after their samples have been stored.
        let guard = IO.lock().unwrap();
        let mut worker = Worker::start(
            &scope,
            &db,
            KEY,
            Some("session".into()),
            std::time::SystemTime::now(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(30));
        fs::write(&fresh, b"123").unwrap();
        drop(guard);
        finish_scan(&mut worker);
        std::thread::sleep(Duration::from_millis(20));
        let lost = AtomicBool::new(false);
        for path in [&old, &fresh] {
            worker.hint(
                path,
                EventKind::Create(CreateKind::File),
                Instant::now(),
                &lost,
            );
        }
        settle(&worker);
        let r = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(r["totals"], json!({"added":1}), "{r}");
        assert_eq!(r["net"], "3");
        fs::write(&old, vec![2; 1024 * 1024 + 1]).unwrap();
        worker.hint(
            &old,
            EventKind::Modify(ModifyKind::Any),
            Instant::now(),
            &lost,
        );
        settle(&worker);
        let r = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(r["totals"]["unknown"], 1, "{r}");
    }

    #[test]
    fn missing_document_rename_does_not_block_preparation() {
        let (_temp, scope, db) = project();
        let mut t = Tracker::start_selected_using(
            scope.root(),
            &db,
            &[],
            &scope.root_identity().unwrap(),
            |_| Ok(KEY),
        )
        .unwrap();
        t.prepare_recording().unwrap();
        let src = scope.root().join("gone.tscn");
        let rename = EventKind::Modify(ModifyKind::Name(RenameMode::Any));
        t.event((Instant::now(), Event::new(rename).add_path(src.clone())))
            .unwrap();
        assert!(!t.pending.jobs.contains_key(&src));
        assert!(t.issues().is_empty());
        t.release_inventory();
    }
}
