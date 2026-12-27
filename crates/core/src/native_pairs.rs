//! File-level FSEvents supply an inode and a global event ID. Only accept
//! consecutive rename endpoints. Never infer a pair from delivery time.
use super::*;
use unicode_normalization::UnicodeNormalization;

// FSEvents can spell an APFS name in decomposed form. Compare only
// canonical equivalents, never case-fold and never change a stored path.
pub(super) fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.to_str(), b.to_str()), (Some(x), Some(y)) if x.nfc().eq(y.nfc()))
}

pub(super) fn known<T>(paths: &BTreeMap<PathBuf, T>, event: &Path) -> Option<PathBuf> {
    if paths.contains_key(event) {
        return Some(event.to_owned());
    }
    if event.to_str()?.is_ascii() {
        return None;
    }
    let mut matches = paths.keys().filter(|p| same(p, event));
    let path = matches.next()?;
    matches.next().is_none().then(|| path.clone())
}
use crate::scope::Opened;
use std::{
    collections::VecDeque,
    ffi::{CStr, CString, c_char, c_void},
    os::unix::fs::MetadataExt,
    sync::Mutex,
};

unsafe extern "C" {
    fn hhh_start(
        root: *const c_char,
        owner: *const c_void,
        receive: unsafe extern "C" fn(*const c_void, *const c_char, u64, u64, u32),
    ) -> *mut c_void;
    fn hhh_stop(stream: *mut c_void);
}

// Allow two reader timeouts plus scheduling delay. Never let an older
// event qualify for a newly queued job because a previous reader was slow.
// The 4096-entry cap, competing endpoints and gap invalidation still apply.
const RETENTION: Duration = Duration::from_secs(90);
fn near_queue(queued: Instant, event: Instant) -> bool {
    queued.max(event).duration_since(queued.min(event)) < Duration::from_secs(8)
}

struct Entry {
    at: Instant,
    path: PathBuf,
    temp: bool,
    inode: u64,
    seq: u64,
    flags: u32,
}
struct Sink {
    scope: Scope,
    lost: Arc<AtomicBool>,
    events: Mutex<VecDeque<Entry>>,
    directories: Mutex<(Option<Entry>, Vec<Directory>)>,
}
pub(super) struct Pairs {
    sink: Box<Sink>,
    stream: *mut c_void,
}
// SAFETY: the opaque stream is operated by its own serial dispatch queue.
// Moving this owner never moves its boxed callback context.
unsafe impl Send for Pairs {}

pub(super) struct Directory {
    pub from: PathBuf,
    pub to: PathBuf,
    pub inode: u64,
    pub at: Instant,
}
const DIRECTORY: u32 = 0x20000;
const RENAME: u32 = 0x800;
const REMOVED: u32 = 0x200;

unsafe extern "C" fn receive(
    owner: *const c_void,
    path: *const c_char,
    inode: u64,
    seq: u64,
    flags: u32,
) {
    // SAFETY: the listener is invalidated and its queue drained before Sink drops.
    let sink = unsafe { &*owner.cast::<Sink>() };
    let Ok(mut events) = sink.events.lock() else {
        return;
    };
    while events.front().is_some_and(|e| e.at.elapsed() >= RETENTION) {
        events.pop_front();
    }
    if path.is_null() || inode == 0 || events.len() >= 4096 {
        events.clear();
        sink.lost.store(true, Ordering::Release);
        return;
    }
    // SAFETY: FSEvents bridge provides a NUL-terminated path for this call.
    let Ok(raw) = unsafe { CStr::from_ptr(path) }.to_str() else {
        return;
    };
    let path = Path::new(raw);
    let resolved;
    let root = sink.scope.root();
    let path = if path.starts_with(root) {
        path
    } else {
        // The selected root itself may contain composed characters.
        let mut parts = path.components();
        if !root.components().all(|c| {
            parts
                .next()
                .is_some_and(|v| same(c.as_os_str().as_ref(), v.as_os_str().as_ref()))
        }) {
            return;
        }
        resolved = root.join(parts.as_path());
        &resolved
    };
    if sink.scope.approved(path).is_err() {
        return;
    }
    if flags & DIRECTORY != 0 {
        let Ok(mut folders) = sink.directories.lock() else {
            return;
        };
        let (last, pairs) = &mut *folders;
        let previous = last.take();
        if flags & RENAME == 0 || flags & REMOVED != 0 {
            return;
        }
        if let Some(from) = previous
            && from.inode == inode
            && from.seq.checked_add(1) == Some(seq)
            && from.at.elapsed() < Duration::from_secs(1)
            && from.path != path
        {
            if pairs.len() >= 64 {
                pairs.clear();
                sink.lost.store(true, Ordering::Release);
            } else {
                pairs.push(Directory {
                    from: from.path,
                    at: from.at,
                    to: path.to_owned(),
                    inode,
                });
            }
        } else {
            *last = Some(Entry {
                at: Instant::now(),
                path: path.to_owned(),
                inode,
                seq,
                flags,
                temp: false,
            });
        }
        return;
    }
    let temp = temporary(path, None);
    if !temp
        && !eligible(path)
        && !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("blend1"))
    {
        return;
    }
    events.push_back(Entry {
        at: Instant::now(),
        path: path.to_owned(),
        temp,
        inode,
        seq,
        flags,
    });
}

// Keep the source name only in the bounded event queue. Suffix-derived
// names must correspond to the exact destination, even on case-sensitive volumes.
fn temporary(path: &Path, target: Option<&Path>) -> bool {
    if eligible(path) || crate::registry::local_format(path).is_some() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("tmp") || e.eq_ignore_ascii_case("part"))
        || name
            .strip_prefix(".cadcraft-tmp-")
            .is_some_and(|s| !s.is_empty())
    {
        return true;
    }
    let base = name
        .strip_suffix('~')
        .or_else(|| name.strip_suffix('@').filter(|n| n.ends_with(".blend")))
        .or_else(|| {
            name.strip_prefix('.')?
                .strip_suffix(".craft_tmp")?
                .rsplit_once('.')
                .map(|(n, _)| n)
        });
    base.is_some_and(|s| {
        target.is_none_or(|t| {
            t.file_name()
                .is_some_and(|n| same(Path::new(n), Path::new(s)))
        })
    })
}

// Blender moves the old generation to <name>.blend1 before installing
// its new one. Require BOTH consecutive rename pairs and the old inode
// still present as the sibling backup. There may be a displaced older backup.
fn backed_up(events: &VecDeque<Entry>, from: &Entry, to: &Entry, dev: u64, old: &str) -> bool {
    if !to.path.extension().is_some_and(|e| e == "blend") {
        return false;
    }
    if from.path != to.path.with_extension("blend@") && from.path != to.path.with_extension("tmp") {
        return false;
    }
    let backup = to.path.with_extension("blend1");
    let Some(prior) = events
        .iter()
        .rev()
        .find(|e| e.path == to.path && e.seq < from.seq)
    else {
        return false;
    };
    if prior.flags & (RENAME | REMOVED) != RENAME
        || old != format!("{}:{}", dev, prior.inode)
        || to.at.saturating_duration_since(prior.at) > Duration::from_secs(1)
        || events.iter().any(|e| {
            e.path == to.path
                && (e.seq > to.seq || (e.inode == prior.inode && e.flags & REMOVED != 0))
        })
    {
        return false;
    }
    events.iter().any(|e| {
        e.path == backup
            && e.seq < from.seq
            && prior.seq.checked_add(1) == Some(e.seq)
            && e.inode == prior.inode
            && e.flags & (RENAME | REMOVED) == RENAME
    }) && backup
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.dev() == dev && m.ino() == prior.inode && m.nlink() == 1)
}

impl Drop for Pairs {
    fn drop(&mut self) {
        // SAFETY: this is the unique owner of a successfully started stream.
        unsafe { hhh_stop(self.stream) };
    }
}
impl Pairs {
    pub(super) fn start(scope: Scope, lost: Arc<AtomicBool>) -> Option<Self> {
        let root = CString::new(scope.root().to_str()?).ok()?;
        let sink = Box::new(Sink {
            scope,
            lost,
            events: Default::default(),
            directories: Default::default(),
        });
        // SAFETY: root is copied and the boxed sink is retained until stop.
        let stream = unsafe {
            hhh_start(
                root.as_ptr(),
                &*sink as *const Sink as *const c_void,
                receive,
            )
        };
        if stream.is_null() {
            return None;
        }
        Some(Self { sink, stream })
    }
    pub(super) fn directories(&self) -> Vec<Directory> {
        self.sink
            .directories
            .lock()
            .map(|mut buffered| {
                buffered
                    .1
                    .retain(|item| item.at.elapsed() < Duration::from_secs(8));
                std::mem::take(&mut buffered.1)
            })
            .unwrap_or_default()
    }
    pub(super) fn clear(&self) {
        if let Ok(mut dirs) = self.sink.directories.lock() {
            *dirs = Default::default();
        }
        if let Ok(mut events) = self.sink.events.lock() {
            events.clear()
        }
    }
    // Reusing a .tmp filename in a burst can coalesce its departure.
    // The remaining two events can suppress a duplicate of identical bytes,
    // but cannot prove a source, relocate a file, or grant a new binding.
    pub(super) fn displaced_only(
        &self,
        queued: Instant,
        path: &Path,
        opened: &Opened,
        old: &str,
    ) -> bool {
        let Ok(md) = opened.file.metadata() else {
            return false;
        };
        let Ok(events) = self.sink.events.lock() else {
            return false;
        };
        isolated_displacement(&events, queued, path, md.dev(), md.ino(), old)
    }
    // Retire only the confirmed pair. Keeping it for the full retention
    // window would make a subsequent move back to the same path ambiguous.
    pub(super) fn retire_move(&self, from: &Path, to: &Path, opened: &Opened) {
        let Ok(md) = opened.file.metadata() else {
            return;
        };
        let Ok(mut events) = self.sink.events.lock() else {
            return;
        };
        let mut target = events.iter().filter(|e| {
            !e.temp && same(&e.path, to) && e.inode == md.ino() && e.flags & RENAME != 0
        });
        let Some(seq) = target.next().map(|e| e.seq) else {
            return;
        };
        if target.next().is_none()
            && events.iter().any(|e| {
                !e.temp
                    && same(&e.path, from)
                    && e.inode == md.ino()
                    && e.seq.checked_add(1) == Some(seq)
            })
        {
            events.retain(|e| e.seq != seq && e.seq.checked_add(1) != Some(seq));
        }
    }
    pub(super) fn source(
        &self,
        queued: Instant,
        path: &Path,
        opened: &Opened,
        old: Option<&str>,
    ) -> Option<PathBuf> {
        let md = opened.file.metadata().ok()?;
        let mut events = self.sink.events.lock().ok()?;
        events.retain(|e| e.at.elapsed() < RETENTION);
        let mut arrivals = events.iter().filter(|e| {
            !e.temp && same(&e.path, path) && e.inode == md.ino() && e.flags & RENAME != 0
        });
        let to = arrivals.next()?;
        if !near_queue(queued, to.at) || arrivals.next().is_some() {
            return None;
        }
        let from = events.iter().find(|e| {
            e.seq.checked_add(1) == Some(to.seq) && e.flags & RENAME != 0 && e.inode == md.ino()
        })?;
        if to.at.saturating_duration_since(from.at) > Duration::from_secs(1) {
            return None;
        }
        if from.temp {
            let old = old?;
            if !from
                .path
                .parent()
                .zip(path.parent())
                .is_some_and(|(a, b)| same(a, b))
                || !temporary(&from.path, Some(path))
                || old == opened.identity
            {
                return None;
            }
            if backed_up(&events, from, to, md.dev(), old) {
                return Some(path.to_owned());
            }
            // An overwrite additionally emits the displaced target immediately
            // after the pair. A prior unlink then create has no such proof.
            let displaced = events.iter().find(|e| {
                to.seq.checked_add(1) == Some(e.seq)
                    && same(&e.path, path)
                    && !e.temp
                    && e.flags & RENAME != 0
                    && old == format!("{}:{}", md.dev(), e.inode)
            })?;
            if events.iter().any(|e| {
                same(&e.path, path)
                    && e.seq < to.seq
                    && e.inode == displaced.inode
                    && e.flags & REMOVED != 0
            }) {
                return None;
            }
            if events
                .iter()
                .any(|e| !e.temp && same(&e.path, path) && e.seq > displaced.seq)
            {
                return None;
            }
            Some(path.to_owned())
        } else {
            if old.is_some()
                || same(&from.path, path)
                || crate::registry::format(&from.path) != crate::registry::format(path)
            {
                return None;
            }
            if events
                .iter()
                .any(|e| !e.temp && (same(&e.path, path) || e.path == from.path) && e.seq > to.seq)
            {
                return None;
            }
            Some(from.path.clone())
        }
    }
}

fn isolated_displacement(
    events: &VecDeque<Entry>,
    queued: Instant,
    path: &Path,
    dev: u64,
    inode: u64,
    old: &str,
) -> bool {
    let mut matches = events
        .iter()
        .filter(|e| !e.temp && same(&e.path, path) && e.at.elapsed() < RETENTION);
    let (Some(to), Some(prior), None) = (matches.next(), matches.next(), matches.next()) else {
        return false;
    };
    near_queue(queued, to.at)
        && near_queue(queued, prior.at)
        && to.inode == inode
        && to.inode != prior.inode
        && to.seq.checked_add(1) == Some(prior.seq)
        && [to, prior]
            .iter()
            .all(|e| e.flags & (RENAME | REMOVED) == RENAME)
        && old == format!("{}:{}", dev, prior.inode)
        && !events.iter().any(|e| e.inode == inode && e.seq != to.seq)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn temporary_name_compares_canonical_spellings_but_not_case() {
        let target = Some(Path::new("한A.docx"));
        assert!(temporary(Path::new("한A.docx~"), target));
        assert!(!temporary(Path::new("한a.docx~"), target));
    }
    #[test]
    fn coalesced_temporary_name_requires_a_unique_arrival_and_displacement() {
        let now = Instant::now();
        let path = Path::new("file.docx");
        let entry = |seq, inode, flags| Entry {
            seq,
            inode,
            flags,
            at: now,
            path: path.to_owned(),
            temp: false,
        };
        let mut pair = VecDeque::from([entry(101, 8, RENAME), entry(102, 7, RENAME)]);
        let matches = |e: &VecDeque<Entry>| isolated_displacement(e, now, path, 1, 8, "1:7");
        assert!(matches(&pair));
        assert!(!isolated_displacement(&pair, now, path, 1, 8, "1:9"));
        pair.push_front(entry(100, 7, REMOVED));
        assert!(!matches(&pair));
        pair.pop_front();
        pair[1].seq += 1;
        assert!(!matches(&pair));
        pair[1].seq -= 1;
        pair.push_back(entry(103, 9, RENAME));
        assert!(!matches(&pair));
        pair.pop_back();
        pair.pop_back();
        assert!(!matches(&pair));
    }
    #[test]
    fn tracked_names_never_become_cad_temporary_files() {
        assert!(!temporary(Path::new(".cadcraft-tmp-drawing.tscn"), None));
    }
    #[test]
    fn a_busy_reader_does_not_extend_the_window_for_a_new_job() {
        let event = Instant::now();
        let queued = event + Duration::from_millis(100);
        let later = event + Duration::from_secs(40);
        assert!(later.duration_since(event) < RETENTION);
        assert!(near_queue(queued, event));
        assert!(near_queue(event, queued));
        assert!(!near_queue(later, event));
        assert!(!near_queue(event, later));
        assert!(!near_queue(event + Duration::from_secs(8), event));
    }
}
