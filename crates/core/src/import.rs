//! Explicit, resumable folder import. Each step commits at most one file.
//! Opening a batch never starts an observer or touches publication state.
use crate::{
    contract::validate_record,
    export::digest,
    scope::{InventoryPage, Opened, Scope},
    store::{Commit, Store},
    text::tokens,
    version::Candidate,
    watch::{
        hashing::{Permit, THRESHOLD, Task},
        observer_lock,
    },
};
use quick_xml::{
    NsReader,
    events::Event,
    name::{Namespace, ResolveResult::Bound},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufReader, Read, Seek},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use zip::unstable::read::ZipIterable;

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ImportReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(default)]
    pub counts: Option<crate::scope::FileCounts>,
    pub total: usize,
    pub processed: usize,
    pub rechecking: usize,
    pub new_versions: usize,
    pub duplicates: usize,
    pub undated: usize,
    pub conflicts: usize,
    pub failed: usize,
    pub reasons: BTreeMap<String, usize>,
}

pub(crate) struct Batch {
    pub(crate) manifest: [u8; 32],
    pub(crate) owner: [u8; 16],
    pub(crate) epoch: u64,
    pub(crate) generation: [u8; 32],
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Saved {
    Accepted(Completed),
    Failed(String),
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Completed {
    pub(crate) version: i64,
    pub(crate) hash: String,
    pub(crate) identity: String,
    pub(crate) inserted: bool,
    pub(crate) conflict: bool,
}

impl ImportReport {
    pub(crate) fn restored(total: usize, entries: impl Iterator<Item = Saved>) -> Self {
        let mut report = Self {
            total,
            ..Default::default()
        };
        for entry in entries {
            report.processed += 1;
            report.rechecking += 1;
            match entry {
                Saved::Accepted(item) => {
                    report.new_versions += usize::from(item.inserted);
                    report.duplicates += usize::from(!item.inserted);
                    report.undated += usize::from(item.inserted);
                    report.conflicts += usize::from(item.conflict);
                }
                Saved::Failed(reason) => {
                    report.failed += 1;
                    *report.reasons.entry(reason).or_default() += 1;
                }
            }
        }
        report
    }
}

struct Analyzed {
    stamp: crate::scope::Stamp,
    hash: String,
    generation: i64,
    record: Value,
    basis: Option<Vec<[u8; 32]>>,
    evidence: Value,
}

pub struct ImportBatch {
    listing: Option<(InventoryPage, Vec<PathBuf>)>,
    analysis: Option<Task<Analyzed>>,
    recheck: Option<Task<Opened>>,
    batch: Option<Batch>,
    completed: Vec<Option<Saved>>,
    scope: Scope,
    store: Store,
    key: [u8; 32],
    db: PathBuf,
    epoch: u64,
    effective: Vec<PathBuf>,
    files: std::vec::IntoIter<(usize, PathBuf)>,
    direct: bool,
    reading: Option<(Candidate, i64)>,
    pub report: ImportReport,
}

impl ImportBatch {
    pub fn open(
        root: &Path,
        db: &Path,
        key: [u8; 32],
        exclusions: &[PathBuf],
        selected: &str,
    ) -> Result<Self> {
        let mut job = Self::open_paged(root, db, key, exclusions, selected)?;
        while job.enumerating() {
            job.next_page()?;
        }
        Ok(job)
    }
    /// Desktop: let the owner poll live changes and cancellations between pages.
    pub fn open_paged(
        root: &Path,
        db: &Path,
        key: [u8; 32],
        exclusions: &[PathBuf],
        selected: &str,
    ) -> Result<Self> {
        Self::prepare(root, db, key, exclusions, selected, None)
    }
    pub fn exclusions(&self) -> Vec<PathBuf> {
        self.scope.exclusions()
    }
    pub fn enumerating(&self) -> bool {
        self.listing.is_some()
    }
    fn next_page(&mut self) -> Result<()> {
        self.store
            .import_generation(self.epoch, &self.effective, None)?;
        let (page, paths) = self.listing.as_mut().ok_or("stale")?;
        page.step(&self.scope, |p, _| paths.push(p))?;
        self.report.counts = Some(page.counts.clone());
        // An inaccessible directory must not replace a suspended manifest
        // with a partial listing and misleadingly report success. A listed
        // document that cannot be opened is missing from it just the same.
        if page.incomplete || !page.unreadable.is_empty() {
            return Err("incomplete");
        }
        if page.more() {
            return Ok(());
        }
        let (identity, _) = self.scope.verified_selection()?;
        paths.sort();
        paths.dedup();
        paths.sort_by_key(|p| copy_of(p).is_some());
        let (batch, completed) =
            self.store
                .begin_import(self.epoch, &identity, &self.effective, paths)?;
        self.report = ImportReport::restored(paths.len(), completed.iter().flatten().cloned());
        self.report.counts = Some(page.counts.clone());
        let mut files: Vec<_> = std::mem::take(paths).into_iter().enumerate().collect();
        files.sort_by_key(|(index, _)| completed[*index].is_some());
        self.files = files.into_iter();
        self.completed = completed;
        self.batch = Some(batch);
        self.listing = None;
        Ok(())
    }
    /// Single file picked in the native dialog. Project exclusions still apply.
    pub fn one(
        root: &Path,
        db: &Path,
        key: [u8; 32],
        exclusions: &[PathBuf],
        selected: &str,
        path: &Path,
    ) -> Result<Self> {
        Scope::new(root, exclusions)?.approved(path)?;
        Self::prepare(root, db, key, exclusions, selected, Some(path))
    }
    fn prepare(
        root: &Path,
        db: &Path,
        key: [u8; 32],
        exclusions: &[PathBuf],
        selected: &str,
        file: Option<&Path>,
    ) -> Result<Self> {
        if Scope::new(root, exclusions)?.root_identity()? != selected {
            return Err("root_changed");
        }
        // A running observer caches its scope. Updating a grant while it
        // holds the observer lease would leave newly excluded files visible.
        let lease = if exclusions.is_empty() {
            None
        } else {
            Some(observer_lock(db, true).map_err(|e| {
                if e == "already_tracking" {
                    "pause_required"
                } else {
                    e
                }
            })?)
        };
        let mut store = Store::open(db, root, key)?;
        let effective = store.bind_scope(selected.to_owned(), exclusions)?;
        drop(lease);
        let scope = Scope::new(root, &effective)?;
        if scope.root_identity()? != selected {
            return Err("root_changed");
        }
        let epoch = store.epoch()?;
        let mut files = Vec::new();
        let listing = if let Some(path) = file {
            scope.open_candidate(path, true)?;
            files.push((0, path.to_owned()));
            None
        } else {
            Some((InventoryPage::start(&scope), Vec::new()))
        };
        let report = ImportReport {
            total: files.len(),
            ..Default::default()
        };
        Ok(Self {
            listing,
            batch: None,
            completed: vec![None; files.len()],
            scope,
            store,
            key,
            db: db.to_owned(),
            epoch,
            effective,
            direct: file.is_some(),
            reading: None,
            analysis: None,
            recheck: None,
            files: files.into_iter(),
            report,
        })
    }
    /// Returns true while work remains. Drop cancels any in-flight reader.
    pub fn step(&mut self) -> Result<bool> {
        self.advance(self.analysis.is_some() || self.recheck.is_some())
    }
    /// Desktop owner: never digest or parse an import on the tracker thread.
    /// The worker has no access to the database or to other project paths.
    pub fn step_background(&mut self) -> Result<bool> {
        self.advance(self.reading.is_none())
    }
    fn advance(&mut self, background: bool) -> Result<bool> {
        if self.enumerating() {
            self.next_page()?;
            return Ok(true);
        }
        let Some((index, path)) = self.files.as_slice().first().cloned() else {
            return self.remaining();
        };
        if background
            && ((self.analysis.is_none()
                && self.recheck.is_none()
                && !crate::reader::ReaderJob::available())
                || self.recheck.as_ref().is_some_and(|task| !task.ready()))
        {
            return Ok(true);
        }
        if let Some(Saved::Failed(reason)) = self.completed[index].as_ref() {
            self.store
                .import_generation(self.epoch, &self.effective, self.batch.as_ref())?;
            self.report.processed -= 1;
            self.report.rechecking -= 1;
            self.report.failed -= 1;
            if let Some(count) = self.report.reasons.get_mut(reason) {
                *count -= 1;
                if *count == 0 {
                    self.report.reasons.remove(reason);
                }
            }
            self.completed[index] = None;
        }
        if let Some(Saved::Accepted(done)) = self.completed[index].as_ref() {
            // Never trust an old path, inode or timestamp alone. Recheck at
            // most one file per step, without dispatching another analyzer.
            self.store
                .import_generation(self.epoch, &self.effective, self.batch.as_ref())?;
            let unchanged = if background {
                if self.recheck.is_none()
                    && let Ok(item) = self.scope.open(&path)
                    && item.identity == done.identity
                {
                    let expected = done.hash.clone();
                    match launch(item, move |item, stop, _| {
                        if crate::export::digest_until(&item.file, || {
                            stop.load(std::sync::atomic::Ordering::Acquire)
                        })? != expected
                        {
                            return Err("unstable");
                        }
                        Ok(item)
                    }) {
                        Ok(task) => self.recheck = Some(task),
                        Err("reader_busy") => return Ok(true),
                        Err(e) => return Err(e),
                    }
                }
                if self.recheck.as_ref().is_some_and(|task| !task.ready()) {
                    return Ok(true);
                }
                self.recheck
                    .take()
                    .and_then(|mut task| task.take().ok())
                    .is_some_and(|item| {
                        self.scope
                            .open(&path)
                            .is_ok_and(|again| item.unchanged(&again))
                    })
            } else {
                self.scope.open(&path).is_ok_and(|item| {
                    item.identity == done.identity
                        && digest(&item.file).is_ok_and(|hash| hash == done.hash)
                        && self
                            .scope
                            .open(&path)
                            .is_ok_and(|again| item.unchanged(&again))
                })
            };
            if unchanged {
                self.report.rechecking -= 1;
                self.files.next();
                return self.remaining();
            }
            // A second interruption must not resurrect the old credit.
            if let Some(batch) = self.batch.as_ref() {
                self.store.update_import(batch, index, None)?;
            }
            self.report.rechecking -= 1;
            self.report.processed -= 1;
            self.report.new_versions -= usize::from(done.inserted);
            self.report.duplicates -= usize::from(!done.inserted);
            self.report.undated -= usize::from(done.inserted);
            self.report.conflicts -= usize::from(done.conflict);
            self.completed[index] = None;
            return Ok(true);
        }
        if !background && self.reading.is_none() && !crate::reader::can_start(&path) {
            return Ok(true);
        }
        let result = self.read(&path, background);
        if matches!(result, Err("reader_busy")) {
            return Ok(true);
        }
        match result {
            Ok(Some(evidence)) => {
                self.report.new_versions += 1;
                // A date candidate is never itself evidence of the day of work.
                self.report.undated += 1;
                if evidence["conflict"] == true {
                    self.report.conflicts += 1;
                }
            }
            Ok(None) => self.report.duplicates += 1,
            Err(
                e @ ("storage" | "full" | "stale" | "decrypt" | "encrypt" | "random" | "clock"
                | "invalid" | "integrity" | "root_changed" | "cancelled"),
            ) => return Err(e),
            Err(e) => {
                self.scope
                    .verified_selection()
                    .map_err(|_| "root_changed")?;
                if let Some(batch) = self.batch.as_ref() {
                    self.store.update_import(batch, index, Some(e))?;
                }
                self.report.failed += 1;
                *self.report.reasons.entry(e.to_owned()).or_default() += 1;
            }
        }
        self.report.processed += 1;
        self.files.next();
        self.remaining()
    }
    fn remaining(&mut self) -> Result<bool> {
        if self.files.len() != 0 {
            return Ok(true);
        }
        if let Some(batch) = self.batch.as_ref() {
            self.scope
                .verified_selection()
                .map_err(|_| "root_changed")?;
            self.report.finished_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_millis() as u64);
            self.store.finish_import(batch, &self.report)?;
            self.batch = None;
        }
        Ok(false)
    }
    fn read(&mut self, path: &Path, background: bool) -> Result<Option<Value>> {
        let Analyzed {
            stamp,
            hash,
            generation,
            record,
            basis,
            evidence,
        } = if background {
            if self.analysis.is_none() {
                let generation = self.store.import_generation(
                    self.epoch,
                    &self.effective,
                    self.batch.as_ref(),
                )?;
                let item = self.scope.open_candidate(path, self.direct)?;
                let path = path.to_owned();
                let key = self.key;
                self.analysis = Some(launch(item, move |item, stop, slot| {
                    let mut version = crate::version::Version::inspect(&path, &item.file)?;
                    let hash = crate::export::digest_until(&item.file, || {
                        stop.load(std::sync::atomic::Ordering::Acquire)
                    })?;
                    version.read_reserved(&item.file, stop, slot);
                    analyze(item, hash, version, generation, &key)
                })?);
                return Err("reader_busy");
            }
            if !self.analysis.as_ref().is_some_and(Task::ready) {
                return Err("reader_busy");
            }
            self.analysis.take().ok_or("unavailable")?.take()?
        } else {
            self.read_inline(path)?
        };
        let item = self.scope.open_candidate(path, self.direct)?;
        if !stamp.matches(&item) {
            return Err("unstable");
        }
        // Keep observers ahead of changed imports. The observer holds this lease
        // throughout its lifetime. Never wait behind one while holding a DB lock.
        let lease = match observer_lock(&self.db, true) {
            Ok(lock) => Some(lock),
            Err("already_tracking") => None,
            Err(e) => return Err(e),
        };
        let inserted = self.store.import_version(
            Commit {
                epoch: self.epoch,
                relative: &item.relative,
                identity: &item.identity,
                hash: &hash,
                previous: None,
                record: &record,
                tokens: basis.as_deref(),
            },
            &evidence,
            lease.is_none(),
            generation,
            &self.effective,
            self.batch.as_ref().map(|b| (b, self.files.as_slice()[0].0)),
        )?;
        Ok(inserted.then_some(evidence))
    }
    fn read_inline(&mut self, path: &Path) -> Result<Analyzed> {
        if self.reading.as_ref().is_some_and(|(item, _)| !item.ready()) {
            return Err("reader_busy");
        }
        let (
            Candidate {
                opened: item,
                hash,
                version,
            },
            generation,
        ) = if let Some(ready) = self.reading.take() {
            ready
        } else {
            let generation =
                self.store
                    .import_generation(self.epoch, &self.effective, self.batch.as_ref())?;
            let item = self.scope.open_candidate(path, self.direct)?;
            let mut version = crate::version::Version::inspect(path, &item.file)?;
            let hash = digest(&item.file)?;
            let waiting = version.schedule(&item.file)?;
            let candidate = Candidate {
                opened: item,
                hash,
                version,
            };
            if waiting {
                self.reading = Some((candidate, generation));
                return Err("reader_busy");
            }
            (candidate, generation)
        };
        analyze(item, hash, version, generation, &self.key)
    }
}
fn launch<T: Send + 'static>(
    item: Opened,
    read: impl FnOnce(Opened, &std::sync::atomic::AtomicBool, &crate::reader::Slot) -> Result<T>
    + Send
    + 'static,
) -> Result<Task<T>> {
    let large = item.file.metadata().map_err(|_| "read")?.len() >= THRESHOLD;
    Task::launch(Permit::reserve(large)?, move |stop, slot| {
        read(item, stop, slot)
    })
}
fn analyze(
    item: Opened,
    hash: String,
    mut version: crate::version::Version,
    generation: i64,
    key: &[u8; 32],
) -> Result<Analyzed> {
    let embedded_stamp = if version.format == "docx" {
        modified_stamp(&item.file)
    } else {
        None
    };
    let embedded_day = embedded_stamp.as_deref().and_then(|t| t.get(..10));
    let file_stamp = item
        .file
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|time| {
            let nanos = match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => i128::try_from(d.as_nanos()).ok()?,
                Err(e) => -i128::try_from(e.duration().as_nanos()).ok()?,
            };
            OffsetDateTime::from_unix_timestamp_nanos(nanos)
                .ok()?
                .format(&Rfc3339)
                .ok()
        });
    let file_day = file_stamp.as_deref().and_then(|t| t.get(..10));
    // Keep both original candidates. Only compare the instants after
    // projecting them onto the same UTC calendar, never as a work date.
    let embedded_utc = embedded_stamp
        .as_deref()
        .and_then(|raw| OffsetDateTime::parse(raw, &Rfc3339).ok())
        .and_then(|stamp| stamp.checked_to_offset(time::UtcOffset::UTC))
        .map(|t| t.date().to_string());
    let conflict = matches!((embedded_utc.as_deref(),file_day),(Some(a),Some(b)) if a!=b);
    let evidence = json!({"embedded_day":embedded_day,"embedded_stamp":embedded_stamp,"file_day":file_day,"file_stamp":file_stamp,"file_zone":"UTC","conflict":conflict});
    let snapshot = version.document(&item.file)?;
    let (record, basis) = if snapshot.is_none() {
        version.analyze(&item.file, key, "historical_import", "standalone", None)?
    } else {
        let snapshot = snapshot.ok_or("damaged")?;
        let basis = tokens(
            &snapshot.body,
            key,
            Instant::now() + Duration::from_secs(30),
        );
        let analyzed = OffsetDateTime::now_local()
            .unwrap_or_else(|_| OffsetDateTime::now_utc())
            .format(&Rfc3339)
            .map_err(|_| "clock")?;
        let mut record = json!({"schema_version":"1.0","analyzer":{"id":"hhh.docx","version":"1.0.0"},"analyzed_at":analyzed,
       "observation":{"format":"docx","source":"historical_import","state":"standalone","limits":["unordered","missing_basis"],
       "revision_marks":{"insertions":snapshot.insertions,"deletions":snapshot.deletions}}});
        if let Some(values) = basis.as_ref() {
            record["observation"]["metrics"] = json!({"characters":values.len()});
        } else {
            record["observation"]["limits"] = json!(["unordered", "missing_basis", "limited"]);
        }
        (record, basis)
    };
    let record = validate_record(&serde_json::to_vec(&record).map_err(|_| "invalid")?)?;
    if crate::export::digest_until(&item.file, crate::reader::cancelled)? != hash {
        return Err("unstable");
    }
    Ok(Analyzed {
        // Do not leave a completed worker holding the original file open.
        stamp: item.into_stamp(),
        hash,
        generation,
        record,
        basis,
        evidence,
    })
}

// Equality of content alone must never merge unrelated templates. Only
// recognize an explicit OS copy suffix within the same folder and project.
pub(crate) fn copy_of(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let base = [" - Copy", " - 복사본", " copy", " 복사본"]
        .iter()
        .find_map(|s| stem.strip_suffix(s))?;
    if base.is_empty() {
        return None;
    }
    let mut name = std::ffi::OsString::from(base);
    name.push(".");
    name.push(path.extension()?);
    Some(path.with_file_name(name))
}

fn modified_stamp(mut file: &File) -> Option<String> {
    // Optional metadata has a tighter cap than the primary story. No relation
    // target, creator name, arbitrary property or event timestamp is followed.
    file.rewind().ok()?;
    let limited = std::cell::Cell::new(false);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut zip = ZipIterable::try_new(
        crate::package::directory(file, deadline, &limited),
        Default::default(),
    )
    .ok()?
    .enforce_header_consistency(true);
    if zip.len() > 10_000 {
        return None;
    }
    let mut part = None;
    for entry in zip.files().ok()? {
        if crate::package::expired(deadline) {
            return None;
        }
        let entry = entry.ok()?;
        if entry.name_raw() == b"docProps/core.xml" {
            if part.is_some()
                || entry.encrypted()
                || !entry.is_file()
                || entry.compressed_size() > 256 * 1024
                || entry.size() > 128 * 1024
            {
                return None;
            }
            part = Some(entry);
        }
    }
    let entry = part?;
    let size = entry.size();
    let mut reader = BufReader::new(file);
    let mut bytes = Vec::new();
    let mut compressed = crate::package::part(&mut reader, deadline, &limited);
    entry
        .with_reader(&mut compressed, Default::default())
        .ok()?
        .take(size + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != size {
        return None;
    }
    property_stamp(&bytes)
}

fn property_stamp(bytes: &[u8]) -> Option<String> {
    static STAMP: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        jsonschema::draft202012::options()
            .should_validate_formats(true)
            .build(&json!({"type":"string","format":"date-time"}))
            .expect("static date format")
    });
    const CORE: &str = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
    let mut xml = NsReader::from_reader(bytes);
    let mut depth = 0usize;
    let mut found = None;
    let mut target = false;
    let mut root = false;
    loop {
        let (ns, event) = xml.read_resolved_event().ok()?;
        match event {
            Event::Start(e) => {
                if depth >= 32 || target {
                    return None;
                }
                if depth == 0 {
                    if root
                        || e.local_name().as_ref() != "coreProperties"
                        || !matches!(ns, Bound(Namespace(CORE)))
                    {
                        return None;
                    }
                    root = true;
                }
                if depth == 1
                    && e.local_name().as_ref() == "modified"
                    && matches!(ns, Bound(Namespace("http://purl.org/dc/terms/")))
                {
                    if found.is_some() {
                        return None;
                    }
                    target = true;
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.checked_sub(1)?;
                if target && found.is_none() {
                    return None;
                }
                target = false;
            }
            Event::Text(e) if target => {
                let text = e.as_ref().trim();
                if found.is_some() || !STAMP.is_valid(&json!(text)) {
                    return None;
                }
                found = Some(text.to_owned());
            }
            Event::DocType(_) => return None,
            Event::Eof => return if depth == 0 { found } else { None },
            _ if target => return None,
            _ => {}
        }
    }
}
