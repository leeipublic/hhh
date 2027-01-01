use super::*;
use crate::{
    scope::{FileCounts, InventoryPage, Stamp},
    store::catalog::{Analysis, Catalog, Creation, Entry, IO, suggested},
};
use std::collections::BTreeSet;
enum Command {
    Fallback(PathBuf, Action, Option<Stamp>),
    Prepare,
    Bind(String, std::time::SystemTime),
    Scan,
    Touch(PathBuf, EventKind, u64, Instant, bool),
}
struct Page {
    files: Vec<(PathBuf, Option<Stamp>)>,
    counts: FileCounts,
    partial: bool,
    done: bool,
    incomplete: bool,
    network: bool,
    // Supported documents in this page that could not be opened or indexed.
    unreadable: Vec<PathBuf>,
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
// A rename with no direction can be the only notification for an
// entire incoming tree. It is not proof that a file was created.
fn may_arrive(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Modify(ModifyKind::Name(
                RenameMode::Any | RenameMode::To | RenameMode::Both
            ))
    )
}

impl Worker {
    #[cfg(test)]
    pub fn start(
        scope: &Scope,
        path: &Path,
        key: [u8; 32],
        session: Option<String>,
        started: std::time::SystemTime,
    ) -> Result<Self> {
        Self::start_using(scope, path, key, session, started, None)
    }
    pub fn start_using(
        scope: &Scope,
        path: &Path,
        key: [u8; 32],
        session: Option<String>,
        started: std::time::SystemTime,
        other: Option<bool>,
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
            #[cfg(windows)]
            adjusted: false,
        };
        let id = scope.root_identity()?;
        let (root, excluded, path) = (scope.root().to_owned(), scope.exclusions(), path.to_owned());
        #[cfg(windows)]
        let adjusted = dispatch::adjusted();
        let task = std::thread::Builder::new()
            .name("inventory".into())
            .spawn(move || {
                #[cfg(windows)]
                {
                    state.adjusted = adjusted;
                }
                let result = (|| {
                    let scope = Scope::new(&root, &excluded)?;
                    if scope.root_identity()? != id {
                        return Err("root_changed");
                    }
                    state.run(&scope, &path, key, other)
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
    /// Whether this notice can neither give the index work nor find it
    /// working right now. Turning the index on or off does not matter. A
    /// commit within the group can still start a repair, and the notice after
    /// it then opens the checkpoint. Startup reads tickets and scans anyway.
    #[cfg(windows)]
    pub(super) fn ignores(&self, path: &Path, kind: EventKind) -> bool {
        !self.busy() && !may_arrive(kind) && !crate::scope::other(path)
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
    #[cfg(test)]
    pub fn hint(&mut self, path: &Path, kind: EventKind, received: Instant, lost: &AtomicBool) {
        self.hint_save(path, kind, received, lost, false);
    }
    pub fn hint_save(
        &mut self,
        path: &Path,
        kind: EventKind,
        received: Instant,
        lost: &AtomicBool,
        reserved: bool,
    ) {
        if eligible(path) && self.scanning && !matches!(kind, EventKind::Access(_)) {
            self.touched.insert(path.to_owned());
        }
        if matches!(kind, EventKind::Access(_))
            || !may_arrive(kind)
                && (!self.enabled.load(Ordering::Acquire) || !crate::scope::other(path))
        {
            return;
        }
        self.incoming.fetch_add(1, Ordering::AcqRel);
        if self
            .send
            .try_send(Command::Touch(
                path.to_owned(),
                kind,
                std::time::UNIX_EPOCH
                    .elapsed()
                    .unwrap_or_default()
                    .saturating_sub(received.elapsed())
                    .as_millis() as u64,
                received,
                reserved,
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
    // The host runs below normal priority, and its observer does not.
    #[cfg(windows)]
    adjusted: bool,
}
/// Changed files that share one transaction of the catalog. With a disk sync
/// for each of them, the last files of a burst were read only after the next
/// save had overwritten them.
const GROUP: usize = 32;
/// Files read while an earlier one is still being compared wait for it, so
/// that all are recorded in the order they were read. This many at most.
const CAPTURED: usize = 256;
/// How long a file that cannot be read may keep removals waiting.
const UNREAD: Duration = Duration::from_secs(30);
/// The longest pause of new comparisons, and when the next one may start if
/// that was not enough to finish the others.
const DRAIN: Duration = Duration::from_millis(150);
const DRAIN_AGAIN: Duration = Duration::from_secs(1);
/// Reading more than this before the commit would keep the first files waiting.
const GROUP_BYTES: u64 = 16 * 1024 * 1024;
/// Files that are slow to read do not hold back the ones already read.
const GROUP_TIME: Duration = Duration::from_millis(100);
/// Documents are noted one by one as their versions become durable. The first
/// is stored at once, and more that follow it within this time together.
const NOTES: Duration = Duration::from_millis(100);
struct Change {
    due: Instant,
    arrival: bool,
    create: bool,
    remove: bool,
    unlinked: bool,
    // Another file was renamed onto the name (Windows).
    replaced: bool,
    // Its folder is gone and no scan found the file elsewhere (Windows).
    #[cfg(windows)]
    settled: bool,
    // An editor may have only truncated its destination so far.
    #[cfg(windows)]
    confirm_empty: Option<Instant>,
    // First notice of this name that is still waiting.
    first: Instant,
    at: u64,
    attempt: u8,
    // Could not be read when it was due, or an earlier save of it is still
    // being compared.
    busy: bool,
}
impl Change {
    /// A file that only the listing of a new folder reported.
    fn found(due: Instant) -> Self {
        Self {
            due,
            arrival: true,
            create: false,
            remove: false,
            unlinked: false,
            replaced: false,
            #[cfg(windows)]
            settled: false,
            #[cfg(windows)]
            confirm_empty: None,
            first: Instant::now(),
            at: crate::store::catalog::now(),
            attempt: 0,
            busy: false,
        }
    }
}
type Sampled = (PathBuf, Change, Result<Entry>, Creation);
type Observed = (PathBuf, Change, Result<()>, bool, bool);
impl State {
    /// Whether a file that was reported before a removal fell due still has to
    /// be read. It may be the removed file under its new name. One that cannot
    /// be read holds the removal back for a limited time.
    fn earlier(queue: &BTreeMap<PathBuf, Change>, removal: Instant, now: Instant) -> bool {
        queue
            .values()
            .filter(|e| !e.remove)
            .map(|e| (e, (e.busy || e.attempt > 0) && now - e.first < UNREAD))
            // A folder arrival can be reported before the removal is due
            // but still be debouncing. Its listing can retire this source.
            // Do not let the removal win the few ms between the deadlines.
            .filter(|(e, unread)| {
                *unread
                    || e.due <= now
                    || cfg!(windows) && e.arrival && now.saturating_duration_since(e.first) < UNREAD
            })
            .any(|(e, unread)| e.first <= removal || unread && e.arrival && now - removal < UNREAD)
    }
    /// Whether the removal that fell due first can be judged.
    fn removable(queue: &BTreeMap<PathBuf, Change>, now: Instant) -> bool {
        let due = queue.values().filter(|e| e.remove && e.due <= now);
        let due = due.map(|e| e.due).min();
        due.is_some_and(|due| !Self::earlier(queue, due, now))
    }
    fn removal_turn(queue: &BTreeMap<PathBuf, Change>, now: Instant, empty: bool) -> bool {
        cfg!(windows) && empty && Self::removable(queue, now)
    }
    /// Samples whose text or picture is still being compared hold its bytes.
    /// Reserve room for one more before it is read. Files that need no
    /// comparison do not wait for that.
    fn room(captured: &mut std::collections::VecDeque<Sampled>) -> bool {
        let mut waiting = 0;
        let mut bytes = 0;
        for (_, _, sample, _) in captured {
            if let Ok(entry) = sample
                && !entry.ready()
            {
                waiting += 1;
                bytes += entry.size.min(crate::local::MAX_BYTES);
            }
        }
        waiting < Analysis::CAPACITY && bytes <= crate::local::MAX_BYTES
    }
    /// Note the size and time of documents whose version is already durable.
    /// One that changed again meanwhile gets a note of its own later.
    fn note(
        &self,
        cat: &mut Catalog,
        scope: &Scope,
        files: &mut Vec<(PathBuf, Option<Stamp>)>,
        tracked: &mut BTreeSet<PathBuf>,
        unavailable: &mut std::collections::HashSet<u64>,
        codes: &std::collections::hash_map::RandomState,
    ) -> Result<()> {
        use std::hash::BuildHasher;
        let count = files.len();
        let mut wanted = vec![];
        for (p, stamp) in files.drain(..) {
            if cat.policy.enabled && !(cat.policy.skip && suggested(scope.approved(&p)?)) {
                wanted.push((p, stamp));
            }
        }
        if !wanted.is_empty() {
            let session = self.session.as_deref();
            let results = cat.notes(|cat| {
                let mut results = vec![];
                for (p, stamp) in wanted {
                    let result = cat.part(|cat| {
                        cat.promote_skipped(scope, &p, stamp, Action::Detailed, session)
                    });
                    match result {
                        Err(e) if !Tracker::per_file(e) && !matches!(e, "unstable" | "locked") => {
                            return Err(e);
                        }
                        result => results.push((p, result)),
                    }
                }
                Ok(results)
            })?;
            for (p, result) in results {
                match result {
                    Ok(_) => {
                        unavailable.remove(&codes.hash_one(&p));
                    }
                    Err("unstable" | "locked") => {}
                    Err(_) => {
                        // Only this file's bytes go untracked.
                        scope.verified_selection()?;
                        unavailable.insert(codes.hash_one(&p));
                    }
                }
                tracked.remove(&p);
            }
            self.tracked.store(tracked.len(), Ordering::Release);
        }
        self.incoming.fetch_sub(count, Ordering::AcqRel);
        Ok(())
    }
    /// Compare the sampled files and store them in one transaction, each in a
    /// part of its own. Nothing is read from the files here.
    fn commit(
        &self,
        cat: &mut Catalog,
        scope: &Scope,
        mut group: Vec<Sampled>,
    ) -> Result<Vec<Observed>> {
        self.write_group(cat, scope, &mut group, false)?
            .ok_or("storage")
    }

    fn write_group(
        &self,
        cat: &mut Catalog,
        scope: &Scope,
        group: &mut Vec<Sampled>,
        _can_defer: bool,
    ) -> Result<Option<Vec<Observed>>> {
        let mut fatal = None;
        let write = |cat: &mut Catalog| {
            let mut done = vec![];
            for (p, e, sample, creation) in group.drain(..) {
                let denied = matches!(sample, Err("outside_scope"));
                let readable = sample.is_ok();
                let observed = cat.part(|cat| {
                    let replaced = e.replaced
                        && match &sample {
                            Ok(file) => !cat.recorded_elsewhere(scope, &p, file)?,
                            Err(_) => false,
                        };
                    cat.observe(
                        scope,
                        &p,
                        self.session.as_deref(),
                        if e.unlinked && !replaced {
                            Creation::AfterRemoval
                        } else if e.arrival && creation == Creation::None {
                            Creation::Arrival
                        } else {
                            creation
                        },
                        e.at,
                        (e.attempt >= 4, sample),
                    )
                });
                match observed {
                    // Storage, key and damage errors stop the worker, but
                    // not before the files already compared are stored.
                    Err(error) if error != "locked" && !Tracker::per_file(error) => {
                        fatal = Some(error);
                        break;
                    }
                    observed => done.push((p, e, observed, denied, readable)),
                }
            }
            if self.cancel.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            scope.verified_selection()?;
            Ok(done)
        };
        #[cfg(windows)]
        if _can_defer {
            let done = cat.try_capture(write)?;
            return fatal.map_or(Ok(done), Err);
        }
        let done = cat.transaction(write)?;
        fatal.map_or(Ok(Some(done)), Err)
    }
    fn run(
        &mut self,
        scope: &Scope,
        path: &Path,
        key: [u8; 32],
        other: Option<bool>,
    ) -> Result<()> {
        let mut cat = Catalog::open_for_session(path, scope, key, other)?;
        cat.cancel = self.cancel.clone();
        self.skip.store(cat.policy.skip, Ordering::Release);
        self.enabled.store(cat.policy.enabled, Ordering::Release);
        // A temporary opt-out cannot discard unresolved work from an
        // earlier session. Finish that work before entering the quiet pass.
        if other != Some(false) {
            cat.flush_repairs(path, scope, true)?;
        }
        cat.quiet = other.is_some() && self.session.is_none();
        let mut pass = Some(InventoryPage::start(scope));
        let mut queue = BTreeMap::<PathBuf, Change>::new();
        let mut retired = BTreeSet::new();
        // Local diagnostics only. Never use these compact keys to decide eligibility.
        use std::hash::BuildHasher;
        let codes = std::collections::hash_map::RandomState::new();
        let mut unavailable = std::collections::HashSet::<u64>::new();
        // Files this pass could not open or save. Any of them keeps the pass
        // from claiming coverage, so its summary is not marked complete.
        let mut missed = std::collections::HashSet::<u64>::new();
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
                    network: false,
                    unreadable: vec![],
                }))
                .map_err(|_| "cancelled")?;
        }
        let mut directories = BTreeSet::new();
        // The first notice of a folder in there, and of one being listed now.
        let mut folders = None::<Instant>;
        let mut listing = None::<Instant>;
        // Changed files whose folder is gone from its name.
        #[cfg(windows)]
        let mut gone = std::collections::BTreeMap::<PathBuf, Change>::new();
        #[cfg(windows)]
        let mut raised = false;
        // Documents whose verified size and time only need to be noted, and
        // when the next ones may be.
        let mut verified: Vec<(PathBuf, Option<Stamp>)> = vec![];
        let mut noted = Instant::now();
        #[cfg(windows)]
        let mut analysis = Analysis::for_host(self.adjusted);
        #[cfg(not(windows))]
        let mut analysis = Analysis::default();
        let mut captured = std::collections::VecDeque::<Sampled>::new();
        let mut blocked = None::<Instant>;
        // A directory notification can be the only event for its children.
        // Keep one bounded slice of names, never a second set of buffers.
        let mut arrivals = std::collections::VecDeque::<PathBuf>::new();
        let mut staged_page = None;
        let mut drain = None::<Instant>;
        let mut barrier = None;
        while !self.cancel.load(Ordering::Acquire) {
            #[cfg(windows)]
            dispatch::follow(self.adjusted, pass.is_none() || partial, &mut raised);
            let mut delay = if !captured.is_empty() {
                Duration::from_millis(5)
            } else if pass.is_some() {
                Duration::ZERO
            } else {
                Duration::from_millis(40)
            };
            let now = Instant::now();
            if !verified.is_empty() {
                delay = delay.min(noted.saturating_duration_since(now));
            }
            // More was due than the last turn could take.
            if captured.is_empty()
                && (queue.values().any(|e| !e.remove && e.due <= now)
                    || Self::removable(&queue, now))
            {
                delay = Duration::ZERO;
            }
            for i in 0..128 {
                // Sample discoveries before accepting later child hints.
                if !arrivals.is_empty() {
                    if !captured.is_empty() {
                        std::thread::sleep(delay);
                    }
                    break;
                }
                // Never cross a session, repair or inventory boundary
                // with samples from the prior generation still in flight.
                if barrier.is_some() && !captured.is_empty() {
                    std::thread::sleep(delay);
                    break;
                }
                let next = match barrier.take() {
                    Some(command) => Ok(command),
                    None => self
                        .rx
                        .recv_timeout(if i == 0 { delay } else { Duration::ZERO }),
                };
                if let Ok(Command::Fallback(p, Action::Detailed, stamp)) = next {
                    self.pending.store(true, Ordering::Release);
                    removals.remove(&p);
                    verified.push((p, stamp));
                    continue;
                }
                // Whatever else happened to a document comes after its note.
                // A touch never names a document this thread records.
                if !verified.is_empty() && !matches!(next, Ok(Command::Touch(..)) | Err(_)) {
                    self.note(
                        &mut cat,
                        scope,
                        &mut verified,
                        &mut tracked,
                        &mut unavailable,
                        &codes,
                    )?;
                    noted = Instant::now() + NOTES;
                }
                match next {
                    Ok(cmd) if !captured.is_empty() && !matches!(cmd, Command::Touch(..)) => {
                        barrier = Some(cmd);
                        break;
                    }
                    Ok(Command::Fallback(p, action, stamp)) => {
                        // Stay busy until the counts below are published.
                        self.pending.store(true, Ordering::Release);
                        if cat.policy.enabled
                            && !(cat.policy.skip && suggested(scope.approved(&p)?))
                        {
                            if action == Action::Remove {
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
                                    unavailable.remove(&codes.hash_one(&p));
                                    tracked.insert(p);
                                }
                                Ok(false) => {
                                    unavailable.remove(&codes.hash_one(&p));
                                    tracked.remove(&p);
                                }
                                Err("unstable" | "locked") if !cat.quiet => {
                                    tracked.remove(&p);
                                }
                                Err("locked" | "unstable") => {
                                    self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                                    return Ok(());
                                }
                                Err(e) if Tracker::per_file(e) => {
                                    // Only this file's bytes go untracked.
                                    scope.verified_selection()?;
                                    tracked.remove(&p);
                                    unavailable.insert(codes.hash_one(&p));
                                }
                                Err(e) => return Err(e),
                            }
                            self.tracked.store(tracked.len(), Ordering::Release);
                        }
                        self.incoming.fetch_sub(1, Ordering::AcqRel);
                    }
                    Ok(Command::Prepare) => {
                        cat.reset_discoveries();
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
                        cat.reset_discoveries();
                        periodic = true;
                        partial = false;
                        missed.clear();
                        pass = Some(InventoryPage::start(scope));
                        retired.clear();
                        cat.suggested = 0;
                        cat.bytes = 0;
                    }
                    Ok(Command::Touch(p, kind, at, received, reserved)) => {
                        self.pending.store(true, Ordering::Release);
                        self.incoming.fetch_sub(1, Ordering::AcqRel);
                        let arrival = may_arrive(kind);
                        let track = cat.policy.enabled
                            && crate::scope::other(&p)
                            && !(cat.policy.skip && suggested(scope.approved(&p)?));
                        // Even with other-file recording off, a directory can
                        // contain supported documents. Probe on this worker.
                        if !track && !(arrival && scope.folder_id(&p).is_ok()) {
                            continue;
                        }
                        let create = matches!(
                            kind,
                            EventKind::Create(_)
                                | EventKind::Modify(ModifyKind::Name(RenameMode::To))
                        );
                        let unlinked = matches!(kind, EventKind::Remove(_));
                        let remove = unlinked
                            || matches!(
                                kind,
                                EventKind::Modify(ModifyKind::Name(RenameMode::From))
                            );
                        // Continue what is already known about this name.
                        #[cfg(windows)]
                        if let Some(e) = gone.remove(&p) {
                            queue.entry(p.clone()).or_insert(e);
                        }
                        let arrival = arrival || queue.get(&p).is_some_and(|e| e.arrival);
                        if queue.len() >= 4096 {
                            self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                            return Ok(());
                        }
                        let at = queue.get(&p).map_or(at, |e| e.at);
                        // Windows reports a rename over an existing file as the
                        // removal of that file, then the rename. That is a save,
                        // unless the file was recorded under its earlier name.
                        // A file from another folder arrives as a creation.
                        let replaced = cfg!(windows)
                            && !unlinked
                            && (matches!(
                                kind,
                                EventKind::Modify(ModifyKind::Name(RenameMode::To))
                            ) || queue.get(&p).is_some_and(|e| e.replaced));
                        let first = queue.get(&p).map_or(received, |e| e.first);
                        let busy = queue.get(&p).is_some_and(|e| e.busy || e.attempt > 0);
                        let delay = if reserved {
                            // ReplaceFile can hold the old name in its backup
                            // longer than an ordinary editor's two renames.
                            REPLACE_WAIT
                        } else if cfg!(windows) && remove && !unlinked {
                            QUIET
                        } else if remove {
                            Duration::from_millis(430)
                        } else {
                            Duration::from_millis(200)
                        };
                        // Count the time a live Windows save waited for the
                        // host to forward it. Starting its debounce over here
                        // can read the next save instead. Removals and backups
                        // still give their destination the full grace period.
                        let live_save = cfg!(windows) && track && !remove && !reserved;
                        let due = if live_save { received } else { Instant::now() } + delay;
                        // A new creation at a vacated name is unrelated.
                        // A rename over it still needs the identity check
                        // against other recorded names in commit().
                        let unlinked = unlinked
                            || queue.get(&p).is_some_and(|e| {
                                e.unlinked || (cfg!(windows) && e.remove && create)
                            });
                        let create = create || queue.get(&p).is_some_and(|e| e.create);
                        queue.insert(
                            p,
                            Change {
                                due,
                                arrival,
                                create,
                                remove,
                                unlinked,
                                replaced,
                                #[cfg(windows)]
                                settled: false,
                                #[cfg(windows)]
                                confirm_empty: live_save.then(|| received + QUIET),
                                first,
                                at,
                                attempt: 0,
                                busy,
                            },
                        );
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Err(_) => break,
                }
            }
            // What is judged or listed only after every captured file is
            // recorded must get its turn, so start no comparison for a moment.
            // It may come late when comparing is stuck, but a save that is not
            // read in time is lost.
            let now = Instant::now();
            if captured.is_empty() || drain.is_some_and(|t| now - t >= DRAIN_AGAIN) {
                drain = None;
            }
            let waits = !captured.is_empty() && {
                #[cfg(windows)]
                let missing = gone.values().any(|e| e.due <= now);
                #[cfg(not(windows))]
                let missing = false;
                missing
                    || staged_page.is_some()
                    || pass.is_some() && arrivals.is_empty()
                    || pass.is_none() && !directories.is_empty()
                    || Self::removable(&queue, now)
            };
            let draining = waits && now - *drain.get_or_insert(now) < DRAIN;
            let mut observed = vec![];
            // Removals are judged one by one, and only after the files that
            // are due with them are committed: a rename retires its source.
            // A drain can finish at the end of a turn. Do not refill the
            // empty comparison queue with newer writes before the removal
            // gets its turn. Earlier move destinations and listings still
            // have priority. Only defer one batch of unrelated new writes.
            let removal_first = arrivals.is_empty()
                && folders.is_none()
                && listing.is_none()
                && Self::removal_turn(&queue, now, captured.is_empty());
            for removing in [false, true] {
                if !removing && removal_first {
                    continue;
                }
                let mut deletions = Vec::new();
                let begun = Instant::now();
                let mut bytes = 0;
                for _ in 0..if removing { 8 } else { GROUP } {
                    let now = Instant::now();
                    if barrier.is_some() || captured.len() >= CAPTURED {
                        break;
                    }
                    if removing && !(captured.is_empty() && arrivals.is_empty()) {
                        break;
                    }
                    let room = removing || !draining && State::room(&mut captured);
                    if self.cancel.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let found = arrivals
                        .iter()
                        .position(|p| room || !cat.compares(p))
                        .and_then(|i| arrivals.remove(i));
                    let listed = found.is_some();
                    let Some(p) = found.or_else(|| {
                        queue
                            .iter()
                            .filter(|(_, e)| e.remove == removing && e.due <= now)
                            .filter(|(p, _)| room || !cat.compares(p))
                            .min_by_key(|(_, e)| e.due)
                            .map(|(p, _)| p.clone())
                    }) else {
                        break;
                    };
                    // One that was reported before it is due may be the
                    // removed file under its new name. Later ones are not.
                    if removing {
                        // So may one in a folder that is not listed yet.
                        // One that just failed to be read goes back to the queue
                        // after this.
                        let last = queue[&p].due;
                        let failed = |(_, e, result, ..): &Observed| !e.remove && result.is_err();
                        if Self::earlier(&queue, last, now)
                            || observed.iter().any(failed)
                            || folders.is_some_and(|first| first <= last)
                            || listing.is_some_and(|first| first <= last)
                        {
                            break;
                        }
                    }
                    let mut e = if listed {
                        Change::found(now)
                    } else {
                        queue.remove(&p).unwrap()
                    };
                    e.busy = false;
                    if !listed && !e.remove && scope.folder_id(&p).is_ok() {
                        // A listed folder covers those below it.
                        if e.arrival
                            && !(cfg!(windows)
                                && p.ancestors().skip(1).any(|a| directories.contains(a)))
                        {
                            folders = Some(folders.map_or(e.first, |first| first.min(e.first)));
                            directories.insert(p);
                            if directories.len() > if cfg!(windows) { 4096 } else { 256 } {
                                self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                                return Ok(());
                            }
                        }
                        continue;
                    }
                    // A directory-only hint is never a catalog file, even
                    // if the directory vanished during debounce.
                    if !cat.policy.enabled
                        || !crate::scope::other(&p)
                        || cat.policy.skip && suggested(scope.approved(&p)?)
                    {
                        continue;
                    }
                    // A verified rename retires the source. Do not count the trailing remove twice.
                    if e.remove && cat.missing(scope, &p)? {
                        unavailable.remove(&codes.hash_one(&p));
                        continue;
                    }
                    scope.verified_selection()?;
                    let (sample, creation) =
                        cat.sample_hint(scope, &p, e.create, self.started, &mut analysis);
                    // An empty write may be final, or just a preempted
                    // truncate-and-write. Read it again after the quiet
                    // period. A newer notice replaces this pending read.
                    #[cfg(windows)]
                    if sample.as_ref().is_ok_and(|value| value.size == 0)
                        && let Some(until) = e.confirm_empty
                    {
                        let now = Instant::now();
                        // An idle handle can also belong to a reader. Limit
                        // retries and always check back even without a notice.
                        if now < until
                            || now - e.first < UNREAD
                                && !scope.open_other(&p).is_ok_and(|f| f.confirm_empty(&p))
                        {
                            e.due = if now < until { until } else { now + QUIET };
                            queue.insert(p, e);
                            continue;
                        }
                    }
                    // An earlier save of it is still being compared. Look at it
                    // again soon, with all that is known then.
                    if sample.is_err()
                        && (blocked.is_some() || captured.iter().any(|(earlier, ..)| *earlier == p))
                    {
                        e.busy = true;
                        e.due = Instant::now() + Duration::from_millis(100);
                        queue.entry(p).or_insert(e);
                        continue;
                    }
                    // An undirected rename can deliver the missing source first.
                    // Give the destination the same head start as a paired rename.
                    // observe() still verifies identity and absence before logging.
                    // A folder can be renamed right after a save in it. Its scan
                    // finds the file again and retires this name. Only when no
                    // scan or arrival is left to do that was the folder deleted.
                    #[cfg(windows)]
                    if sample.is_err()
                        && !e.settled
                        && p.parent()
                            .is_some_and(|folder| scope.folder_absent(folder) == Ok(true))
                    {
                        if gone.len() >= 65536 {
                            self.tx.send(Err("overflow")).map_err(|_| "cancelled")?;
                            return Ok(());
                        }
                        e.remove = true;
                        // Whatever takes the name in a new folder is no save of it.
                        e.replaced = false;
                        e.due = Instant::now() + Duration::from_secs(1);
                        gone.insert(p, e);
                        continue;
                    }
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
                    // Batch up to this turn's eight explicit Windows removals.
                    // observe() rechecks absence against the recorded parent in
                    // the transaction. Keep unreadable files and moves separate.
                    if cfg!(windows)
                        && removing
                        && e.unlinked
                        && !e.replaced
                        && sample.is_err()
                        && scope
                            .parent_identity(&p)
                            .is_ok_and(|parent| scope.confirmed_absent(&p, &parent) == Ok(true))
                    {
                        deletions.push((p, e, sample, creation));
                        continue;
                    }
                    if !deletions.is_empty() {
                        observed.extend(self.commit(
                            &mut cat,
                            scope,
                            std::mem::take(&mut deletions),
                        )?);
                    }
                    // Whether an unreadable file is still there is judged now,
                    // not after the others are read.
                    if sample.is_err() {
                        let one = vec![(p, e, sample, creation)];
                        observed.extend(self.commit(&mut cat, scope, one)?);
                        continue;
                    }
                    bytes += sample.as_ref().map_or(0, Catalog::read);
                    captured.push_back((p, e, sample, creation));
                    if bytes >= GROUP_BYTES || begun.elapsed() >= GROUP_TIME {
                        break;
                    }
                }
                if !deletions.is_empty() {
                    observed.extend(self.commit(&mut cat, scope, deletions)?);
                }
                // Retire samples in capture order even if a later result is
                // ready first.
                let mut group = vec![];
                while captured
                    .front_mut()
                    .is_some_and(|(_, _, sample, _)| sample.as_mut().map_or(true, Entry::ready))
                {
                    group.extend(captured.pop_front());
                }
                if !verified.is_empty()
                    && (pass.is_some() || !group.is_empty() || noted <= Instant::now())
                {
                    self.note(
                        &mut cat,
                        scope,
                        &mut verified,
                        &mut tracked,
                        &mut unavailable,
                        &codes,
                    )?;
                    noted = Instant::now() + NOTES;
                }
                if !group.is_empty() {
                    if let Some(done) = self.write_group(&mut cat, scope, &mut group, true)? {
                        blocked = None;
                        observed.extend(done);
                    } else {
                        // The settings writer is still active. Keep every sample
                        // in capture order, including earlier saves of the same
                        // name, and continue sampling within the existing bound.
                        if blocked.get_or_insert_with(Instant::now).elapsed()
                            >= Catalog::WRITER_WAIT
                        {
                            return Err("storage");
                        }
                        for item in group.into_iter().rev() {
                            captured.push_front(item);
                        }
                        break;
                    }
                }
            }
            for (p, mut e, observed, denied, readable) in observed {
                // The files of a moved folder must leave room for notices.
                let room = !e.arrival || queue.len() < 3072;
                if observed == Err("locked") && !denied && e.attempt < 4 && room {
                    e.attempt += 1;
                    e.due = Instant::now() + Duration::from_millis(250);
                    // A notice that came meanwhile knows better.
                    queue.entry(p).or_insert(e);
                } else {
                    if observed == Err("locked") && !readable {
                        // Scope was rechecked in the transaction. A single inaccessible
                        // leaf must not kill the worker or reuse its old size.
                        cat.forget(scope, &p)?;
                        unavailable.insert(codes.hash_one(&p));
                    } else {
                        match observed {
                            Err(err) if Tracker::per_file(err) => {
                                // The change could not be stored. Keep the worker
                                // and report this file as untracked.
                                scope.verified_selection()?;
                                unavailable.insert(codes.hash_one(&p));
                                missed.insert(codes.hash_one(&p));
                            }
                            observed => {
                                observed?;
                                if readable || e.remove {
                                    unavailable.remove(&codes.hash_one(&p));
                                    missed.remove(&codes.hash_one(&p));
                                } else {
                                    unavailable.insert(codes.hash_one(&p));
                                }
                            }
                        }
                    }
                    if pass.is_some() {
                        retired.insert(p);
                    }
                }
            }
            // Only announce a completed slice after all of its rows are durable.
            if captured.is_empty()
                && arrivals.is_empty()
                && let Some(page) = staged_page.take()
            {
                scope.verified_selection()?;
                self.untracked.store(unavailable.len(), Ordering::Release);
                self.tx.send(Ok(page)).map_err(|_| "cancelled")?;
            }
            if !arrivals.is_empty() || !captured.is_empty() || barrier.is_some() {
                self.pending.store(true, Ordering::Release);
                continue;
            }
            #[cfg(windows)]
            if !gone.is_empty() && pass.is_none() && directories.is_empty() && queue.len() < 1024 {
                // A renamed folder waits here before it is listed, and its
                // files under their new place before they are compared.
                let arriving: BTreeSet<_> = queue
                    .iter()
                    .filter(|(_, e)| e.arrival && !e.remove)
                    .filter_map(|(p, _)| p.file_name())
                    .collect();
                // A project that never stops adding files must not keep the
                // others waiting.
                let extra = Duration::from_secs(if arriving.is_empty() { 0 } else { 30 });
                let now = Instant::now();
                let due: Vec<_> = gone
                    .iter()
                    .filter(|(_, e)| e.due + extra <= now)
                    .filter(|(p, _)| p.file_name().is_none_or(|n| !arriving.contains(n)))
                    .take(64)
                    .map(|(p, _)| p.clone())
                    .collect();
                for p in due {
                    if let Some(mut e) = gone.remove(&p) {
                        e.settled = true;
                        queue.insert(p, e);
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
            #[cfg(windows)]
            let waiting = !gone.is_empty();
            #[cfg(not(windows))]
            let waiting = false;
            self.pending.store(
                waiting
                    || !removals.is_empty()
                    || !verified.is_empty()
                    || !queue.is_empty()
                    || !directories.is_empty()
                    || pass.is_some() && periodic,
                Ordering::Release,
            );
            if pass.is_none() && !directories.is_empty() {
                periodic = true;
                // A new directory is not a reason to revisit the whole project.
                partial = true;
                missed.clear();
                pass = Some(InventoryPage::subtrees(
                    scope,
                    std::mem::take(&mut directories),
                ));
                listing = folders.take();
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
                let bulk = !periodic && queue.values().all(|e| e.remove) && removals.is_empty();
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
                // Only an event-driven subtree proves an arrival. Initial
                // inventory and ordinary rescans still seed silent baselines.
                let live = partial && !cat.quiet;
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
                        // The name is in use again before it was settled.
                        #[cfg(windows)]
                        if let Some(mut e) = gone.remove(&p) {
                            e.remove = false;
                            e.arrival |= live;
                            e.due = Instant::now() + Duration::from_millis(200);
                            self.pending.store(true, Ordering::Release);
                            queue.insert(p, e);
                            continue;
                        }
                        // Still being written. Give it the quiet period of a
                        // change notice, which can also prove a new file.
                        if cfg!(windows)
                            && live
                            && queue.len() < 4096
                            && scope.open_other(&p).is_ok_and(|f| {
                                f.modified
                                    .elapsed()
                                    .is_ok_and(|age| age < Duration::from_millis(200))
                            })
                        {
                            self.pending.store(true, Ordering::Release);
                            queue.insert(
                                p,
                                Change::found(Instant::now() + Duration::from_millis(200)),
                            );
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
                        if periodic && !cat.needs_sample(scope, &p, live)? {
                            match cat.recheck(scope, &p) {
                                Ok(()) => {}
                                Err(e) if Tracker::per_file(e) => {
                                    scope.verified_selection()?;
                                    unavailable.insert(codes.hash_one(&p));
                                    missed.insert(codes.hash_one(&p));
                                }
                                Err(e) => return Err(e),
                            }
                            continue;
                        }
                        batch.push(p);
                    }
                    let samples = if live {
                        arrivals.extend(batch.drain(..));
                        Vec::new()
                    } else {
                        cat.sample_page(scope, &batch, &self.cancel)?
                    };
                    for (p, sample) in batch.into_iter().zip(samples) {
                        match sample {
                            Ok(entry) => {
                                if !cat.policy.skip && !periodic && suggested(scope.approved(&p)?) {
                                    cat.suggested += 1;
                                    cat.bytes += u128::from(entry.size);
                                }
                                unavailable.remove(&codes.hash_one(&p));
                                missed.remove(&codes.hash_one(&p));
                                extra.push((p, entry));
                            }
                            Err(reason) => {
                                // Do not retry forbidden aliases. Give temporary sharing
                                // failures a bounded retry without stalling other pages.
                                unavailable.insert(codes.hash_one(&p));
                                missed.insert(codes.hash_one(&p));
                                // More only for the files of a moved folder, and
                                // never so many that a notice finds no room.
                                let room = if cfg!(windows) && live { 3072 } else { 256 };
                                if reason != "outside_scope" && queue.len() < room {
                                    self.pending.store(true, Ordering::Release);
                                    queue.insert(
                                        p,
                                        Change {
                                            due: Instant::now() + Duration::from_millis(250),
                                            arrival: cfg!(windows) && live,
                                            create: false,
                                            remove: false,
                                            unlinked: false,
                                            replaced: false,
                                            #[cfg(windows)]
                                            settled: false,
                                            #[cfg(windows)]
                                            confirm_empty: None,
                                            first: Instant::now(),
                                            at: if cfg!(windows) {
                                                crate::store::catalog::now()
                                            } else {
                                                0
                                            },
                                            attempt: 1,
                                            busy: false,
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
                                && let Err(e) = cat.baseline(scope, &p, file, true, false)
                            {
                                // One document that cannot be indexed is a gap in
                                // that file. Storage, key and damage errors stop.
                                if !Tracker::per_file(e) {
                                    return Err(e);
                                }
                                scope.verified_selection()?;
                                page.unreadable.push(p);
                                continue;
                            }
                            if stamp.is_none() || warmed.remove(&p).as_ref() != stamp.as_ref() {
                                candidates.push((p, stamp));
                            }
                        }
                        for (p, e) in extra {
                            let saved = if periodic && !cat.quiet {
                                cat.save_discovery(scope, &p, e)
                            } else {
                                cat.save_sample(scope, &p, e)
                            };
                            match saved {
                                Ok(()) => {}
                                Err(e) if Tracker::per_file(e) => {
                                    scope.verified_selection()?;
                                    unavailable.insert(codes.hash_one(&p));
                                    missed.insert(codes.hash_one(&p));
                                }
                                Err(e) => return Err(e),
                            }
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
            let unreadable = std::mem::take(&mut page.unreadable);
            for p in &unreadable {
                missed.insert(codes.hash_one(p));
            }
            let done = !page.more();
            if done {
                scope.verified_selection()?;
            }
            if done && !partial && !self.cancel.load(Ordering::Acquire) {
                cat.summary(&page.counts, !page.incomplete, missed.len())?;
                if !page.incomplete && missed.is_empty() && self.session.is_none() {
                    cat.finish_recovery()?;
                }
            }
            let result = Page {
                files: candidates,
                counts: page.counts.clone(),
                partial,
                done,
                incomplete: page.incomplete,
                network: page.network,
                unreadable,
            };
            if arrivals.is_empty() {
                self.tx.send(Ok(result)).map_err(|_| "cancelled")?;
            } else {
                staged_page = Some(result);
            }
            if done {
                // A folder that could not be listed may hold what is missing.
                cat.unlisted = page.incomplete || partial && cat.unlisted;
                pass = None;
                listing = None;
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
    pub(super) fn recording_marker(&self, active: bool) -> Result<()> {
        if let (Some(db), Some(w)) = (&self.streaming, &self.index)
            && (w.enabled.load(Ordering::Acquire) || self.file_options.is_some())
            && (!active || !w.scanning)
        {
            crate::store::catalog::recording(
                db,
                &self.scope,
                &self.key,
                // A new disabled session ends recovery of earlier sessions.
                // Otherwise an old marker could log the opted-out gap later.
                active && w.enabled.load(Ordering::Acquire),
                self.file_options.map(|o| o.other),
            )?;
        }
        Ok(())
    }
    pub fn bind_session(&mut self, s: &str) -> Result<()> {
        self.recording_marker(true)?;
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
            let unreadable = self.unreadable();
            json!({
                "scanning": w.scanning,
                "counts": w.counts,
                "incomplete": self.incomplete,
                "pending": w.busy(),
                "untrackedOther":w.untracked.load(Ordering::Acquire),
                "unreadable": unreadable.total,
                "unreadablePaths": unreadable.files,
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
            self.scan_unreadable.extend(page.unreadable);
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
                // Another file is at the name and no notice said so.
                #[cfg(windows)]
                if let Some(Some(old)) = self.present.get(&p)
                    && stamp
                        .as_ref()
                        .is_some_and(|now| now.identity() != old.identity())
                {
                    self.foreign.insert(p.clone());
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
                let candidates = w.counts.candidates;
                if page.partial {
                    self.incomplete |= page.incomplete;
                    self.network |= page.network;
                } else {
                    self.incomplete = page.incomplete;
                    self.network = page.network;
                    self.next_scan = Instant::now() + INTERVAL;
                }
                self.finish_pass(candidates, page.partial);
                if !page.partial && !page.incomplete {
                    self.forget_gone_failures();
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
    fn periodic_scan_before_folder_arrival_stays_silent_until_confirmed() {
        let (temp, scope, db) = project();
        let mut worker = Worker::start(
            &scope,
            &db,
            KEY,
            Some("live".into()),
            std::time::SystemTime::now(),
        )
        .unwrap();
        finish_scan(&mut worker);
        let staged = temp.path().join("staged");
        let dir = scope.root().join("incoming");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("story.txt"), "first").unwrap();
        fs::rename(staged, &dir).unwrap();
        worker.restart().unwrap();
        finish_scan(&mut worker);
        let rows = || report(&db, &scope, KEY, Query::default()).unwrap()["rows"].clone();
        assert_eq!(rows(), json!([]));
        let lost = AtomicBool::new(false);
        worker.hint(
            &dir,
            EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
            Instant::now(),
            &lost,
        );
        finish_scan(&mut worker);
        assert_eq!(rows()[0]["after"], "5");
        assert_eq!(rows()[0]["session"], "live");
        assert_eq!(rows().as_array().unwrap().len(), 1);
    }

    #[test]
    fn large_arrival_with_delayed_child_does_not_hide_later_modifications() {
        let (_temp, scope, db) = project();
        let mut worker = Worker::start(
            &scope,
            &db,
            KEY,
            Some("live".into()),
            std::time::SystemTime::now(),
        )
        .unwrap();
        finish_scan(&mut worker);
        let dir = scope.root().join("incoming");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("large.png");
        fs::File::create(&path)
            .unwrap()
            .set_len(17 * 1024 * 1024)
            .unwrap();
        let lost = AtomicBool::new(false);
        let at = Instant::now();
        worker.hint(&dir, EventKind::Create(CreateKind::Folder), at, &lost);
        finish_scan(&mut worker);
        let count = || {
            report(&db, &scope, KEY, Query::default()).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(count(), 1);
        for kind in [
            EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
            EventKind::Create(CreateKind::File),
        ] {
            worker.hint(&path, kind, at, &lost);
            settle(&worker);
            assert_eq!(count(), 1);
        }
        worker.hint(
            &path,
            EventKind::Modify(ModifyKind::Any),
            Instant::now(),
            &lost,
        );
        settle(&worker);
        assert_eq!(count(), 2);
    }

    #[test]
    fn arrival_ignores_editor_staging_name() {
        assert!(!crate::scope::other(Path::new(
            ".cadcraft-tmp-13379-0-675932000"
        )));
        assert!(!crate::scope::other(Path::new(
            ".save.txt.6656-0.craft_tmp"
        )));
        assert!(crate::scope::other(Path::new("archive.craft_tmp")));
        assert!(crate::scope::other(Path::new(".cadcraft-tmp-drawing.svg")));
        assert!(crate::scope::other(Path::new(".notes.craft_tmp")));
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

    // An old file can carry a modification time in the future (clock skew,
    // extracted archives). That time says nothing about when it was written,
    // so a late create notification must not log the old file again.
    #[test]
    fn delayed_creation_with_future_mtime_records_only_added() {
        let (_temp, scope, db) = project();
        let soon = scope.root().join("soon.bin");
        let far = scope.root().join("far.bin");
        let fresh = scope.root().join("new.bin");
        let year_2200 = std::time::UNIX_EPOCH + Duration::from_secs(7_258_118_400);
        let hour = std::time::SystemTime::now() + Duration::from_secs(3600);
        for (path, time) in [(&soon, hour), (&far, year_2200)] {
            fs::write(path, vec![1; 1024 * 1024 + 1]).unwrap();
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        std::thread::sleep(Duration::from_millis(30));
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
        for path in [&soon, &far, &fresh] {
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
        // A later change to an old file with a future time is still logged:
        // a new size, or the same size with another modification time.
        let rows = |r: &serde_json::Value| -> u64 {
            r["totals"]
                .as_object()
                .unwrap()
                .values()
                .map(|n| n.as_u64().unwrap())
                .sum()
        };
        for (path, len, time) in [
            (&soon, 1024 * 1024 + 7, hour + Duration::from_secs(3600)),
            (
                &far,
                1024 * 1024 + 1,
                year_2200 + Duration::from_secs(86_400),
            ),
        ] {
            let before = rows(&report(&db, &scope, KEY, Query::default()).unwrap());
            fs::write(path, vec![2; len]).unwrap();
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(time)
                .unwrap();
            std::thread::sleep(Duration::from_millis(20));
            worker.hint(
                path,
                EventKind::Create(CreateKind::File),
                Instant::now(),
                &lost,
            );
            settle(&worker);
            let r = report(&db, &scope, KEY, Query::default()).unwrap();
            assert_eq!(rows(&r), before + 1, "{r}");
            assert_eq!(r["totals"]["added"], 1, "{r}");
        }
    }

    // A copy that keeps an old creation time (as Finder and Explorer copies
    // do) and has a future modification time, made while the first scan is
    // running, is new: its create notification precedes its baseline.
    #[test]
    fn copy_with_old_creation_and_future_mtime_during_scan_is_added() {
        #[cfg(target_os = "macos")]
        use std::os::macos::fs::FileTimesExt;
        #[cfg(windows)]
        use std::os::windows::fs::FileTimesExt;
        let (_temp, scope, db) = project();
        let copy = scope.root().join("copy.bin");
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
        fs::write(&copy, vec![1; 1024 * 1024 + 1]).unwrap();
        let year_2020 = std::time::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
        let hour = std::time::SystemTime::now() + Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(&copy)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_created(year_2020)
                    .set_modified(hour),
            )
            .unwrap();
        let received = Instant::now();
        std::thread::sleep(Duration::from_millis(20));
        drop(guard);
        finish_scan(&mut worker);
        let lost = AtomicBool::new(false);
        worker.hint(&copy, EventKind::Create(CreateKind::File), received, &lost);
        settle(&worker);
        let r = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(r["totals"], json!({"added":1}), "{r}");
        assert_eq!(r["net"], "1048577");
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

#[cfg(all(test, any(windows, target_os = "macos")))]
mod per_file_failures {
    use super::*;
    use crate::store::catalog::{Policy, Query, inject, report};
    use notify::event::CreateKind;
    use std::fs;

    const KEY: [u8; 32] = [71; 32];

    // Every test uses its own file names: injected failures are process-wide.
    fn project() -> (tempfile::TempDir, Scope, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("work");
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
    fn start(scope: &Scope, db: &Path) -> Worker {
        Worker::start(
            scope,
            db,
            KEY,
            Some("session".into()),
            std::time::SystemTime::now(),
        )
        .unwrap()
    }
    /// Read one pass to its end. Returns the files offered to the tracker,
    /// the documents reported unreadable, and the last page.
    fn finish(worker: &mut Worker) -> (Vec<PathBuf>, Vec<PathBuf>, Page) {
        let (mut files, mut unreadable) = (vec![], vec![]);
        loop {
            let page = worker
                .recv
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap();
            files.extend(page.files.iter().map(|(p, _)| p.clone()));
            unreadable.extend(page.unreadable.iter().cloned());
            if page.done {
                worker.scanning = false;
                return (files, unreadable, page);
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
    fn summary(scope: &Scope, db: &Path) -> Value {
        let q = Query {
            summary_only: Some(true),
            ..Default::default()
        };
        report(db, scope, KEY, q).unwrap()["summary"].clone()
    }
    fn alive(worker: &Worker) {
        assert!(!worker.task.as_ref().unwrap().is_finished());
        assert!(matches!(
            worker.recv.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn encode_failure_for_one_file_keeps_the_pass_complete() {
        let (_temp, scope, db) = project();
        let bad = scope.root().join("encode-pass-bad.tscn");
        let good = scope.root().join("encode-pass-good.tscn");
        for p in [&bad, &good] {
            fs::write(p, b"[gd_scene format=3]\n").unwrap();
        }
        let failure = inject::fail_save("encode-pass-bad.tscn", "encode");
        let mut worker = start(&scope, &db);
        let (files, unreadable, page) = finish(&mut worker);
        // The pass finishes and lists every folder. Only the one file is a gap.
        assert!(!page.incomplete);
        assert_eq!(page.counts.candidates, 2);
        assert_eq!(unreadable, [bad]);
        assert_eq!(files, [good]);
        let s = summary(&scope, &db);
        assert_eq!(s["complete"], false, "{s}");
        assert_eq!(s["untracked"], 1, "{s}");
        // Saved normally once the value can be written again.
        drop(failure);
        worker.restart().unwrap();
        let (_, unreadable, page) = finish(&mut worker);
        assert!(!page.incomplete && unreadable.is_empty());
        let s = summary(&scope, &db);
        assert_eq!(s["complete"], true, "{s}");
        assert_eq!(s["untracked"], 0, "{s}");
        alive(&worker);
    }

    #[test]
    fn sample_save_failure_marks_only_that_file_untracked() {
        let (_temp, scope, db) = project();
        let bad = scope.root().join("sample-save-bad.bin");
        let good = scope.root().join("sample-save-good.bin");
        let doc = scope.root().join("sample-save.tscn");
        fs::write(&bad, b"1234").unwrap();
        fs::write(&good, b"123").unwrap();
        fs::write(&doc, b"[gd_scene format=3]\n").unwrap();
        let failure = inject::fail_save("sample-save-bad.bin", "encode");
        let mut worker = start(&scope, &db);
        let (files, unreadable, page) = finish(&mut worker);
        // The ordinary file's size is not tracked. Documents are unaffected.
        assert!(!page.incomplete);
        assert!(unreadable.is_empty(), "{unreadable:?}");
        assert_eq!(files, [doc]);
        assert_eq!(worker.untracked.load(Ordering::Acquire), 1);
        let s = summary(&scope, &db);
        assert_eq!(s["complete"], false, "{s}");
        assert_eq!(s["untracked"], 1, "{s}");
        alive(&worker);
        drop(failure);
        worker.restart().unwrap();
        let (_, unreadable, page) = finish(&mut worker);
        assert!(!page.incomplete && unreadable.is_empty());
        settle(&worker);
        assert_eq!(worker.untracked.load(Ordering::Acquire), 0);
        let s = summary(&scope, &db);
        assert_eq!(s["complete"], true, "{s}");
        assert_eq!(s["untracked"], 0, "{s}");
        alive(&worker);
    }

    // Windows may refuse to move a folder while the inventory holds it open.
    #[cfg(target_os = "macos")]
    #[test]
    fn replaced_folder_is_never_demoted_to_a_file_gap() {
        // A document fails in the baseline, an ordinary file in save_sample.
        for name in ["swap-baseline.tscn", "swap-sample.bin"] {
            let (temp, scope, db) = project();
            let root = scope.root().to_owned();
            let sub = root.join("sub");
            fs::create_dir(&sub).unwrap();
            // More documents than one page holds, so the first page is sent
            // before the pass ends and its own check of the folder.
            for i in 0..100 {
                fs::write(sub.join(format!("{i:03}.tscn")), b"[gd_scene format=3]\n").unwrap();
            }
            fs::write(root.join(name), b"[gd_scene format=3]\n").unwrap();
            let old = temp.path().join("old");
            let _failure = inject::fail_save_after(name, "encode", move || {
                if fs::rename(&root, &old).is_ok() {
                    fs::create_dir(&root).unwrap();
                }
            });
            let worker = start(&scope, &db);
            let err = loop {
                match worker.recv.recv_timeout(Duration::from_secs(10)).unwrap() {
                    Ok(page) => {
                        assert!(page.unreadable.is_empty(), "{name}");
                        assert!(!page.done, "{name}");
                    }
                    Err(e) => break e,
                }
            };
            // The folder error is reported as it is, not as one file. Both
            // the demotion and the end of the transaction check the folder.
            assert_eq!(err, "outside_scope", "{name}");
            assert_eq!(worker.untracked.load(Ordering::Acquire), 0, "{name}");
        }
    }

    #[test]
    fn storage_failure_during_baseline_is_not_reported_as_unavailable() {
        let (_temp, scope, db) = project();
        fs::write(scope.root().join("storage-baseline.tscn"), b"x").unwrap();
        let _failure = inject::fail_save("storage-baseline.tscn", "storage");
        let mut t = Tracker::start_selected_using(
            scope.root(),
            &db,
            &[],
            &scope.root_identity().unwrap(),
            |_| Ok(KEY),
        )
        .unwrap();
        t.prepare_recording().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let err = loop {
            assert!(Instant::now() < deadline, "{:?}", t.issues());
            if let Err(e) = t.tick(Duration::from_millis(5)) {
                break e;
            }
        };
        // Storage errors stop the index. They are never a file or folder gap.
        assert_eq!(err, "storage");
        assert!(
            !t.issues()
                .iter()
                .any(|e| matches!(*e, "unavailable" | "folder_unavailable")),
            "{:?}",
            t.issues()
        );
        assert_eq!(t.unreadable().total, 0);
        assert!(!t.prepared());
        t.release_inventory();
    }

    #[cfg(windows)]
    #[test]
    fn delayed_other_file_notice_keeps_the_save_before_the_next_second() {
        let (_temp, scope, db) = project();
        let path = scope.root().join("late-change.ora");
        fs::write(&path, b"0").unwrap();
        let mut worker = start(&scope, &db);
        finish(&mut worker);
        settle(&worker);
        let lost = AtomicBool::new(false);
        let change = EventKind::Modify(ModifyKind::Any);
        fs::write(&path, b"first").unwrap();
        let received = Instant::now();
        // The host was busy with other files before dispatching this notice.
        std::thread::sleep(Duration::from_millis(850));
        worker.hint(&path, change, received, &lost);
        std::thread::sleep(Duration::from_millis(150));
        fs::write(&path, b"second").unwrap();
        worker.hint(&path, change, Instant::now(), &lost);
        settle(&worker);
        alive(&worker);
        assert!(!lost.load(Ordering::Acquire));
        let result = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(result["totals"], json!({"changed":2}), "{result}");
        assert_eq!(result["rows"][1]["after"], "5");
        assert_eq!(result["rows"][0]["after"], "6");
    }

    #[cfg(windows)]
    #[test]
    fn direct_truncation_is_not_a_save_but_an_empty_file_is() {
        use std::io::Write;
        let (_temp, scope, db) = project();
        let path = scope.root().join("temporary-empty.bin");
        fs::write(&path, b"0").unwrap();
        let mut worker = start(&scope, &db);
        finish(&mut worker);
        settle(&worker);
        let lost = AtomicBool::new(false);
        let change = EventKind::Modify(ModifyKind::Any);
        let mut writer = fs::File::create(&path).unwrap();
        worker.hint(&path, change, Instant::now(), &lost);
        std::thread::sleep(Duration::from_millis(500));
        writer.write_all(b"saved").unwrap();
        drop(writer);
        worker.hint(&path, change, Instant::now(), &lost);
        settle(&worker);
        fs::write(&path, b"").unwrap();
        worker.hint(&path, change, Instant::now(), &lost);
        settle(&worker);
        alive(&worker);
        assert!(!lost.load(Ordering::Acquire));
        let result = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(result["totals"], json!({"changed":2}), "{result}");
        assert_eq!(result["rows"][1]["after"], "5");
        assert_eq!(result["rows"][0]["after"], "0");
    }

    #[cfg(windows)]
    #[test]
    fn settings_writer_cannot_commit_an_old_capture_after_revocation() {
        let (_temp, scope, db) = project();
        let mut cat = Catalog::open(&db, &scope, KEY).unwrap();
        let writer = rusqlite::Connection::open(db.with_extension("activity-index")).unwrap();
        writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let forbidden = |_: &mut Catalog| -> Result<()> { panic!("stale capture") };
        assert_eq!(cat.try_capture(forbidden), Ok(None));
        writer.execute_batch("ROLLBACK").unwrap();
        report(
            &db,
            &scope,
            KEY,
            Query {
                policy: Some(Policy {
                    enabled: false,
                    skip: true,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(cat.try_capture(forbidden), Err("cancelled"));
        let result = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(result["rows"], json!([]));
    }

    #[cfg(windows)]
    #[test]
    fn settings_writer_does_not_hide_the_next_other_file_save() {
        let (_temp, scope, db) = project();
        let a = scope.root().join("before-lock.bin");
        let b = scope.root().join("after-lock.bin");
        fs::write(&a, b"0").unwrap();
        fs::write(&b, b"0").unwrap();
        let mut worker = start(&scope, &db);
        finish(&mut worker);
        settle(&worker);
        let settings = rusqlite::Connection::open(db.with_extension("activity-index")).unwrap();
        settings.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let lost = AtomicBool::new(false);
        let change = EventKind::Modify(ModifyKind::Any);
        fs::write(&a, b"1111").unwrap();
        worker.hint(&a, change, Instant::now(), &lost);
        // The first sample is due before the second file changes. Its
        // transaction cannot start until this settings writer releases.
        std::thread::sleep(Duration::from_millis(400));
        fs::write(&b, b"222").unwrap();
        worker.hint(&b, change, Instant::now(), &lost);
        std::thread::sleep(Duration::from_millis(600));
        assert!(worker.busy());
        fs::write(&b, b"333333").unwrap();
        worker.hint(&b, change, Instant::now(), &lost);
        settings.execute_batch("ROLLBACK").unwrap();
        settle(&worker);
        alive(&worker);
        assert!(!lost.load(Ordering::Acquire));
        let result = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(result["totals"], json!({"changed":3}), "{result}");
        assert_eq!(result["net"], "8");
    }

    #[test]
    fn live_hint_with_unencodable_entry_does_not_stop_the_worker() {
        let (_temp, scope, db) = project();
        let mut worker = start(&scope, &db);
        finish(&mut worker);
        let _failure = inject::fail_save("live-unencodable.bin", "encode");
        let bad = scope.root().join("live-unencodable.bin");
        let good = scope.root().join("live-encodable.bin");
        let lost = AtomicBool::new(false);
        let create = EventKind::Create(CreateKind::File);
        fs::write(&bad, b"12345").unwrap();
        worker.hint(&bad, create, Instant::now(), &lost);
        settle(&worker);
        assert_eq!(worker.untracked.load(Ordering::Acquire), 1);
        alive(&worker);
        // The next live change is still recorded.
        fs::write(&good, b"123").unwrap();
        worker.hint(&good, create, Instant::now(), &lost);
        settle(&worker);
        let r = report(&db, &scope, KEY, Query::default()).unwrap();
        assert_eq!(r["totals"], json!({"added":1}), "{r}");
        assert_eq!(r["net"], "3", "{r}");
        assert_eq!(worker.untracked.load(Ordering::Acquire), 1);
        assert!(!lost.load(Ordering::Acquire));
        alive(&worker);
    }

    #[test]
    fn detailed_fallback_failure_marks_only_that_file_untracked() {
        let (_temp, scope, db) = project();
        let bad = scope.root().join("fallback-bad.tscn");
        let good = scope.root().join("fallback-good.tscn");
        for p in [&bad, &good] {
            fs::write(p, b"not a scene").unwrap();
        }
        let mut worker = start(&scope, &db);
        finish(&mut worker);
        let failure = inject::fail_save("fallback-bad.tscn", "encode");
        let lost = AtomicBool::new(false);
        let stamp = |p: &Path| Some(scope.open(p).unwrap().into_stamp());
        worker.fallback(&bad, Action::Detailed, stamp(&bad), &lost);
        worker.fallback(&good, Action::Baseline, stamp(&good), &lost);
        settle(&worker);
        assert_eq!(worker.untracked.load(Ordering::Acquire), 1);
        assert_eq!(worker.tracked.load(Ordering::Acquire), 1);
        assert!(!lost.load(Ordering::Acquire));
        alive(&worker);
        // The next successful save clears the count.
        drop(failure);
        worker.fallback(&bad, Action::Detailed, stamp(&bad), &lost);
        settle(&worker);
        assert_eq!(worker.untracked.load(Ordering::Acquire), 0);
        alive(&worker);
    }

    #[test]
    fn periodic_recheck_failure_marks_only_that_file_untracked() {
        let (_temp, scope, db) = project();
        let bad = scope.root().join("recheck-bad.bin");
        let good = scope.root().join("recheck-good.bin");
        for p in [&bad, &good] {
            fs::write(p, b"1234").unwrap();
        }
        let mut worker = start(&scope, &db);
        finish(&mut worker);
        assert_eq!(summary(&scope, &db)["complete"], true);
        // Changed while no notification arrived. Only the periodic pass sees it.
        for p in [&bad, &good] {
            fs::write(p, b"123456").unwrap();
        }
        let _failure = inject::fail_save("recheck-bad.bin", "encode");
        worker.restart().unwrap();
        let (_, unreadable, page) = finish(&mut worker);
        assert!(!page.incomplete && unreadable.is_empty());
        settle(&worker);
        assert_eq!(worker.untracked.load(Ordering::Acquire), 1);
        let s = summary(&scope, &db);
        assert_eq!(s["complete"], false, "{s}");
        assert_eq!(s["untracked"], 1, "{s}");
        let r = report(&db, &scope, KEY, Query::default()).unwrap();
        // The readable file is still compared. A periodic find has no session.
        assert_eq!(r["totals"], json!({"unknown":1}), "{r}");
        alive(&worker);
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod arrival {
    use super::*;
    use crate::store::catalog::{Policy, Query, report};
    use std::fs;

    // A time-sliced inventory can span several pages even for one folder.
    impl Worker {
        pub(in crate::watch) fn test_pass(&self, partial: bool) -> Vec<PathBuf> {
            let mut paths = Vec::new();
            let end = Instant::now() + Duration::from_secs(3);
            loop {
                let page = self
                    .recv
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .expect("missing inventory page")
                    .unwrap();
                assert_eq!(page.partial, partial);
                assert!(!page.incomplete && page.unreadable.is_empty());
                paths.extend(page.files.into_iter().map(|(p, _)| p));
                if page.done {
                    return paths;
                }
            }
        }
    }

    fn check(kind: EventKind, enabled: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("old.txt"), "existing").unwrap();
        let scope = Scope::new(&root, &["work/private.txt".into()]).unwrap();
        let key = [41; 32];
        let db = temp.path().join("history.sqlite");
        let query = |policy| {
            report(
                &db,
                &scope,
                key,
                Query {
                    policy,
                    ..Default::default()
                },
            )
            .unwrap()["rows"]
                .clone()
        };
        query(Some(Policy {
            enabled,
            skip: true,
        }));
        let started = std::time::SystemTime::now();
        let mut w = Worker::start(&scope, &db, key, Some("live".into()), started).unwrap();
        w.test_pass(false);
        w.scanning = false;
        let dir = root.join("work");
        let staged = temp.path().join("outside");
        fs::create_dir_all(staged.join("nested")).unwrap();
        fs::write(staged.join("private.txt"), "excluded").unwrap();
        fs::write(staged.join("nested/item.tscn"), "[gd_scene format=3]\n").unwrap();
        fs::write(staged.join("draft.tmp"), "one").unwrap();
        fs::rename(staged.join("draft.tmp"), staged.join("item.txt")).unwrap();
        fs::rename(staged, &dir).unwrap();
        let lost = AtomicBool::new(false);
        let first = Instant::now();
        w.hint(&dir, kind, first, &lost);
        assert_eq!(w.test_pass(true), [dir.join("nested/item.tscn")]);
        let rows = query(None);
        assert_eq!(
            rows.as_array().unwrap().len(),
            usize::from(enabled),
            "{rows}"
        );
        if enabled {
            assert_eq!(rows[0]["session"], "live");
            assert_eq!(rows[0]["after"], "3");
        }
        // Deliver the child only after enumeration. A second folder hint
        // acts as a barrier and must not manufacture a second version.
        let file = dir.join("item.txt");
        w.hint(
            &file,
            EventKind::Modify(ModifyKind::Name(RenameMode::Any)),
            first,
            &lost,
        );
        w.hint(
            &file,
            EventKind::Create(notify::event::CreateKind::File),
            first,
            &lost,
        );
        w.hint(&dir, kind, Instant::now(), &lost);
        w.test_pass(true);
        assert_eq!(query(None), rows);
        fs::write(&file, "edited").unwrap();
        w.hint(
            &file,
            EventKind::Modify(ModifyKind::Any),
            Instant::now(),
            &lost,
        );
        w.hint(&dir, kind, Instant::now(), &lost);
        w.test_pass(true);
        let rows = query(None);
        assert_eq!(
            rows.as_array().unwrap().len(),
            2 * usize::from(enabled),
            "{rows}"
        );
        if enabled {
            assert_eq!(rows[0]["before"], "3");
            assert_eq!(rows[0]["after"], "6");
        }
        assert!(!lost.load(Ordering::Acquire));
        w.cancel.store(true, Ordering::Release);
        w.task.take().unwrap().join().unwrap();
    }

    #[test]
    fn scan_before_child_hint() {
        check(EventKind::Create(notify::event::CreateKind::Folder), true);
    }
    #[test]
    fn folder_only_rename() {
        check(EventKind::Modify(ModifyKind::Name(RenameMode::Any)), true);
    }
    #[test]
    fn folder_only_rename_without_catalog() {
        check(EventKind::Modify(ModifyKind::Name(RenameMode::Any)), false);
    }
}

#[cfg(windows)]
#[test]
fn ready_removal_gets_the_empty_comparison_queue() {
    let now = Instant::now();
    let mut remove = Change::found(now);
    remove.remove = true;
    remove.first = now;
    let mut later = Change::found(now);
    later.first = now + Duration::from_millis(1);
    let mut queue = BTreeMap::from([
        (PathBuf::from("gone"), remove),
        (PathBuf::from("later"), later),
    ]);
    let after = now + Duration::from_secs(1);
    assert!(State::removal_turn(&queue, after, true));
    assert!(!State::removal_turn(&queue, after, false));
    // A possible rename destination must still go first.
    queue.get_mut(&PathBuf::from("later")).unwrap().first = now;
    assert!(!State::removal_turn(&queue, after, true));
    queue.get_mut(&PathBuf::from("later")).unwrap().due = after + Duration::from_millis(4);
    assert!(!State::removal_turn(&queue, after, true));
}
