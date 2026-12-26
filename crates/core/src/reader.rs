//! Local comparison readers. Production hosts start a fresh child before
//! initializing the UI or network, with the approved handle as its stdin.
pub(crate) mod asset_refs;
pub mod details;
mod diagnostic;
use crate::{
    psd,
    registry::{ChildReader, ReaderRoute, reader_route},
};
use details::sheets::{self, Contents};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read},
    process::{Command, ExitCode, Stdio},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, &'static str>;
static HOST: OnceLock<()> = OnceLock::new();
const CAP: usize = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Basis {
    Tscn(u32),
    Scene(u32, crate::tscn::Positions),
    Xlsx(u32),
    Pptx(u32),
    Office(Contents),
    Psd(psd::Snapshot),
    Kra(crate::kra::Snapshot),
}
impl Basis {
    fn parse(format: &str, file: &File) -> Result<Self> {
        match child_reader(format).ok_or("unsupported")? {
            ChildReader::Tscn => {
                let (n, detail) = crate::tscn::tracked(file)?;
                Ok(match detail {
                    Some(d) => Self::Scene(n, d),
                    None => Self::Tscn(n),
                })
            }
            ChildReader::Xlsx | ChildReader::Pptx => {
                let (count, detail) = sheets::tracked(file, format)?;
                Ok(match detail {
                    Some(data) => Self::Office(data),
                    None if format == "xlsx" => Self::Xlsx(count),
                    None => Self::Pptx(count),
                })
            }
            ChildReader::Kra => crate::kra::read_kra(file).map(Self::Kra),
            ChildReader::Psd => {
                let mut data = psd::read_psd(file)?;
                details::track_rgb(file, &mut data);
                Ok(Self::Psd(data))
            }
        }
    }
    pub(crate) fn metrics(&self) -> Option<Value> {
        match self {
            Self::Tscn(n) | Self::Scene(n, _) => Some(json!({"nodes":n})),
            Self::Xlsx(n) => Some(json!({"worksheets":n})),
            Self::Pptx(n) => Some(json!({"slides":n})),
            Self::Office(data) => Self::total(data).metrics(),
            Self::Kra(k) => k.editor_seconds.map(|v| json!({"editor_seconds":v})),
            Self::Psd(p) => Some(json!({"layers":p.layers})),
        }
    }
    // Comparison cache uses sealed 32-byte blocks. Space padding preserves
    // JSON syntax and leaves legacy DOCX token arrays untouched.
    pub(crate) fn encode(&self) -> Result<Vec<[u8; 32]>> {
        let mut bytes = serde_json::to_vec(self).map_err(|_| "invalid")?;
        if bytes.len() > CAP {
            return Err("limited");
        }
        bytes.resize(bytes.len().next_multiple_of(32), b' ');
        Ok(bytes.as_chunks::<32>().0.to_vec())
    }
    fn decode(data: &[[u8; 32]]) -> Option<Self> {
        if data.len() > CAP / 32 {
            return None;
        }
        serde_json::from_slice(data.as_flattened()).ok()
    }
    fn total(data: &Contents) -> Self {
        match data {
            Contents::Book(_) | Contents::StyledBook(_, _) => Self::Xlsx(data.count()),
            Contents::Deck(_) => Self::Pptx(data.count()),
        }
    }

    pub(crate) fn take_layers(&mut self) -> Option<Vec<details::layers::Item>> {
        match self {
            Self::Psd(p) => p.attributes.take(),
            Self::Kra(k) => k.attributes.take(),
            _ => None,
        }
    }
    // A parser child never receives the project key. Its transient tags
    // become project-specific before they reach the sealed comparison cache.
    pub(crate) fn prepare_cache(&mut self, key: &[u8; 32], live: bool) {
        if !live {
            // Manually linked imports use only the v1 metrics.
            match self {
                Self::Scene(n, _) => *self = Self::Tscn(*n),
                Self::Office(data) => *self = Self::total(data),
                Self::Psd(p) => (p.rgb, p.tiles, p.profile) = (None, None, None),
                Self::Kra(k) => k.tiles = None,
                _ => (),
            }
            return;
        }
        use hmac::{Hmac, KeyInit, Mac};
        let mut prefix = Hmac::<sha2::Sha256>::new_from_slice(key).expect("fixed key");
        prefix.update(b"hhh:local:comparison:1");
        let protect = |value: &mut [u8; 32]| {
            let mut mac = prefix.clone();
            mac.update(value);
            *value = mac.finalize().into_bytes().into();
        };
        match self {
            Self::Scene(_, data) => data.protect(protect),
            Self::Office(data) => data.protect(protect),
            Self::Psd(p) => {
                for item in p.attributes.iter_mut().flatten() {
                    item.protect(protect);
                }
                if let Some(profile) = &mut p.profile {
                    protect(profile);
                }
                if let Some((_, _, digest)) = &mut p.rgb {
                    protect(digest);
                }
                if let Some(tiles) = &mut p.tiles {
                    tiles.protect(protect);
                }
            }
            Self::Kra(k) => {
                for item in k.attributes.iter_mut().flatten() {
                    item.protect(protect);
                }
                if let Some(tiles) = &mut k.tiles {
                    tiles.protect(protect);
                }
            }
            _ => (),
        }
    }

    #[cfg(test)]
    fn compare(&self, previous: &[[u8; 32]]) -> (Option<Value>, Option<Value>) {
        self.compare_detail(previous, &mut Default::default())
    }
    pub(crate) fn compare_detail(
        &self,
        previous: &[[u8; 32]],
        extra: &mut crate::store::detail::Extras,
    ) -> (Option<Value>, Option<Value>) {
        let Some(old) = Self::decode(previous) else {
            return (None, None);
        };
        let local = match (&old, self) {
            (Self::Scene(_, a), Self::Scene(_, b)) => {
                a.moved(b).map(|n| json!({"nodes_repositioned":n}))
            }
            (Self::Office(a), Self::Office(b)) => {
                let mut changes = std::collections::BTreeMap::new();
                sheets::compare(a, b, &mut changes).then(|| json!(changes))
            }
            (Self::Psd(a), Self::Psd(b)) => match (a.rgb, b.rgb) {
                (Some((w, h, x)), Some((width, height, y)))
                    if (w, h) == (width, height)
                        && a.profile.is_some()
                        && a.profile == b.profile =>
                {
                    let mut local = json!({"composite_changed":x!=y});
                    if let (Some(p), Some(q)) = (&a.tiles, &b.tiles)
                        && let Some(Value::Object(tiles)) = crate::raster::tile_changes(p, q)
                    {
                        extra.tiles(p, q);
                        local.as_object_mut().expect("object").extend(tiles);
                    }
                    Some(local)
                }
                _ => None,
            },
            // Regions only. The composite flag itself stays in the public changes.
            (Self::Kra(a), Self::Kra(b)) => match (&a.tiles, &b.tiles) {
                (Some(p), Some(q)) => {
                    extra.tiles(p, q);
                    crate::raster::tile_changes(p, q)
                }
                _ => None,
            },
            _ => None,
        };
        (self.public_changes(&old), local)
    }

    fn public_changes(&self, old: &Self) -> Option<Value> {
        match (old, self) {
            (Self::Office(data), _) => self.public_changes(&Self::total(data)),
            (_, Self::Office(data)) => Self::total(data).public_changes(old),
            (Self::Tscn(a) | Self::Scene(a, _), Self::Tscn(b) | Self::Scene(b, _)) => {
                Some(json!({"nodes_net_change":i64::from(*b)-i64::from(*a)}))
            }
            (Self::Xlsx(a), Self::Xlsx(b)) => {
                Some(json!({"worksheets_net_change":i64::from(*b)-i64::from(*a)}))
            }
            (Self::Pptx(a), Self::Pptx(b)) => {
                Some(json!({"slides_net_change":i64::from(*b)-i64::from(*a)}))
            }
            (Self::Psd(a), Self::Psd(b)) => {
                let mut change =
                    json!({"layers_net_change":i64::from(b.layers)-i64::from(a.layers)});
                if let Some(value) = psd::mask_changed(a, b) {
                    change["mask_changed"] = json!(value)
                }
                Some(change)
            }
            (Self::Kra(a), Self::Kra(b)) => {
                Some(json!({"composite_changed":a.composite?!=b.composite?}))
            }
            _ => None,
        }
    }
}
pub(crate) fn linked(a: &[[u8; 32]], b: &[[u8; 32]]) -> Option<Value> {
    Basis::decode(b)?.public_changes(&Basis::decode(a)?)
}

pub(crate) fn history(data: &[[u8; 32]]) -> Option<Vec<String>> {
    match Basis::decode(data)? {
        Basis::Psd(p) => Some(p.history),
        _ => None,
    }
}
fn inherited() -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsHandle;
        io::stdin().as_handle().try_clone_to_owned().map(File::from)
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        io::stdin().as_fd().try_clone_to_owned().map(File::from)
    }
}
pub fn start() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    let inspect = mode.as_deref() == Some(std::ffi::OsStr::new("--hhh-inspect"));
    let scene = mode.as_deref() == Some(std::ffi::OsStr::new("--hhh-scene"));
    let local = mode.as_deref() == Some(std::ffi::OsStr::new("--hhh-format-reader"));
    if !local && !inspect && !scene && mode.as_deref() != Some(std::ffi::OsStr::new("--hhh-reader"))
    {
        HOST.get_or_init(|| ());
        return None;
    }
    let format = args.next();
    let result = match (format.as_deref().and_then(|v| v.to_str()), inherited()) {
        (Some(name), Ok(file))
            if args.next().is_none() && file.metadata().is_ok_and(|m| m.is_file()) =>
        {
            if local {
                details::experimental::capture(&file, name)
                    .and_then(|s| serde_json::to_value(s).map_err(|_| "invalid"))
            } else if scene {
                if name != "tscn" {
                    Err("unsupported")
                } else {
                    details::inspect_file(&file, name).map(|report| {
                        let declarations = asset_refs::declarations(&file).ok();
                        json!([report, declarations])
                    })
                }
            } else if inspect && reader_route(name).is_some() {
                details::inspect_file(&file, name)
            } else {
                Basis::parse(name, &file)
                    .and_then(|basis| serde_json::to_value(basis).map_err(|_| "invalid"))
            }
        }
        _ => Err("invalid"),
    };
    Some(match result {
        Ok(value) if serde_json::to_writer(io::stdout().lock(), &value).is_ok() => {
            ExitCode::SUCCESS
        }
        Err("limited") => ExitCode::from(3),
        Err("unsupported") => ExitCode::from(4),
        _ => ExitCode::FAILURE,
    })
}
#[path = "reader_jobs.rs"]
mod jobs;
pub(crate) use jobs::{Execution, ReaderJob, Slot};

thread_local! {
    static STOP: std::cell::RefCell<Option<Arc<AtomicBool>>> = const { std::cell::RefCell::new(None) };
}

/// Scope cooperative cancellation to this invocation, including nested reads.
/// Restore the previous flag on unwind as well as normal return.
pub(crate) fn with_cancellation<T>(stop: &Arc<AtomicBool>, work: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<AtomicBool>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            STOP.set(self.0.take());
        }
    }
    let _restore = Restore(STOP.replace(Some(stop.clone())));
    work()
}

pub(crate) fn cancelled() -> bool {
    STOP.with_borrow(|flag| {
        flag.as_ref()
            .is_some_and(|value| value.load(Ordering::Acquire))
    })
}

fn child_reader(format: &str) -> Option<ChildReader> {
    match reader_route(format)? {
        ReaderRoute::Bounded(reader) => Some(reader),
        _ => None,
    }
}

pub(crate) fn background(format: &str) -> bool {
    HOST.get().is_some() && child_reader(format).is_some()
}

pub(crate) fn can_start(path: &std::path::Path) -> bool {
    ReaderJob::available() || !crate::registry::format(path).is_some_and(background)
}

pub(crate) fn analyze(format: &str, file: &File, job: Option<ReaderJob>) -> Result<Basis> {
    let expected = child_reader(format).ok_or("unsupported")?;
    let basis = if HOST.get().is_none() {
        Basis::parse(format, file)?
    } else {
        job.ok_or("unavailable")?.finish()?
    };
    validate(expected, basis)
}

/// A worker that already owns admission may wait on a child directly. Never
/// request a second slot or read the shared file cursor during supervision.
pub(crate) fn analyze_reserved(
    format: &str,
    file: &File,
    stop: &AtomicBool,
    slot: &Slot,
) -> Result<Basis> {
    let expected = child_reader(format).ok_or("unsupported")?;
    if stop.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    let _running = Execution::decode(stop, slot.is_recording())?;
    let basis = if HOST.get().is_none() {
        Basis::parse(format, file)?
    } else {
        run_child(format, file.try_clone().map_err(|_| "unavailable")?, stop)?
    };
    if stop.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    validate(expected, basis)
}

fn validate(expected: ChildReader, basis: Basis) -> Result<Basis> {
    // Reject wrong units and counts outside the v1 schema before caching
    // a basis. A faulty child must not invalidate the entire import batch.
    let count = match (expected, &basis) {
        (ChildReader::Tscn, Basis::Tscn(n) | Basis::Scene(n, _))
        | (ChildReader::Xlsx, Basis::Xlsx(n))
        | (ChildReader::Pptx, Basis::Pptx(n)) => Some(*n),
        (
            ChildReader::Xlsx,
            Basis::Office(data @ (Contents::Book(_) | Contents::StyledBook(_, _))),
        )
        | (ChildReader::Pptx, Basis::Office(data @ Contents::Deck(_)))
            if data.bounded() =>
        {
            Some(data.count())
        }
        (ChildReader::Kra, Basis::Kra(snapshot)) => snapshot.editor_seconds,
        (ChildReader::Psd, Basis::Psd(snapshot)) => Some(snapshot.layers),
        _ => return Err("damaged"),
    };
    if count.is_some_and(|n| n > i32::MAX as u32) {
        return Err("damaged");
    }
    Ok(basis)
}

pub(crate) fn optional_sample(
    format: &str,
    file: &File,
    stop: &AtomicBool,
    live: bool,
) -> Result<details::experimental::Sample> {
    let _running = Execution::decode(stop, live)?;
    if HOST.get().is_none() {
        return details::experimental::capture(file, format);
    }
    supervise_output(
        spawn(
            "--hhh-format-reader",
            format,
            file.try_clone().map_err(|_| "unavailable")?,
        )?,
        stop,
    )
}
fn run_child(format: &str, file: File, stop: &std::sync::atomic::AtomicBool) -> Result<Basis> {
    use std::sync::atomic::Ordering;
    if stop.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    supervise(spawn("--hhh-reader", format, file)?, stop)
}

fn spawn(mode: &str, format: &str, file: File) -> Result<std::process::Child> {
    let mut command = Command::new(std::env::current_exe().map_err(|_| "unavailable")?);
    command.env_clear();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
    }
    command
        .args([mode, format])
        .stdin(file)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "unavailable")
}

pub(crate) fn inspect_handle(
    format: &str,
    file: File,
    stop: &std::sync::atomic::AtomicBool,
    index: Option<&asset_refs::Index>,
) -> Result<Value> {
    if HOST.get().is_none() || stop.load(std::sync::atomic::Ordering::Acquire) {
        return Err("cancelled");
    }
    let _slot = jobs::Slot::reserve()?;
    let _running = Execution::decode(stop, false)?;
    let size = file.metadata().map_err(|_| "unavailable")?.len();
    if let Some(index) = index {
        let (report, declarations): (diagnostic::Report, Option<asset_refs::Declarations>) =
            supervise_output(spawn("--hhh-scene", format, file)?, stop)?;
        let mut value = report.checked(format, size)?;
        if let Some(data) = declarations {
            let total = value["metrics"]["external_declarations"]
                .as_u64()
                .ok_or("invalid")?;
            value["references"] = index.counts(data, total)?;
        }
        return Ok(value);
    }
    let report: diagnostic::Report = supervise_output(spawn("--hhh-inspect", format, file)?, stop)?;
    report.checked(format, size)
}
fn supervise(child: std::process::Child, stop: &std::sync::atomic::AtomicBool) -> Result<Basis> {
    supervise_output(child, stop)
}
fn supervise_output<T: serde::de::DeserializeOwned>(
    child: std::process::Child,
    stop: &AtomicBool,
) -> Result<T> {
    supervise_for(child, stop, Duration::from_secs(30))
}

fn supervise_for<T: serde::de::DeserializeOwned>(
    mut child: std::process::Child,
    stop: &AtomicBool,
    timeout: Duration,
) -> Result<T> {
    let deadline = Instant::now() + timeout;
    let pipe = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        "unavailable"
    })?;
    let output = std::thread::Builder::new()
        .spawn(move || {
            let mut bytes = Vec::new();
            pipe.take(CAP as u64 + 1).read_to_end(&mut bytes)?;
            Ok::<_, io::Error>(bytes)
        })
        .map_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
            "unavailable"
        })?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = output
                    .join()
                    .map_err(|_| "unavailable")?
                    .map_err(|_| "unavailable")?;
                if bytes.len() > CAP {
                    return Err("limited");
                }
                return match status.code() {
                    Some(0) => serde_json::from_slice(&bytes).map_err(|_| "damaged"),
                    Some(3) => Err("limited"),
                    Some(4) => Err("unsupported"),
                    _ => Err("damaged"),
                };
            }
            Ok(None) if !stop.load(Ordering::Acquire) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = output.join();
                return Err(if stop.load(Ordering::Acquire) {
                    "cancelled"
                } else {
                    "limited"
                });
            }
        }
    }
}

#[cfg(test)]
mod local_changes {
    use super::*;

    #[test]
    fn old_and_partial_bases_only_supply_supported_public_metrics() {
        let old = Basis::Xlsx(1).encode().unwrap();
        let mut now = Basis::Office(Contents::Book(vec![([3; 32], vec![])]));
        now.prepare_cache(&[8; 32], true);
        assert_eq!(
            now.compare(&old),
            (Some(json!({"worksheets_net_change":0})), None)
        );
        let stored = now.encode().unwrap();
        assert_eq!(
            linked(&old, &stored),
            Some(json!({"worksheets_net_change":0}))
        );
        assert_eq!(now.compare(&[]), (None, None));
        let mut other = Basis::Office(Contents::Book(vec![([3; 32], vec![])]));
        other.prepare_cache(&[9; 32], true);
        assert_ne!(other.encode().unwrap(), stored);
        assert!(other.compare(&stored).1.is_none());
        other.prepare_cache(&[9; 32], false);
        assert_eq!(other.encode().unwrap(), old);
    }
}
