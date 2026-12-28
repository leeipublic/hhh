//! Automatic observation only. Never turn a discovered path into a read using File::open.
//! Each child is opened relative to an already checked directory handle.
use std::{
    ffi::OsStr,
    fs::File,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};
use unicode_normalization::UnicodeNormalization;

type Checked<T> = Result<T, &'static str>;
const DENIED: &str = "outside_scope";
const UNAVAILABLE: &str = "unavailable";
/// The folder is on a network volume. Recording needs a folder on this device.
pub const NETWORK: &str = "network_folder";

/// Only the root check and the inventory report a network volume apart.
/// Every other caller keeps the scope error its handling already expects.
fn local(e: &'static str) -> &'static str {
    if e == NETWORK { DENIED } else { e }
}

/// The discovery policy covers all v1 formats. Content probes remain mandatory.
pub fn eligible(path: &Path) -> bool {
    allowed_name(path, false)
}

fn allowed_name(path: &Path, backup: bool) -> bool {
    crate::registry::format(path).is_some() && clean_name(path, backup)
}
pub(crate) fn other(path: &Path) -> bool {
    crate::registry::format(path).is_none()
        && clean_name(path, false)
        && !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("tmp") || s.eq_ignore_ascii_case("bak"))
}
fn clean_name(path: &Path, backup: bool) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    // Temporary siblings visible during an atomic export, including
    // the short window before the final name has been announced.
    if (name.starts_with(".cadcraft-tmp-") && path.extension().is_none())
        || name
            .strip_prefix('.')
            .and_then(|s| s.strip_suffix(".craft_tmp"))
            .is_some_and(|s| s.contains('.'))
    {
        return false;
    }
    !name.starts_with(['~', '#'])
        && !name.starts_with(".~")
        && !name.starts_with("._")
        && !name.contains(".tmp.")
        && (backup
            || (!name.contains("-autosave.")
                && !name.contains(".autosave.")
                && !name.contains(".bak.")
                && !path.components().any(|part| {
                    part.as_os_str()
                        .eq_ignore_ascii_case("Adobe Premiere Pro Auto-Save")
                })))
}

pub struct Opened {
    pub file: File,
    pub relative: String,
    pub identity: String,
    pub(crate) size: u64,
    pub(crate) modified: SystemTime,
}

/// A verified file on its way to the commit. The handle keeps its file ID from
/// being used again until then.
#[cfg(not(windows))]
pub(crate) type Kept = Opened;
/// A deleted file does not pass its NTFS ID on, and Windows refuses to rename any folder
/// above an open file. A sealed result can wait, so it lets go of its file.
#[cfg(windows)]
pub(crate) struct Kept {
    pub(crate) relative: String,
    pub(crate) identity: String,
    pub(crate) size: u64,
    modified: SystemTime,
    _file: Option<File>,
}
#[cfg(windows)]
impl Kept {
    pub(crate) fn new(opened: Opened, release: bool) -> Self {
        Self {
            relative: opened.relative,
            identity: opened.identity,
            size: opened.size,
            modified: opened.modified,
            _file: (!release).then_some(opened.file),
        }
    }
    pub(crate) fn stamp(&self) -> Stamp {
        Stamp {
            identity: self.identity.clone(),
            size: self.size,
            modified: self.modified,
        }
    }
    pub(crate) fn unchanged(&self, now: &Opened) -> bool {
        now.stamp() == self.stamp()
    }
}

#[derive(PartialEq, Clone)]
pub(crate) struct Stamp {
    identity: String,
    size: u64,
    modified: SystemTime,
}
pub(crate) const MAX_FOLDER_FILES: usize = 4096;

impl Stamp {
    #[cfg(windows)]
    pub(crate) fn identity(&self) -> &str {
        &self.identity
    }
    #[cfg(windows)]
    pub(crate) fn modified(&self) -> SystemTime {
        self.modified
    }
    pub(crate) fn len(&self) -> u64 {
        self.size
    }
    pub(crate) fn same_file(&self, opened: &Opened) -> bool {
        self.identity == opened.identity
    }
    pub(crate) fn matches(&self, opened: &Opened) -> bool {
        self.identity == opened.identity
            && self.size == opened.size
            && self.modified == opened.modified
    }
}
impl Opened {
    /// A second opener is not proof of a write. Use only as a bounded
    /// retry hint for a possible truncate-and-fill, never as a lock.
    #[cfg(windows)]
    pub(crate) fn confirm_empty(&self, path: &Path) -> bool {
        // A writer can fill and close between the empty sample and the
        // handle query, or even while the kernel is looking for openers.
        self.size == 0 && !platform::another_open(&self.file) && self.confirm_sample(path).is_ok()
    }

    // The handle pins the same file ID for the duration of the read.
    // Reject detached or moved handles, new aliases and changed metadata.
    #[cfg(windows)]
    pub(crate) fn confirm_sample(&self, path: &Path) -> Checked<()> {
        let md = self.file.metadata().map_err(|_| UNAVAILABLE)?;
        if md.len() != self.size || md.modified().map_err(|_| UNAVAILABLE)? != self.modified {
            return Err("locked");
        }
        platform::verify_attached(&self.file)?;
        platform::verify(&self.file, path, false)
    }
    /// When anything about the file last changed, its name included.
    #[cfg(windows)]
    pub(crate) fn changed(&self) -> Checked<SystemTime> {
        platform::changed(&self.file)
    }
    pub(crate) fn stamp(&self) -> Stamp {
        Stamp {
            identity: self.identity.clone(),
            size: self.size,
            modified: self.modified,
        }
    }
    pub(crate) fn into_stamp(self) -> Stamp {
        Stamp {
            identity: self.identity,
            size: self.size,
            modified: self.modified,
        }
    }
    pub fn unchanged(&self, other: &Self) -> bool {
        self.identity == other.identity
            && self.size == other.size
            && self.modified == other.modified
    }
}

pub struct Scope {
    pub(crate) grant_token: std::sync::Arc<()>,
    root: PathBuf,
    grant: File,
    exclusions: Vec<PathBuf>,
}

// Fail closed on non-text names rather than conflating paths via lossy conversion.
pub(crate) fn relative_key(path: &Path) -> Checked<PathBuf> {
    let mut key = PathBuf::new();
    for c in path.components() {
        let Component::Normal(name) = c else {
            return Err(DENIED);
        };
        let name = name.to_str().ok_or(DENIED)?;
        #[cfg(windows)]
        if name.contains(':') || name.ends_with(['.', ' ']) {
            return Err(DENIED);
        }
        key.push(name.to_lowercase().nfc().collect::<String>());
    }
    if key.as_os_str().is_empty() {
        return Err(DENIED);
    }
    Ok(key)
}

fn walk(root: &Path) -> Checked<File> {
    let mut parts = root.components();
    let (mut current, mut dir) = platform::volume(&mut parts)?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(DENIED);
        };
        current.push(name);
        dir = platform::child(&dir, name, true)?;
    }
    platform::verify(&dir, &current, true)?;
    Ok(dir)
}

/// An interrupted periodic pass retains one directory stream. Revalidate
/// its location against the grant on each turn. Never persist raw names.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FileCounts {
    pub checked: usize,
    pub excluded: usize,
    pub excluded_folders: usize,
    pub unsupported: usize,
    pub candidates: usize,
    pub formats: std::collections::BTreeSet<String>,
}

pub(crate) struct InventoryPage {
    pub(crate) counts: FileCounts,
    pub(crate) names_only: bool,
    pub(crate) extra: Option<Vec<PathBuf>>,
    #[cfg(windows)]
    pub(crate) suggested: Option<(u64, u128)>,
    todo: Vec<PathBuf>,
    current: Option<(PathBuf, File, Listing)>,
    /// A folder could not be listed. The pass did not see everything.
    pub(crate) incomplete: bool,
    /// One of those folders is on a network volume.
    pub(crate) network: bool,
    /// Supported documents that were listed but could not be opened, such as
    /// hard links, files without read permission or cloud placeholders. Each
    /// is a gap in one file, not in the folder. Consumers may drain it.
    pub(crate) unreadable: Vec<PathBuf>,
    // Failed opens in the folder being listed. Settled when its listing ends.
    suspects: Vec<PathBuf>,
    // Only folders named by notices, not the whole project.
    #[cfg(windows)]
    arrivals: bool,
}
#[cfg(target_os = "macos")]
use platform::Listing;
#[cfg(windows)]
struct Listing {
    entries: std::vec::IntoIter<(String, bool, u64)>,
    size: u64,
    skip_other: bool,
}
#[cfg(windows)]
impl Listing {
    fn new(dir: &File) -> Checked<Self> {
        Ok(Self {
            entries: platform::sized_entries(dir, false)?.into_iter(),
            size: 0,
            skip_other: false,
        })
    }
    fn next(&mut self, _strict: bool) -> Checked<Option<(String, bool)>> {
        Ok(self.entries.next().map(|(name, dir, size)| {
            self.size = size;
            (name, dir)
        }))
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
struct Listing(std::vec::IntoIter<(String, bool)>);
#[cfg(not(any(windows, target_os = "macos")))]
impl Listing {
    fn new(dir: &File) -> Checked<Self> {
        Ok(Self(platform::entries(dir, false)?.into_iter()))
    }
    fn next(&mut self, _strict: bool) -> Checked<Option<(String, bool)>> {
        Ok(self.0.next())
    }
}

impl InventoryPage {
    pub(crate) fn start(scope: &Scope) -> Self {
        Self {
            todo: vec![scope.root.clone()],
            counts: Default::default(),
            names_only: false,
            extra: None,
            #[cfg(windows)]
            suggested: None,
            current: None,
            incomplete: false,
            network: false,
            unreadable: Vec::new(),
            suspects: Vec::new(),
            #[cfg(windows)]
            arrivals: false,
        }
    }
    pub(crate) fn subtrees(scope: &Scope, roots: std::collections::BTreeSet<PathBuf>) -> Self {
        let mut page = Self::start(scope);
        #[cfg(windows)]
        {
            page.arrivals = true;
        }
        page.todo = roots
            .iter()
            .filter(|p| !p.ancestors().skip(1).any(|a| roots.contains(a)))
            .cloned()
            .collect();
        page
    }
    pub(crate) fn more(&self) -> bool {
        self.current.is_some() || !self.todo.is_empty()
    }
    pub(crate) fn step(
        &mut self,
        scope: &Scope,
        check: impl FnMut(PathBuf, Option<Opened>),
    ) -> Checked<()> {
        self.step_bounded(scope, false, check)
    }

    // Large runs of names can share the same scope check. Limit live handles
    // independently, and keep the time slice for other projects.
    pub(crate) fn step_bounded(
        &mut self,
        scope: &Scope,
        bulk: bool,
        mut check: impl FnMut(PathBuf, Option<Opened>),
    ) -> Checked<()> {
        let start = std::time::Instant::now();
        if let Some((path, dir, _)) = &self.current {
            scope.verified_selection()?;
            if platform::verify(dir, path, true).is_err() {
                self.abandon();
            }
        }
        let mut candidates = 0;
        let mut path_bytes = 0;
        for _ in 0..if bulk { 1024 } else { 64 } {
            if self.current.is_none() {
                let Some(path) = self.todo.pop() else { break };
                let relative = path.strip_prefix(&scope.root).map_err(|_| DENIED)?;
                let parent = scope.directory()?;
                let opened = descend_reporting_network(parent, relative);
                #[cfg(test)]
                let opened = opened.and_then(|dir| inject::network(&path).map_or(Ok(dir), Err));
                let (dir, list) = match opened.and_then(|dir| {
                    platform::verify(&dir, &path, true)?;
                    let list = Listing::new(&dir)?;
                    Ok((dir, list))
                }) {
                    Ok(opened) => opened,
                    // An arriving folder can be renamed or deleted before its
                    // turn. Its next notice covers it, so nothing is missed.
                    #[cfg(windows)]
                    Err(_) if self.arrivals && scope.folder_absent(&path) == Ok(true) => continue,
                    Err(e) => {
                        self.network |= e == NETWORK;
                        self.incomplete = true;
                        continue;
                    }
                };
                // Keep discovering supported documents in recommended folders,
                // but never open their excluded siblings just to compute sizes.
                #[cfg(windows)]
                let list = {
                    let mut list = list;
                    list.skip_other =
                        self.suggested.is_some() && crate::store::catalog::suggested(relative);
                    list
                };
                self.current = Some((path, dir, list));
            }
            let (path, _, list) = self.current.as_mut().unwrap();
            match list.next(false) {
                Ok(Some((name, is_dir))) => {
                    let child = path.join(name);
                    let allowed = scope.approved(&child).is_ok();
                    if is_dir {
                        if allowed {
                            self.todo.push(child);
                        } else {
                            self.counts.excluded_folders += 1;
                        }
                    } else {
                        self.counts.checked += 1;
                        if !allowed {
                            self.counts.excluded += 1;
                        } else if let Some(rule) = crate::registry::format(&child) {
                            if !eligible(&child) {
                                self.counts.excluded += 1;
                                continue;
                            }
                            self.counts.candidates += 1;
                            candidates += 1;
                            self.counts.formats.insert(rule.to_ascii_uppercase());
                            if self.names_only {
                                continue;
                            }
                            match scope.open(&child) {
                                Ok(file) => check(child, Some(file)),
                                Err("locked") => check(child, None),
                                // A replaced or vanished folder is still a folder gap.
                                Err(_) if scope.verified_selection().is_err() => {
                                    self.incomplete = true
                                }
                                Err(_) => self.suspects.push(child),
                            }
                        } else {
                            self.counts.unsupported += 1;
                            if let Some(extra) = &mut self.extra
                                && other(&child)
                            {
                                #[cfg(windows)]
                                if list.skip_other
                                    && let Some((count, bytes)) = &mut self.suggested
                                {
                                    *count += 1;
                                    *bytes += u128::from(list.size);
                                    continue;
                                }
                                path_bytes += child.as_os_str().len();
                                extra.push(child)
                            }
                        }
                    }
                }
                Ok(None) => self.settle(scope),
                Err(_) => self.abandon(),
            }
            if candidates >= 64
                || path_bytes >= 512 * 1024
                || start.elapsed() >= std::time::Duration::from_millis(5)
            {
                break;
            }
        }
        Ok(())
    }
}

impl InventoryPage {
    /// Close the folder whose listing ended. A document that failed to open
    /// and is no longer listed was deleted meanwhile, which is not a gap. Only
    /// folders with failed opens are listed again.
    fn settle(&mut self, scope: &Scope) {
        let Some((path, _, _)) = self.current.take() else {
            return;
        };
        if self.suspects.is_empty() {
            return;
        }
        match scope.names(&path) {
            Ok(names) => {
                for child in std::mem::take(&mut self.suspects) {
                    let listed = child
                        .file_name()
                        .and_then(OsStr::to_str)
                        .is_none_or(|name| names.contains(name));
                    if listed {
                        self.unreadable.push(child);
                    } else {
                        self.counts.candidates -= 1;
                    }
                }
            }
            // The folder itself was moved, deleted or replaced meanwhile.
            Err(_) => self.abandon(),
        }
    }
    /// The folder being listed could not be read to its end. That is a gap
    /// in the folder, so its failed opens are not reported as single files.
    fn abandon(&mut self) {
        self.incomplete = true;
        self.current = None;
        self.suspects.clear();
    }
}

impl Scope {
    /// Names in one folder below the root, from a fresh handle so an
    /// earlier listing of the same folder does not affect it.
    fn names(&self, path: &Path) -> Checked<std::collections::BTreeSet<String>> {
        let relative = path.strip_prefix(&self.root).map_err(|_| DENIED)?;
        let dir = descend(self.directory()?, relative)?;
        platform::verify(&dir, path, true)?;
        Ok(platform::entries(&dir, false)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }
    /// Use the spelling enumerated by the same verified handles as the
    /// inventory. Directory rename hints may have decomposed components.
    #[cfg(target_os = "macos")]
    pub(crate) fn directory_spelling(&self, path: &Path) -> Checked<PathBuf> {
        let mut actual = self.root.clone();
        for part in self.approved(path)? {
            let name = part.to_str().ok_or(DENIED)?;
            if name.is_ascii() {
                actual.push(name);
            } else {
                let mut names = self
                    .names(&actual)?
                    .into_iter()
                    .filter(|s| s.nfc().eq(name.nfc()));
                actual.push(names.next().ok_or(DENIED)?);
                if names.next().is_some() {
                    return Err(DENIED);
                }
            }
        }
        self.approved(&actual)?;
        Ok(actual)
    }

    /// The file's folder still lists its name. An open can fail for a name
    /// that was renamed or deleted, which is not an unreadable file.
    pub(crate) fn listed(&self, path: &Path) -> Checked<bool> {
        let key = relative_key(Path::new(path.file_name().ok_or(DENIED)?))?;
        for name in self.names(path.parent().ok_or(DENIED)?)? {
            if relative_key(Path::new(&name))? == key {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Local browser. Resolve only below the original handle and never follow links.
    pub fn children(&self, relative: &Path, offset: usize) -> Checked<serde_json::Value> {
        let mut path = self.root.clone();
        if !relative.as_os_str().is_empty() {
            path.push(relative);
            relative_key(relative)?;
            self.approved(&path)?;
        }
        let dir = descend(self.directory()?, relative)?;
        platform::verify(&dir, &path, true)?;
        let mut list = Listing::new(&dir)?;
        let mut entries = Vec::new();
        let mut skipped = 0;
        let mut more = false;
        while let Some((name, folder)) = list.next(false)? {
            let child = path.join(&name);
            if self.approved(&child).is_err() {
                continue;
            }
            if skipped < offset {
                skipped += 1;
                continue;
            }
            if entries.len() == 100 {
                more = true;
                break;
            }
            entries.push(serde_json::json!({"name":name,"folder":folder,"supported":!folder && eligible(&child)}));
        }
        platform::verify(&dir, &path, true)?;
        self.directory()?;
        Ok(serde_json::json!({"entries":entries,"more":more}))
    }
    /// Only inspect names. A partial scan is never a successful empty result.
    pub fn survey(&self, mut cancelled: impl FnMut(usize) -> bool) -> Checked<FileCounts> {
        let mut scan = InventoryPage::start(self);
        scan.names_only = true;
        while scan.more() {
            if cancelled(scan.counts.checked) {
                return Err("cancelled");
            }
            scan.step(self, |_, _| {})?;
            if scan.incomplete {
                return Err("incomplete");
            }
        }
        self.directory()?;
        Ok(scan.counts)
    }
    pub fn exclusions(&self) -> Vec<PathBuf> {
        self.exclusions.clone()
    }
    pub fn new(root: &Path, exclusions: &[PathBuf]) -> Checked<Self> {
        if !root.is_absolute() {
            return Err(DENIED);
        }
        let exclusions = exclusions
            .iter()
            .map(|p| relative_key(p))
            .collect::<Checked<_>>()?;
        let grant = walk(root)?;
        Ok(Self {
            grant_token: Default::default(),
            root: root.to_owned(),
            grant,
            exclusions,
        })
    }

    // The QA dialog only supports a scene in the selected Godot root.
    // Inspect directory entries, never open a target or project.godot.
    #[cfg(target_os = "macos")]
    pub(crate) fn scene_index(&self, source: &str) -> Option<crate::reader::asset_refs::Index> {
        if crate::registry::format(Path::new(source)) != Some("tscn") || source.contains('/') {
            return None;
        }
        let dir = self.directory().ok()?;
        platform::verify(&dir, self.root(), true).ok()?;
        let names: Vec<_> = platform::bounded_entries(&dir, true, 4096)
            .ok()?
            .into_iter()
            .filter(|(name, is_dir)| !is_dir && self.approved(&self.root.join(name)).is_ok())
            .map(|(name, _)| name)
            .collect();
        if !names.iter().any(|n| n == "project.godot") {
            return None;
        }
        let marker = platform::local_entry(&dir, "project.godot")?;
        let scenes = names.into_iter().filter_map(|n| {
            let path = Path::new(&n);
            if !eligible(path) || crate::registry::format(path) != Some("tscn") {
                return None;
            }
            let id = platform::local_entry(&dir, &n)?;
            Some((n, id))
        });
        crate::reader::asset_refs::Index::new(scenes, source, marker)
    }
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn scene_index(&self, _: &str) -> Option<crate::reader::asset_refs::Index> {
        None
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The volume and file ID of the directory handle granted at selection time.
    pub fn root_identity(&self) -> Checked<String> {
        platform::identity(&self.grant)
    }

    fn directory(&self) -> Checked<File> {
        let now = walk(&self.root).map_err(local)?;
        if platform::identity(&now)? != platform::identity(&self.grant)? {
            return Err(DENIED);
        }
        Ok(now)
    }

    pub(crate) fn approved<'a>(&self, path: &'a Path) -> Checked<&'a Path> {
        let relative = path.strip_prefix(&self.root).map_err(|_| DENIED)?;
        let key = relative_key(relative)?;
        if self.exclusions.iter().any(|p| key.starts_with(p)) {
            return Err(DENIED);
        }
        Ok(relative)
    }

    /// Compare an existing approved handle to a separately approved destination.
    /// OS-resolved paths never leave platform::verify or become lookup inputs.
    pub(crate) fn handle_at(&self, old: &Opened, destination: &Path) -> Checked<bool> {
        let now = self.open(destination)?;
        Ok(old.identity == now.identity && platform::verify(&old.file, destination, false).is_ok())
    }

    pub(crate) fn parent_identity(&self, path: &Path) -> Checked<String> {
        let relative = self.approved(path)?;
        let parent = descend(self.directory()?, relative.parent().ok_or(DENIED)?)?;
        platform::verify(&parent, path.parent().ok_or(DENIED)?, true)?;
        platform::identity(&parent)
    }

    pub(crate) fn folder_id(&self, path: &Path) -> Checked<String> {
        let relative = self.approved(path)?;
        let dir = descend(self.directory()?, relative)?;
        platform::verify(&dir, path, true)?;
        platform::identity(&dir)
    }
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn remember_parents(
        &self,
        file: &Path,
        known: &mut std::collections::BTreeMap<PathBuf, String>,
    ) -> Checked<()> {
        let relative = self.approved(file)?;
        let mut handle = self.directory()?;
        let mut path = self.root.clone();
        known.insert(path.clone(), platform::identity(&handle)?);
        for name in relative.parent().ok_or(DENIED)?.iter().take(64) {
            path.push(name);
            handle = platform::child(&handle, name, true).map_err(local)?;
            platform::verify(&handle, &path, true)?;
            known.insert(path.clone(), platform::identity(&handle)?);
        }
        Ok(())
    }

    /// Re-enumerate an approved destination without traversing descendants
    /// excluded at either endpoint. Never apply a truncated list as a move.
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn moved_children(&self, from: &Path, to: &Path) -> Checked<Vec<PathBuf>> {
        self.inventory_under(from, to, MAX_FOLDER_FILES)
    }
    #[cfg(any(windows, target_os = "macos"))]
    fn inventory_under(&self, from: &Path, to: &Path, limit: usize) -> Checked<Vec<PathBuf>> {
        self.approved(from)?;
        self.approved(to)?;
        let mut pending = vec![to.to_owned()];
        let mut budget = 4 * limit;
        let mut files = vec![];
        while let Some(parent) = pending.pop() {
            let dir = descend(self.directory()?, self.approved(&parent)?)?;
            platform::verify(&dir, &parent, true)?;
            let entries = platform::bounded_entries(&dir, true, budget)?;
            budget -= entries.len();
            for (name, is_dir) in entries {
                let child = parent.join(name);
                let old = from.join(child.strip_prefix(to).map_err(|_| DENIED)?);
                if self.approved(&child).is_err() || self.approved(&old).is_err() {
                    continue;
                }
                if is_dir {
                    pending.push(child);
                } else if eligible(&child) {
                    if files.len() == limit {
                        return Err("limited");
                    }
                    self.open(&child)?;
                    files.push(child);
                }
            }
        }
        files.sort();
        Ok(files)
    }

    /// Return only candidates for the registered formats.
    pub fn files(&self) -> Checked<Vec<PathBuf>> {
        self.files_where(|_, _| true)
    }

    pub(crate) fn complete_files(&self, limit: usize) -> Checked<Vec<PathBuf>> {
        self.enumerate(Some(limit), |_, _| true)
    }

    pub(crate) fn files_where(
        &self,
        include: impl Fn(&Path, &Opened) -> bool,
    ) -> Checked<Vec<PathBuf>> {
        self.enumerate(None, include)
    }

    fn enumerate(
        &self,
        limit: Option<usize>,
        include: impl Fn(&Path, &Opened) -> bool,
    ) -> Checked<Vec<PathBuf>> {
        let mut files = vec![];
        let mut pending = vec![self.root.clone()];
        while let Some(path) = pending.pop() {
            let directory = self.directory()?;
            let Ok(directory) = descend(
                directory,
                path.strip_prefix(&self.root).map_err(|_| DENIED)?,
            ) else {
                if limit.is_some() {
                    return Err("incomplete");
                }
                continue;
            };
            platform::verify(&directory, &path, true)?;
            for (name, is_dir) in platform::entries(&directory, limit.is_some())? {
                let child = path.join(name);
                if self.approved(&child).is_err() {
                    continue;
                }
                if is_dir {
                    pending.push(child);
                } else if eligible(&child) {
                    match self.open(&child) {
                        Ok(file) if include(&child, &file) => files.push(child),
                        Ok(_) => {}
                        Err(_) if limit.is_some() => return Err("incomplete"),
                        Err("locked") => files.push(child),
                        Err(_) => {}
                    }
                }
                if limit.is_some_and(|n| files.len() + pending.len() > n) {
                    return Err("limited");
                }
            }
        }
        files.sort();
        Ok(files)
    }

    pub fn open(&self, path: &Path) -> Checked<Opened> {
        self.open_candidate(path, false)
    }
    pub(crate) fn open_candidate(&self, path: &Path, direct: bool) -> Checked<Opened> {
        if !allowed_name(path, direct) {
            return Err(DENIED);
        }
        self.open_checked(path)
    }
    pub(crate) fn open_other(&self, path: &Path) -> Checked<Opened> {
        if !other(path) {
            return Err(DENIED);
        }
        self.open_checked(path)
    }
    fn open_checked(&self, path: &Path) -> Checked<Opened> {
        let relative = self.approved(path)?;
        let parent = descend(self.directory()?, relative.parent().ok_or(DENIED)?)?;
        self.open_child(path, relative, &parent)
    }
    /// Which file has this name now, and its size and time. Never its bytes:
    /// this also answers while another program keeps the file to itself.
    #[cfg(windows)]
    pub(crate) fn stamp(&self, path: &Path) -> Checked<Stamp> {
        let relative = self.approved(path)?;
        let parent = descend(self.directory()?, relative.parent().ok_or(DENIED)?)?;
        let file = platform::attributes(&parent, relative.file_name().ok_or(DENIED)?)?;
        Ok(Self::checked_file(path, relative, file)?.into_stamp())
    }
    /// A rapidly reused temp name can disappear between two walks from
    /// the grant. Query the SAME approved parent around one full listing.
    /// None means the listing and the two opens raced, never proof of absence.
    #[cfg(windows)]
    pub(crate) fn replacement_slot(
        &self,
        path: &Path,
        parent_id: &str,
        acceptable: impl Fn(Stamp) -> bool,
    ) -> Checked<Option<bool>> {
        let relative = self.approved(path)?;
        let parent = path.parent().ok_or(DENIED)?;
        let dir = descend(self.directory()?, relative.parent().ok_or(DENIED)?)?;
        platform::verify(&dir, parent, true)?;
        if platform::identity(&dir)? != parent_id {
            return Err(DENIED);
        }
        let name = relative.file_name().ok_or(DENIED)?;
        let current = || {
            let file = platform::slot_attributes(&dir, name)?;
            Ok::<_, &'static str>(Self::checked_file(path, relative, file)?.into_stamp())
        };
        if let Ok(other) = current() {
            return Ok(Some(acceptable(other)));
        }
        if short_alias(name) {
            return Err(DENIED);
        }
        let key = relative_key(Path::new(name))?;
        for child in platform::names(&dir)? {
            if relative_key(Path::new(&child))? == key {
                return match current() {
                    Ok(other) => Ok(Some(acceptable(other))),
                    Err("delete_pending") => Err("delete_pending"),
                    Err(_) => Ok(None),
                };
            }
        }
        Ok(Some(self.parent_identity(path)? == parent_id))
    }
    fn open_child(&self, path: &Path, relative: &Path, parent: &File) -> Checked<Opened> {
        let file =
            platform::child(parent, relative.file_name().ok_or(DENIED)?, false).map_err(local)?;
        Self::checked_file(path, relative, file)
    }
    fn checked_file(path: &Path, relative: &Path, file: File) -> Checked<Opened> {
        platform::verify(&file, path, false)?;
        let metadata = file.metadata().map_err(|_| UNAVAILABLE)?;
        Ok(Opened {
            identity: platform::identity(&file)?,
            relative: relative
                .components()
                .collect::<PathBuf>()
                .into_os_string()
                .into_string()
                .map_err(|_| DENIED)?,
            size: metadata.len(),
            modified: metadata.modified().map_err(|_| UNAVAILABLE)?,
            file,
        })
    }
}

impl Scope {
    /// Recheck the selected handle against the path just before committing
    /// a new encrypted grant. Caller must retain all previous exclusions.
    pub(crate) fn verified_selection(&self) -> Checked<(String, &[PathBuf])> {
        Ok((platform::identity(&self.directory()?)?, &self.exclusions))
    }

    /// Absence is stronger evidence than a failed open. An incomplete
    /// enumeration or an ambiguous name must never authorize relocation.
    pub(crate) fn confirmed_absent(&self, path: &Path, parent_id: &str) -> Checked<bool> {
        self.name_absent(path, parent_id, None)
    }

    /// Only for a native move with separately verified identity at the destination.
    /// Never use the destination exception for deletion, replacement or exclusions.
    pub(crate) fn moved_away(
        &self,
        path: &Path,
        parent_id: &str,
        to: &Path,
        directory: bool,
    ) -> Checked<bool> {
        self.name_absent(path, parent_id, Some((to, directory)))
    }

    fn name_absent(
        &self,
        path: &Path,
        parent_id: &str,
        _moved: Option<(&Path, bool)>,
    ) -> Checked<bool> {
        let relative = self.approved(path)?;
        let parent = path.parent().ok_or(DENIED)?;
        let dir = descend(self.directory()?, relative.parent().ok_or(DENIED)?)?;
        platform::verify(&dir, parent, true)?;
        if platform::identity(&dir)? != parent_id {
            return Ok(false);
        }
        let name = path.file_name().ok_or(DENIED)?;
        let key = relative_key(Path::new(name))?;
        #[cfg(windows)]
        if short_alias(name) {
            return Ok(false);
        }
        // Every entry counts, whatever its type: a link or special file with
        // this name means the name is still taken.
        #[cfg(windows)]
        let mut collision = false;
        for child in platform::names(&dir)? {
            if relative_key(Path::new(&child))? == key {
                #[cfg(windows)]
                if _moved.is_some() && OsStr::new(&child) != name {
                    collision = true;
                    continue;
                }
                return Ok(false);
            }
        }
        // NTFS can hold both Unicode spellings. In a case-only rename the
        // old spelling can still open the *destination*. Require an explicit
        // missing-name status or the exact new path on the resulting handle.
        #[cfg(windows)]
        if collision && let Some((to, directory)) = _moved {
            self.approved(to)?;
            if let Some(file) = platform::existing_child(&dir, name, directory)? {
                platform::verify(&file, to, directory)?;
            }
        }
        Ok(self.parent_identity(path)? == parent_id)
    }
}

/// Could be the generated 8.3 alias of an entry listed under a longer name.
/// Windows always puts a digit after the tilde of an alias.
#[cfg(windows)]
fn short_alias(name: &OsStr) -> bool {
    name.to_str().is_none_or(|name| {
        name.split('~')
            .skip(1)
            .any(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    })
}

#[cfg(windows)]
impl Scope {
    /// This folder or one above it is gone: a complete listing of the closest
    /// folder that still exists does not have the next name. Links, other
    /// entries under that name and failed listings prove nothing.
    pub(crate) fn folder_absent(&self, folder: &Path) -> Checked<bool> {
        let relative = self.approved(folder)?;
        let mut dir = self.directory()?;
        let mut at = self.root.clone();
        for name in relative {
            if let Ok(next) = platform::child(&dir, name, true) {
                dir = next;
                at.push(name);
                continue;
            }
            let key = relative_key(Path::new(name))?;
            if short_alias(name) {
                return Ok(false);
            }
            for entry in platform::names(&dir)? {
                if relative_key(Path::new(&entry))? == key {
                    return Ok(false);
                }
            }
            platform::verify(&dir, &at, true)?;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Test-only: report a folder as being on a network volume when the
/// inventory opens it. Inventory runs on its own thread, so folders are keyed
/// by absolute path. Tests running in parallel must use their own folders.
#[cfg(test)]
pub(crate) mod inject {
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
    };
    static NETWORK: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    pub(crate) struct Network(PathBuf);
    impl Drop for Network {
        fn drop(&mut self) {
            let mut list = NETWORK.lock().unwrap_or_else(|p| p.into_inner());
            list.retain(|p| *p != self.0);
        }
    }
    /// Listing `folder` fails as a network folder until the guard is dropped.
    pub(crate) fn network_folder(folder: &Path) -> Network {
        let mut list = NETWORK.lock().unwrap_or_else(|p| p.into_inner());
        list.push(folder.to_owned());
        Network(folder.to_owned())
    }
    pub(super) fn network(folder: &Path) -> Option<&'static str> {
        let list = NETWORK.lock().unwrap_or_else(|p| p.into_inner());
        list.iter().any(|p| p == folder).then_some(super::NETWORK)
    }
}

fn descend(dir: File, relative: &Path) -> Checked<File> {
    descend_reporting_network(dir, relative).map_err(local)
}

fn descend_reporting_network(mut dir: File, relative: &Path) -> Checked<File> {
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(DENIED);
        };
        dir = platform::child(&dir, name, true)?;
    }
    Ok(dir)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        fs::OpenOptions,
        mem::offset_of,
        os::windows::{
            ffi::OsStrExt,
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle},
        },
        path::{Components, Prefix},
    };
    use windows_sys::{
        Wdk::{
            Foundation::OBJECT_ATTRIBUTES,
            Storage::FileSystem::{
                FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_NO_RECALL,
                FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
            },
        },
        Win32::{
            Foundation::{
                ERROR_NO_MORE_FILES, GetLastError, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE,
                STATUS_DELETE_PENDING, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SHARING_VIOLATION,
                UNICODE_STRING,
            },
            Storage::FileSystem::*,
            System::IO::IO_STATUS_BLOCK,
        },
    };

    const FORBIDDEN: u32 = FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

    pub(super) fn volume(parts: &mut Components<'_>) -> Checked<(PathBuf, File)> {
        let Some(Component::Prefix(p)) = parts.next() else {
            return Err(DENIED);
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = p.kind() else {
            // A share such as \\server\share is a network folder.
            return Err(match p.kind() {
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) => NETWORK,
                _ => DENIED,
            });
        };
        if parts.next() != Some(Component::RootDir) {
            return Err(DENIED);
        }
        let root = format!("{}:\\", letter as char);
        let wide: Vec<_> = root.encode_utf16().chain([0]).collect();
        // SAFETY: NUL-terminated drive root. Accept removable, fixed and RAM
        // disks only. A mapped network drive (DRIVE_REMOTE) is reported apart.
        match unsafe { GetDriveTypeW(wide.as_ptr()) } {
            2 | 3 | 6 => {}
            4 => return Err(NETWORK),
            _ => return Err(DENIED),
        }
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(
                FILE_FLAG_BACKUP_SEMANTICS
                    | FILE_FLAG_OPEN_REPARSE_POINT
                    | FILE_FLAG_OPEN_NO_RECALL,
            )
            .open(&root)
            .map_err(|_| UNAVAILABLE)?;
        Ok((root.into(), dir))
    }

    pub(super) fn child(dir: &File, name: &OsStr, directory: bool) -> Checked<File> {
        existing_child(dir, name, directory)?.ok_or(UNAVAILABLE)
    }

    pub(super) fn attributes(dir: &File, name: &OsStr) -> Checked<File> {
        slot_attributes(dir, name).map_err(|e| {
            if e == "delete_pending" {
                UNAVAILABLE
            } else {
                e
            }
        })
    }

    pub(super) fn slot_attributes(dir: &File, name: &OsStr) -> Checked<File> {
        lookup(dir, name, false, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?.ok_or(UNAVAILABLE)
    }

    pub(super) fn existing_child(
        dir: &File,
        name: &OsStr,
        directory: bool,
    ) -> Checked<Option<File>> {
        lookup(dir, name, directory, FILE_GENERIC_READ)
    }

    fn lookup(dir: &File, name: &OsStr, directory: bool, access: u32) -> Checked<Option<File>> {
        if name
            .to_str()
            .is_none_or(|s| s.contains([':', '/', '\\', '\0']) || s.ends_with(['.', ' ']))
        {
            return Err(DENIED);
        }
        let mut wide: Vec<_> = name.encode_wide().collect();
        let len = u16::try_from(wide.len() * 2).map_err(|_| DENIED)?;
        let text = UNICODE_STRING {
            Length: len,
            MaximumLength: len,
            Buffer: wide.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: dir.as_raw_handle(),
            ObjectName: &text,
            Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
            ..Default::default()
        };
        let mut handle = std::ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        let kind = if directory {
            FILE_DIRECTORY_FILE
        } else {
            FILE_NON_DIRECTORY_FILE
        };
        // SAFETY: name is a single component and all pointer targets live through this synchronous call.
        let result = unsafe {
            NtOpenFile(
                &mut handle,
                access,
                &attributes,
                &mut status,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                kind | FILE_SYNCHRONOUS_IO_NONALERT
                    | FILE_OPEN_REPARSE_POINT
                    | if directory { 0 } else { FILE_OPEN_NO_RECALL },
            )
        };
        if result == STATUS_DELETE_PENDING && access == (FILE_READ_ATTRIBUTES | SYNCHRONIZE) {
            return Err("delete_pending");
        }
        if result == STATUS_OBJECT_NAME_NOT_FOUND {
            return Ok(None);
        }
        if result == STATUS_SHARING_VIOLATION {
            return Err("locked");
        }
        if result < 0 {
            return Err(UNAVAILABLE);
        }
        // SAFETY: NtOpenFile transferred ownership of a new handle.
        let file = unsafe { File::from_raw_handle(handle) };
        inspect(&file, directory)?;
        Ok(Some(file))
    }

    /// A scoped, shareable read. NTFS excludes the queried file object
    /// itself. Do not interpret or retain process identifiers. A filesystem
    /// that cannot answer still gets the ordinary stability checks.
    pub(super) fn another_open(file: &File) -> bool {
        use windows_sys::Wdk::Storage::FileSystem::{
            FileProcessIdsUsingFileInformation, NtQueryInformationFile,
        };
        use windows_sys::Win32::Foundation::STATUS_BUFFER_OVERFLOW;

        let mut status = IO_STATUS_BLOCK::default();
        // A ULONG count followed by a pointer-aligned, variable-length list.
        let mut info = [0usize; 2];
        // SAFETY: lookup opened a synchronous handle. Both buffers are
        // correctly aligned and remain live throughout the call.
        let result = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle(),
                &mut status,
                info.as_mut_ptr().cast(),
                size_of_val(&info) as u32,
                FileProcessIdsUsingFileInformation,
            )
        };
        result == STATUS_BUFFER_OVERFLOW || (result == 0 && info[0] as u32 != 0)
    }

    fn inspect(file: &File, dir: bool) -> Checked<()> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let handle = file.as_raw_handle();
        // SAFETY: Valid file handle and correctly sized writable output.
        if unsafe {
            GetFileType(handle) != FILE_TYPE_DISK
                || GetFileInformationByHandle(handle, &mut info) == 0
        } || info.dwFileAttributes & FORBIDDEN != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != dir
            || (!dir && info.nNumberOfLinks != 1)
        {
            return Err(DENIED);
        }
        Ok(())
    }

    pub(super) fn identity(file: &File) -> Checked<String> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: FileIdInfo writes exactly FILE_ID_INFO into the supplied buffer.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } == 0
        {
            return Err(UNAVAILABLE);
        }
        Ok(format!(
            "{:016x}:{:032x}",
            info.VolumeSerialNumber,
            u128::from_le_bytes(info.FileId.Identifier)
        ))
    }

    pub(super) fn changed(file: &File) -> Checked<std::time::SystemTime> {
        // Between the epochs of Windows and Unix, in units of 100 ns.
        const EPOCH: i64 = 116_444_736_000_000_000;
        let mut info = FILE_BASIC_INFO::default();
        // SAFETY: the handle remains open and the output matches FileBasicInfo.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&raw mut info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        } == 0
        {
            return Err(UNAVAILABLE);
        }
        // File systems that do not keep this time report zero.
        let since = u64::try_from(info.ChangeTime - EPOCH).map_err(|_| UNAVAILABLE)?;
        Ok(std::time::UNIX_EPOCH
            + std::time::Duration::new(since / 10_000_000, (since % 10_000_000) as u32 * 100))
    }

    pub(super) fn verify_attached(file: &File) -> Checked<()> {
        let mut info = FILE_STANDARD_INFO::default();
        // SAFETY: the handle remains open and the output matches FileStandardInfo.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileStandardInfo,
                (&raw mut info).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        } == 0
            || info.DeletePending
            || info.NumberOfLinks != 1
        {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    pub(super) fn verify(file: &File, path: &Path, dir: bool) -> Checked<()> {
        inspect(file, dir)?;
        // Most paths fit on the stack. A long path still gets the full
        // buffer and a fresh length check in case the handle moved.
        let read_path = |buf: &mut [u16]| {
            // SAFETY: count is the number of writable UTF-16 units.
            unsafe {
                GetFinalPathNameByHandleW(
                    file.as_raw_handle(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    0,
                ) as usize
            }
        };
        let mut inline = [0u16; 512];
        let mut n = read_path(&mut inline);
        let mut long;
        let buf: &[u16] = if n >= inline.len() {
            long = vec![0u16; 32768];
            n = read_path(&mut long);
            &long
        } else {
            &inline
        };
        if n == 0 || n >= buf.len() {
            return Err(DENIED);
        }
        let actual = String::from_utf16(&buf[..n]).map_err(|_| DENIED)?;
        let expected = path.to_str().ok_or(DENIED)?;
        // Reject 8.3 aliases as well as unexpected moves after opening.
        if Path::new(actual.strip_prefix(r"\\?\").ok_or(DENIED)?)
            != Path::new(expected.strip_prefix(r"\\?\").unwrap_or(expected))
        {
            return Err(DENIED);
        }
        Ok(())
    }

    // Enumerate the checked handle, never a second path lookup through a replaceable junction.
    pub(super) fn entries(dir: &File, require_complete: bool) -> Checked<Vec<(String, bool)>> {
        Ok(sized_entries(dir, require_complete)?
            .into_iter()
            .map(|(n, d, _)| (n, d))
            .collect())
    }
    // Reparse points and cloud placeholders still fail the listing here, so
    // a folder holding one cannot prove a name absent.
    pub(super) fn names(dir: &File) -> Checked<Vec<String>> {
        Ok(entries(dir, true)?.into_iter().map(|(n, _)| n).collect())
    }
    pub(super) fn bounded_entries(
        dir: &File,
        require_complete: bool,
        limit: usize,
    ) -> Checked<Vec<(String, bool)>> {
        let list = entries(dir, require_complete)?;
        if list.len() > limit {
            return Err("limited");
        }
        Ok(list)
    }
    pub(super) fn sized_entries(
        dir: &File,
        require_complete: bool,
    ) -> Checked<Vec<(String, bool, u64)>> {
        let mut entries = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            // SAFETY: the output buffer lives for the call. Record offsets and lengths are checked below.
            if unsafe {
                GetFileInformationByHandleEx(
                    dir.as_raw_handle(),
                    FileFullDirectoryInfo,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                )
            } == 0
            {
                // SAFETY: read the calling thread's last error immediately on failure.
                if unsafe { GetLastError() } == ERROR_NO_MORE_FILES {
                    return Ok(entries);
                }
                return Err(UNAVAILABLE);
            }
            let mut data = buf.as_slice();
            loop {
                if data.len() < size_of::<FILE_FULL_DIR_INFO>() {
                    return Err(UNAVAILABLE);
                }
                // SAFETY: a full fixed header fits and contains only integers; names are variable length.
                let info = unsafe { data.as_ptr().cast::<FILE_FULL_DIR_INFO>().read_unaligned() };
                let start = offset_of!(FILE_FULL_DIR_INFO, FileName);
                let bytes = data
                    .get(start..start + info.FileNameLength as usize)
                    .ok_or(UNAVAILABLE)?;
                let wide: Vec<_> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect();
                let decoded = String::from_utf16(&wide);
                if require_complete && (info.FileAttributes & FORBIDDEN != 0 || decoded.is_err()) {
                    return Err(UNAVAILABLE);
                }
                if info.FileAttributes & FORBIDDEN == 0
                    && let Ok(name) = decoded
                    && name != "."
                    && name != ".."
                {
                    entries.push((
                        name,
                        info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                        info.EndOfFile.max(0) as u64,
                    ));
                }
                if info.NextEntryOffset == 0 {
                    break;
                }
                data = data
                    .get(info.NextEntryOffset as usize..)
                    .ok_or(UNAVAILABLE)?;
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::os::macos::fs::MetadataExt as DarwinMetadata;
    use std::{
        ffi::{CStr, CString},
        os::{
            fd::{AsRawFd, FromRawFd, IntoRawFd},
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
        path::Components,
    };

    pub(super) fn local_entry(dir: &File, name: &str) -> Option<u64> {
        let name = CString::new(name).ok()?;
        // SAFETY: descriptor and component outlive the call, stat is writable.
        let mut entry: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                &mut entry,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
            || entry.st_mode & libc::S_IFMT != libc::S_IFREG
            || entry.st_nlink != 1
            || entry.st_flags & SF_DATALESS != 0
            || entry.st_dev as u64 != dir.metadata().ok()?.dev()
        {
            return None;
        }
        Some(entry.st_ino)
    }

    // Darwin sys/stat.h, synthetic bit used by File Provider placeholders.
    const SF_DATALESS: u32 = 0x4000_0000;

    pub(super) fn volume(parts: &mut Components<'_>) -> Checked<(PathBuf, File)> {
        if parts.next() != Some(Component::RootDir) {
            return Err(DENIED);
        }
        Ok(("/".into(), File::open("/").map_err(|_| UNAVAILABLE)?))
    }

    pub(super) fn child(dir: &File, name: &OsStr, directory: bool) -> Checked<File> {
        let name = CString::new(name.as_bytes()).map_err(|_| DENIED)?;
        let fd = dir.as_raw_fd();
        // SAFETY: fstatat writes a stat to the supplied buffer. Reject special files and
        // offline placeholders before asking for data access, then check the opened fd too.
        let mut before: libc::stat = unsafe { std::mem::zeroed() };
        let kind = if directory {
            libc::S_IFDIR
        } else {
            libc::S_IFREG
        };
        if unsafe { libc::fstatat(fd, name.as_ptr(), &mut before, libc::AT_SYMLINK_NOFOLLOW) } != 0
            || before.st_flags & SF_DATALESS != 0
            || before.st_mode & libc::S_IFMT != kind
        {
            return Err(DENIED);
        }
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if directory { libc::O_DIRECTORY } else { 0 };
        // SAFETY: name is one component relative to the live directory descriptor.
        let opened = unsafe { libc::openat(fd, name.as_ptr(), flags) };
        if opened < 0 {
            return Err(UNAVAILABLE);
        }
        // SAFETY: openat returned a fresh, owned descriptor.
        let file = unsafe { File::from_raw_fd(opened) };
        let md = file.metadata().map_err(|_| UNAVAILABLE)?;
        // SAFETY: fstatfs fills a statfs for the live file descriptor.
        let mut mount: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(opened, &mut mount) } != 0 {
            return Err(DENIED);
        }
        if mount.f_flags & libc::MNT_LOCAL as u32 == 0 {
            return Err(NETWORK);
        }
        if md.dev() != before.st_dev as u64
            || md.ino() != before.st_ino
            || md.st_flags() & SF_DATALESS != 0
            || (directory && !md.is_dir())
            || (!directory && (!md.is_file() || md.nlink() != 1))
        {
            return Err(DENIED);
        }
        Ok(file)
    }

    pub(super) fn identity(file: &File) -> Checked<String> {
        let md = file.metadata().map_err(|_| UNAVAILABLE)?;
        Ok(format!("{}:{}", md.dev(), md.ino()))
    }

    pub(super) fn verify(file: &File, path: &Path, _dir: bool) -> Checked<()> {
        let mut buf = [0u8; libc::PATH_MAX as usize];
        // SAFETY: F_GETPATH expects a writable PATH_MAX-byte output buffer.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } < 0 {
            return Err(DENIED);
        }
        let actual = CStr::from_bytes_until_nul(&buf)
            .map_err(|_| DENIED)?
            .to_str()
            .map_err(|_| DENIED)?;
        if !actual.nfc().eq(path.to_str().ok_or(DENIED)?.nfc()) {
            return Err(DENIED);
        }
        Ok(())
    }

    pub(super) fn entries(dir: &File, require_complete: bool) -> Checked<Vec<(String, bool)>> {
        bounded_entries(dir, require_complete, usize::MAX)
    }

    // The cursor owns the duplicated descriptor even if its scan is cancelled.
    pub(super) struct Listing(*mut libc::DIR);
    // SAFETY: the stream has exactly one owner, reads require &mut self and
    // no pointer to a directory entry is retained across calls.
    unsafe impl Send for Listing {}
    impl Drop for Listing {
        fn drop(&mut self) {
            // SAFETY: fdopendir succeeded and this is the sole owner.
            unsafe {
                libc::closedir(self.0);
            }
        }
    }

    impl Listing {
        pub(super) fn new(dir: &File) -> Checked<Self> {
            let fd = dir.try_clone().map_err(|_| UNAVAILABLE)?.into_raw_fd();
            // SAFETY: fdopendir takes ownership only on success.
            let stream = unsafe { libc::fdopendir(fd) };
            if stream.is_null() {
                unsafe { libc::close(fd) };
                return Err(UNAVAILABLE);
            }
            Ok(Self(stream))
        }
        /// The next entry other than "." and "..", of any type. The name is
        /// None when it is not text.
        fn entry(&mut self) -> Checked<Option<(Option<String>, u8)>> {
            // SAFETY: exclusive access to the stream. Copy d_name before
            // the next readdir, including on the interrupted-scan path.
            unsafe {
                loop {
                    *libc::__error() = 0;
                    let entry = libc::readdir(self.0);
                    if entry.is_null() {
                        return if *libc::__error() == 0 {
                            Ok(None)
                        } else {
                            Err(UNAVAILABLE)
                        };
                    }
                    let kind = (*entry).d_type;
                    let decoded = CStr::from_ptr((*entry).d_name.as_ptr()).to_str();
                    if matches!(decoded, Ok("." | "..")) {
                        continue;
                    }
                    return Ok(Some((decoded.ok().map(str::to_owned), kind)));
                }
            }
        }
        /// Folders and regular files only. A strict listing fails on any other
        /// entry or on a name that is not text; otherwise those are skipped.
        pub(super) fn next(&mut self, strict: bool) -> Checked<Option<(String, bool)>> {
            while let Some((name, kind)) = self.entry()? {
                match name {
                    Some(name) if matches!(kind, libc::DT_DIR | libc::DT_REG) => {
                        return Ok(Some((name, kind == libc::DT_DIR)));
                    }
                    _ if strict => return Err(UNAVAILABLE),
                    _ => {}
                }
            }
            Ok(None)
        }
    }

    /// Every name in the folder, including links and special files, so that
    /// an entry beside a name never prevents proving it absent. A name that
    /// is not text cannot be compared, so it fails the listing.
    pub(super) fn names(dir: &File) -> Checked<Vec<String>> {
        let mut list = Listing::new(dir)?;
        let mut names = Vec::new();
        while let Some((name, _)) = list.entry()? {
            names.push(name.ok_or(UNAVAILABLE)?);
        }
        Ok(names)
    }

    pub(super) fn bounded_entries(
        dir: &File,
        require_complete: bool,
        limit: usize,
    ) -> Checked<Vec<(String, bool)>> {
        let mut list = Listing::new(dir)?;
        let mut entries = Vec::new();
        while let Some(entry) = list.next(require_complete)? {
            if entries.len() >= limit {
                return Err("limited");
            }
            entries.push(entry)
        }
        Ok(entries)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::*;
    pub(super) fn volume(_: &mut std::path::Components<'_>) -> Checked<(PathBuf, File)> {
        Err("unsupported_platform")
    }
    pub(super) fn child(_: &File, _: &OsStr, _: bool) -> Checked<File> {
        Err(DENIED)
    }
    pub(super) fn identity(_: &File) -> Checked<String> {
        Err(DENIED)
    }
    pub(super) fn verify(_: &File, _: &Path, _: bool) -> Checked<()> {
        Err(DENIED)
    }
    pub(super) fn entries(_: &File, _: bool) -> Checked<Vec<(String, bool)>> {
        Err(DENIED)
    }
    pub(super) fn names(_: &File) -> Checked<Vec<String>> {
        Err(DENIED)
    }
}

// Local to one inventory page. Reuse only the pinned parent, never a file
// handle or a permission decision. Every open still verifies the final path.
#[derive(Default)]
pub(crate) struct PageDirectory(Option<(PathBuf, File, String)>);
impl PageDirectory {
    pub(crate) fn open(&mut self, scope: &Scope, path: &Path) -> Checked<Opened> {
        self.open_sample(scope, path, None)
    }
    pub(crate) fn open_sample(
        &mut self,
        scope: &Scope,
        path: &Path,
        _hash_limit: Option<u64>,
    ) -> Checked<Opened> {
        if !other(path) {
            return Err(DENIED);
        }
        let relative = scope.approved(path)?;
        let parent = path.parent().ok_or(DENIED)?;
        if self.0.as_ref().is_none_or(|(p, _, _)| p != parent) {
            let dir = descend(scope.directory()?, relative.parent().ok_or(DENIED)?)?;
            platform::verify(&dir, parent, true)?;
            let id = platform::identity(&dir)?;
            self.0 = Some((parent.to_owned(), dir, id));
        }
        let (_, dir, _) = self.0.as_ref().ok_or(DENIED)?;
        // Metadata-only rows never claim content verification. Reopen through
        // the pinned parent with data access whenever a digest is possible.
        #[cfg(windows)]
        if let Some(limit) = _hash_limit {
            let file = platform::attributes(dir, relative.file_name().ok_or(DENIED)?)?;
            let opened = Scope::checked_file(path, relative, file)?;
            if opened.size > limit {
                platform::verify_attached(&opened.file)?;
                return Ok(opened);
            }
        }
        scope.open_child(path, relative, dir)
    }
    pub(crate) fn identity(&self) -> Checked<String> {
        let (parent, dir, id) = self.0.as_ref().ok_or(DENIED)?;
        platform::verify(dir, parent, true)?;
        Ok(id.clone())
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(windows)]
    #[test]
    fn pinned_sample_defends_against_growth_replacement_and_links() {
        let tmp = workspace();
        let scope = Scope::new(tmp.path(), &[]).unwrap();
        let path = tmp.path().join("note.bin");
        fs::write(&path, []).unwrap();
        let empty = scope.open_other(&path).unwrap();
        empty.confirm_sample(&path).unwrap();
        fs::write(&path, b"abc").unwrap();
        assert!(empty.confirm_sample(&path).is_err());
        let data = scope.open_other(&path).unwrap();
        data.confirm_sample(&path).unwrap();
        fs::rename(&path, tmp.path().join("previous.bin")).unwrap();
        fs::write(&path, b"abc").unwrap();
        assert!(data.confirm_sample(&path).is_err());
        let latest = scope.open_other(&path).unwrap();
        fs::hard_link(&path, tmp.path().join("linked.bin")).unwrap();
        assert!(latest.confirm_sample(&path).is_err());
    }

    #[test]
    fn page_directory_checks_each_file_and_folder_identity() {
        let tmp = workspace();
        let root = tmp.path();
        let dir = root.join("book");
        let p = dir.join("a.wav");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&p, b"data").unwrap();
        let scope = Scope::new(root, &["hidden".into()]).unwrap();
        let mut batch = PageDirectory::default();
        let first = batch.open(&scope, &p).unwrap();
        assert_eq!(first.size, 4);
        assert!(batch.open(&scope, &root.join("hidden/a.wav")).is_err());
        assert!(batch.open(&scope, &dir.join("doc.tscn")).is_err());
        drop(first);
        if fs::rename(&dir, root.join("old")).is_ok() {
            fs::create_dir(&dir).unwrap();
            fs::write(&p, b"changed").unwrap();
            assert!(batch.open(&scope, &p).is_err());
        }
    }
    fn workspace() -> tempfile::TempDir {
        // Temporary paths may contain aliases or different casing on hosted runners.
        let base = std::env::temp_dir().canonicalize().unwrap();
        #[cfg(windows)]
        let base = PathBuf::from(base.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
        tempfile::tempdir_in(base).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn final_path_check_handles_long_paths_and_detects_rename() {
        let tmp = workspace();
        let root = tmp.path();
        let mut nested = root.to_owned();
        for _ in 0..6 {
            nested.push("folder".repeat(16));
        }
        fs::create_dir_all(&nested).unwrap();
        let p = nested.join("long.wav");
        fs::write(&p, b"abc").unwrap();
        let scope = Scope::new(root, &[]).unwrap();
        let opened = scope.open_other(&p).unwrap();
        assert_eq!(opened.size, 3);
        fs::rename(&p, nested.join("moved.wav")).unwrap();
        assert!(platform::verify(&opened.file, &p, false).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn locked_files_are_queued_without_reading() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = workspace();
        let path = tmp.path().join("locked.docx");
        fs::write(&path, b"file").unwrap();
        let lock = File::options()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let scope = Scope::new(tmp.path(), &[]).unwrap();
        assert!(matches!(scope.open(&path), Err("locked")));
        assert_eq!(scope.files().unwrap(), std::slice::from_ref(&path));
        drop(lock);
        assert!(scope.open(&path).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn offline_files_and_network_roots_are_rejected() {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_OFFLINE;
        assert_eq!(
            Scope::new(Path::new(r"\\example.invalid\share"), &[]).err(),
            Some(NETWORK)
        );
        assert_eq!(
            Scope::new(Path::new(r"\\?\UNC\example.invalid\share"), &[]).err(),
            Some(NETWORK)
        );

        let tmp = workspace();
        let path = tmp.path().join("placeholder.docx");
        File::options()
            .write(true)
            .create_new(true)
            .attributes(FILE_ATTRIBUTE_OFFLINE)
            .open(&path)
            .unwrap();
        assert_ne!(
            path.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_OFFLINE,
            0
        );
        let scope = Scope::new(tmp.path(), &[]).unwrap();
        assert!(scope.open(&path).is_err());
        assert!(scope.files().unwrap().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn recheck_placeholder_state_between_listing_and_open() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_OFFLINE, SetFileAttributesW,
        };

        // No cloud provider or network. Simulate a local file becoming
        // unavailable after the watcher has already enumerated its name.
        let tmp = workspace();
        let path = tmp.path().join("local.docx");
        std::fs::write(&path, b"synthetic").unwrap();
        let scope = Scope::new(tmp.path(), &[]).unwrap();
        let listed = scope.files().unwrap();
        assert_eq!(listed.len(), 1);
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let set = |attr| {
            // SAFETY: NUL-terminated name in this test's temporary directory.
            assert_ne!(unsafe { SetFileAttributesW(wide.as_ptr(), attr) }, 0);
        };
        assert!(scope.open(&listed[0]).is_ok());
        set(FILE_ATTRIBUTE_OFFLINE);
        assert!(scope.open(&listed[0]).is_err());
        assert!(scope.files().unwrap().is_empty());
        set(FILE_ATTRIBUTE_NORMAL);
        assert_eq!(scope.files().unwrap(), listed);
        assert!(scope.open(&listed[0]).is_ok());
    }

    #[test]
    fn automatic_candidates_use_final_extension_and_exclude_backups() {
        for extension in [
            "PSD", "kra", "hwpx", "docx", "xlsx", "pptx", "tscn", "ai", "clip", "dwg", "blend",
            "prproj", "rpp",
        ] {
            assert!(eligible(Path::new(&format!("작품.1.{extension}"))));
        }
        for name in [
            "a.jpg",
            "b.blend1",
            "cover.psd.bak",
            "audio.rpp-bak",
            "~$draft.docx",
            "x.tmp.docx",
            ".~lock.file.docx",
            "._sample.docx",
            ".work.kra-autosave.kra",
            ".krita-125-document_0-autosave.kra",
            "Adobe Premiere Pro Auto-Save/sub/project.prproj",
            "ADOBE PREMIERE PRO AUTO-SAVE/project.prproj",
        ] {
            assert!(!eligible(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn enumeration_and_reopen_share_the_same_boundary() {
        let tmp = workspace();
        let root = tmp.path();
        for folder in ["inner", "private", "private2"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        let allowed = root.join("private2/문서.DOCX");
        fs::write(&allowed, b"ok").unwrap();
        let excluded = [
            "private/a.docx",
            "inner/skip.docx",
            "~$temp.docx",
            "other.psd.bak",
        ];
        for name in excluded {
            fs::write(root.join(name), b"skip").unwrap();
        }
        let scope = Scope::new(root, &["PRIVATE".into(), "inner/skip.docx".into()]).unwrap();
        assert_eq!(scope.files().unwrap(), std::slice::from_ref(&allowed));
        for name in excluded {
            assert!(scope.open(&root.join(name)).is_err());
        }
        assert!(
            scope
                .open(&root.join("inner/../private2/문서.DOCX"))
                .is_err()
        );
        assert!(scope.open(&root.join("inner")).is_err());
        assert!(Scope::new(root, &["../outside".into()]).is_err());
        assert!(Scope::new(root, std::slice::from_ref(&allowed)).is_err());
        let first = scope.open(&allowed).unwrap();
        assert_eq!(
            first.relative,
            scope
                .open(&root.join("private2").join("문서.DOCX"))
                .unwrap()
                .relative
        );
        assert!(first.unchanged(&scope.open(&allowed).unwrap()));
        fs::write(&allowed, b"new contents").unwrap();
        assert!(!first.unchanged(&scope.open(&allowed).unwrap()));
        fs::rename(&allowed, root.join("moved.docx")).unwrap();
        assert_eq!(
            first.identity,
            scope.open(&root.join("moved.docx")).unwrap().identity
        );
        fs::write(&allowed, b"ok").unwrap();
        assert_ne!(first.identity, scope.open(&allowed).unwrap().identity);
    }

    #[test]
    fn directory_replacement_invalidates_the_grant() {
        let tmp = workspace();
        let root = tmp.path().join("chosen");
        fs::create_dir(&root).unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        fs::rename(&root, tmp.path().join("old")).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("x.docx"), b"outside").unwrap();
        let replacement = Scope::new(&root, &[]).unwrap();
        assert_ne!(
            scope.root_identity().unwrap(),
            replacement.root_identity().unwrap()
        );
        assert!(scope.files().is_err());
        assert!(scope.open(&root.join("x.docx")).is_err());
    }

    #[test]
    fn links_cannot_import_external_content() {
        let tmp = workspace();
        let root = tmp.path().join("chosen");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("x.docx"), b"outside").unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        fs::hard_link(outside.join("x.docx"), root.join("alias.docx")).unwrap();
        assert!(scope.open(&root.join("alias.docx")).is_err());
        fs::remove_dir(root.join("nested")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("nested")).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J", "nested", r"..\outside"])
                .current_dir(&root)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(Scope::new(&root.join("nested"), &[]).is_err());
        assert!(scope.open(&root.join("nested/x.docx")).is_err());
        assert!(scope.files().unwrap().is_empty());
    }

    #[test]
    fn unopenable_documents_are_file_gaps_and_deleted_ones_are_not() {
        let tmp = workspace();
        let root = tmp.path().join("chosen");
        fs::create_dir(&root).unwrap();
        fs::write(tmp.path().join("outside.docx"), b"outside").unwrap();
        fs::hard_link(tmp.path().join("outside.docx"), root.join("alias.docx")).unwrap();
        // Short names fit the first directory read, so the listing still
        // returns them after they are deleted below.
        for i in 0..8 {
            fs::write(root.join(format!("{i}.tscn")), b"x").unwrap();
        }
        let scope = Scope::new(&root, &[]).unwrap();
        let mut page = InventoryPage::start(&scope);
        let mut opened = vec![];
        while page.more() {
            page.step(&scope, |p, _| {
                if opened.is_empty() {
                    for i in 0..8 {
                        let other = root.join(format!("{i}.tscn"));
                        if other != p {
                            let _ = fs::remove_file(other);
                        }
                    }
                }
                opened.push(p);
            })
            .unwrap();
        }
        assert!(!page.incomplete);
        assert_eq!(opened.len(), 1, "{opened:?}");
        // Only the hard link is a gap. Deleted documents are not counted.
        assert_eq!(page.unreadable, [root.join("alias.docx")]);
        assert_eq!(page.counts.candidates, 2);
    }

    // Windows may refuse to move a folder while a handle to it is open.
    #[cfg(target_os = "macos")]
    #[test]
    fn settling_a_folder_lists_it_again_only_after_failed_opens() {
        let tmp = workspace();
        let root = tmp.path().join("chosen");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(tmp.path().join("outside.docx"), b"outside").unwrap();
        fs::hard_link(tmp.path().join("outside.docx"), sub.join("alias.docx")).unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        // The listing of `sub` ended with the given failed opens.
        let ended = |suspects: &[&str]| {
            let mut page = InventoryPage::start(&scope);
            let dir = descend(scope.directory().unwrap(), Path::new("sub")).unwrap();
            let list = Listing::new(&dir).unwrap();
            page.current = Some((sub.clone(), dir, list));
            for name in suspects {
                page.suspects.push(sub.join(name));
                page.counts.candidates += 1;
            }
            page
        };
        // A listed name is a gap in one file. A name that is gone is not.
        let mut page = ended(&["alias.docx", "deleted.docx"]);
        page.settle(&scope);
        assert!(!page.incomplete && page.current.is_none());
        assert_eq!(page.unreadable, [sub.join("alias.docx")]);
        assert_eq!(page.counts.candidates, 1);
        let mut clean = ended(&[]);
        let mut failed = ended(&["alias.docx"]);
        // Move the folder away. Only a folder with failed opens is listed
        // again, so only that one notices the move.
        let moved = tmp.path().join("moved");
        fs::rename(&sub, &moved).unwrap();
        clean.settle(&scope);
        assert!(!clean.incomplete && clean.current.is_none());
        failed.settle(&scope);
        // The move is a gap in the folder, not in its files.
        assert!(failed.incomplete && failed.current.is_none());
        assert!(failed.unreadable.is_empty() && failed.suspects.is_empty());
    }

    // Windows may refuse to move a folder while its listing handle is open.
    #[cfg(target_os = "macos")]
    #[test]
    fn moved_or_replaced_folders_are_folder_gaps_not_unreadable_files() {
        // A subfolder moved away while it is listed.
        let tmp = workspace();
        let root = tmp.path().join("chosen");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(tmp.path().join("outside.docx"), b"outside").unwrap();
        fs::hard_link(tmp.path().join("outside.docx"), sub.join("alias.docx")).unwrap();
        for i in 0..8 {
            fs::write(sub.join(format!("{i}.tscn")), b"x").unwrap();
        }
        let scope = Scope::new(&root, &[]).unwrap();
        let mut page = InventoryPage::start(&scope);
        let mut moved = false;
        while page.more() {
            page.step(&scope, |_, _| {
                if !moved {
                    fs::rename(&sub, tmp.path().join("moved")).unwrap();
                    moved = true;
                }
            })
            .unwrap();
        }
        assert!(moved);
        assert!(page.incomplete);
        assert!(page.unreadable.is_empty(), "{:?}", page.unreadable);

        // The selected folder replaced while it is listed.
        let root = tmp.path().join("replaced");
        fs::create_dir(&root).unwrap();
        fs::hard_link(tmp.path().join("outside.docx"), root.join("alias.docx")).unwrap();
        for i in 0..8 {
            fs::write(root.join(format!("{i}.tscn")), b"x").unwrap();
        }
        let scope = Scope::new(&root, &[]).unwrap();
        let mut page = InventoryPage::start(&scope);
        let mut replaced = false;
        let mut failed = None;
        while page.more() {
            let step = page.step(&scope, |_, _| {
                if !replaced {
                    fs::rename(&root, tmp.path().join("old")).unwrap();
                    fs::create_dir(&root).unwrap();
                    replaced = true;
                }
            });
            if let Err(e) = step {
                failed = Some(e);
                break;
            }
        }
        assert!(replaced);
        assert!(page.incomplete || failed == Some(DENIED), "{failed:?}");
        assert!(page.unreadable.is_empty(), "{:?}", page.unreadable);
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod directory_tests {
    use super::Scope;
    use std::fs;

    #[test]
    fn folder_inventory_is_never_partially_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let from = root.join("before");
        let to = root.join("after");
        fs::create_dir(&to).unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        for i in 0..256 {
            fs::write(to.join(format!("{i}.tscn")), []).unwrap();
        }
        assert_eq!(scope.moved_children(&from, &to).unwrap().len(), 256);
        fs::write(to.join("extra.tscn"), []).unwrap();
        assert_eq!(scope.inventory_under(&from, &to, 256), Err("limited"));
        assert_eq!(scope.moved_children(&from, &to).unwrap().len(), 257);
        for i in 0..800 {
            fs::write(to.join(format!("{i}.other")), []).unwrap();
        }
        fs::remove_file(to.join("extra.tscn")).unwrap();
        assert_eq!(scope.inventory_under(&from, &to, 256), Err("limited"));
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;
    #[test]
    fn browsing_and_survey_obey_scope_without_reading_contents() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("hidden")).unwrap();
        std::fs::create_dir(root.join("draft")).unwrap();
        for file in [
            "hidden/private.docx",
            "draft/bad.DOCX",
            "notes.swift",
            "~$lock.docx",
            "excluded.psd",
        ] {
            std::fs::write(root.join(file), b"not a document").unwrap();
        }
        #[cfg(target_os = "macos")]
        std::os::unix::fs::symlink(root.join("hidden"), root.join("link")).unwrap();
        let scope = Scope::new(&root, &["hidden".into(), "excluded.psd".into()]).unwrap();
        let names = scope.children(Path::new(""), 0).unwrap().to_string();
        assert!(!names.contains("hidden") && !names.contains("excluded"));
        for bad in ["..", "hidden", "link", "draft/.."] {
            assert!(scope.children(Path::new(bad), 0).is_err());
        }
        let n = scope.survey(|_| false).unwrap();
        assert_eq!(
            (
                n.checked,
                n.excluded,
                n.unsupported,
                n.candidates,
                n.excluded_folders
            ),
            (4, 2, 1, 1, 1)
        );
        assert!(scope.survey(|_| true).is_err());
    }
}

#[cfg(all(test, windows))]
mod folder_absence_tests {
    use super::{InventoryPage, Scope};
    use std::{collections::BTreeSet, fs, os::windows::fs::symlink_dir, path::Path};

    #[test]
    fn a_case_rename_is_not_a_deletion_or_permission_to_follow_aliases() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let scope = Scope::new(&root, &["Private".into(), "한".into()]).unwrap();
        let parent = scope.root_identity().unwrap();
        let old = root.join("Build");
        let new = root.join("build");
        let unrelated = root.join("other");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&unrelated).unwrap();
        fs::rename(&old, &new).unwrap();
        assert_eq!(scope.confirmed_absent(&old, &parent), Ok(false));
        assert_eq!(scope.moved_away(&old, &parent, &new, true), Ok(true));
        assert_ne!(scope.moved_away(&old, &parent, &unrelated, true), Ok(true));
        assert_ne!(
            scope.moved_away(&old, "another parent", &new, true),
            Ok(true)
        );
        assert_ne!(scope.moved_away(&new, &parent, &unrelated, true), Ok(true));
        for blocked in ["LONGNA~1", "private", "한"] {
            assert_ne!(
                scope.moved_away(&root.join(blocked), &parent, &new, true),
                Ok(true)
            );
        }
    }

    #[test]
    fn only_a_complete_listing_proves_that_a_folder_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("file"), []).unwrap();
        let scope = Scope::new(&root, &["private".into()]).unwrap();
        let gone = |name: &str| scope.folder_absent(&root.join(name));
        assert_eq!(gone("a/b"), Ok(false));
        assert_eq!(gone("A/B"), Ok(false));
        assert_eq!(gone("x"), Ok(true));
        assert_eq!(gone("a/x"), Ok(true));
        assert_eq!(gone("x/b/c"), Ok(true));
        // Another kind of entry holds the name, or the name may be an alias.
        assert_eq!(gone("file"), Ok(false));
        assert_eq!(gone("LONGNA~1/b"), Ok(false));
        assert_eq!(gone("~x/b"), Ok(true));
        assert!(gone("private/x").is_err());
        // A link beside the name leaves the listing incomplete. Creating one
        // needs a privilege some systems do not grant.
        if symlink_dir(base.join("elsewhere"), root.join("a/link")).is_ok() {
            assert!(gone("a/x").is_err());
            assert_ne!(gone("a/link/x"), Ok(true));
        }
        fs::rename(&root, base.join("old")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(gone("x").is_err());
    }

    #[test]
    fn an_arrived_folder_that_left_again_is_not_a_gap() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::write(root.join("file"), []).unwrap();
        let scope = Scope::new(&root, &[]).unwrap();
        let scan = |folder: &Path| {
            let mut page = InventoryPage::subtrees(&scope, BTreeSet::from([folder.to_owned()]));
            while page.more() {
                page.step(&scope, |_, _| ()).unwrap();
            }
            page.incomplete
        };
        assert!(!scan(&root.join("left")));
        assert!(!scan(&root.join("left/inner")));
        assert!(scan(&root.join("file")));
    }
}
