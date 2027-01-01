//! Window-recording commands of the main window. Times are UTC ms.
//!
//! Each command checks the project and work session on the tracking thread
//! and then hands the work to the media thread (see `service`). Builds
//! without window recording answer `unsupported` to every write. The
//! webview only ever receives media IDs, local application labels, times and counts: never
//! pixels, video, keys, window handles, titles or paths.

use super::run::GapReason;
use super::service::{self, DeleteRequest, LinkRequest, PageRequest, Service, Start};
use super::timeline::MarkerSource;
use super::{capture, edit, jobs};
use crate::{background, runtime::Host};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

type Result<T> = std::result::Result<T, &'static str>;

/// Most timeline entries one page returns.
pub const PAGE_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Smart,
    Interval,
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Single,
    Split,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum Aspect {
    #[serde(rename = "16:9")]
    Wide,
    #[serde(rename = "9:16")]
    Tall,
    #[serde(rename = "1:1")]
    Square,
}

/// An area to leave out, as fractions of the window from its top left.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mask {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AutoTimelapse {
    pub enabled: bool,
    pub seconds: u32,
}

impl Default for AutoTimelapse {
    fn default() -> Self {
        Self {
            enabled: true,
            seconds: 60,
        }
    }
}

/// A range [start, end) in UTC ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    pub start: i64,
    pub end: i64,
}

/// What the native player shows: one window's footage or one result.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub track: Option<String>,
    pub render: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Support {
    pub built: bool,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    pub modes: Vec<Mode>,
    pub max_windows: u32,
    pub intervals: Vec<u32>,
}

/// Display metadata only. No title, process identity, path or persisted app history.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowName {
    /// English fallback for older readers. The current UI translates ordinal.
    pub alias: String,
    pub ordinal: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_index: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackStatus {
    pub images: bool,
    pub video: bool,
    pub id: String,
    #[serde(flatten)]
    pub name: WindowName,
    /// connecting, recording, paused, gap, stopped or failed.
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<GapReason>,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    pub frames: u64,
    pub bytes: u64,
    pub masks: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderStatus {
    pub job: String,
    /// queued, planning, rendering, verifying, ready, failed or cancelled.
    pub state: &'static str,
    pub progress: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaStatus {
    pub add_images: bool,
    pub add_video: bool,
    pub images: bool,
    pub video: bool,
    pub image_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_error: Option<GapReason>,
    pub project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub mode: Mode,
    /// off, selecting, ready, recording, stopping or finalizing.
    pub state: &'static str,
    pub tracks: Vec<TrackStatus>,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_bytes: Option<u64>,
    /// space_80 or overload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<&'static str>,
    pub auto_timelapse: AutoTimelapse,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render: Option<RenderStatus>,
    /// Every render of the project still in progress.
    pub renders: Vec<RenderStatus>,
}

impl MediaStatus {
    /// A project with nothing recorded.
    pub fn off(project: String) -> Self {
        Self {
            project,
            add_images: false,
            add_video: false,
            images: false,
            video: false,
            image_error: None,
            image_count: 0,
            session: None,
            run: None,
            mode: Mode::Smart,
            state: "off",
            tracks: Vec::new(),
            used_bytes: 0,
            // Proposed default limit per project, changeable by the user.
            limit_bytes: 10_000_000_000,
            remaining_bytes: None,
            warning: None,
            auto_timelapse: AutoTimelapse::default(),
            render: None,
            renders: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picked {
    pub token: String,
    #[serde(flatten)]
    pub name: WindowName,
    pub expires_at: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub run: String,
    pub track: String,
    pub generation: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stopped {
    pub stopped_at: u64,
    pub state: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Empty {}

#[derive(Clone, Debug, Serialize)]
pub struct Marker {
    pub row: i64,
    pub at: u64,
    pub source: MarkerSource,
    /// Windows recording at the first observation; empty unless the save is
    /// a local snapshot.
    pub candidates: Vec<String>,
    pub linked: Option<String>,
    pub revision: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Gap {
    pub start: i64,
    pub end: i64,
    pub reason: GapReason,
}

#[derive(Clone, Debug, Serialize)]
pub struct Track {
    pub id: String,
    #[serde(flatten)]
    pub name: WindowName,
    pub run: String,
    pub spans: Vec<Range>,
    pub gaps: Vec<Gap>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Frame {
    pub output: u32,
    pub at: i64,
    pub track: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Render {
    pub job: String,
    pub state: &'static str,
    pub seconds: u32,
    pub layout: Layout,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<Range>,
    /// The stored result an export of this render must name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<Frame>>,
}

#[derive(Debug, Default, Serialize)]
pub struct Page {
    pub markers: Vec<Marker>,
    pub tracks: Vec<Track>,
    pub renders: Vec<Render>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Seeked {
    pub at: i64,
    pub seq: u64,
    pub state: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Linked {
    pub revision: u64,
}

#[derive(Debug, Serialize)]
pub struct Job {
    /// The first job, kept for older callers.
    pub job: String,
    /// Every queued job: one per window for the per-window layout.
    pub jobs: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Exported {
    /// saved or cancelled.
    pub state: &'static str,
}

#[derive(Debug, Default, Serialize)]
pub struct Affected {
    pub tracks: u32,
    pub renders: u32,
    pub bytes: u64,
    /// Names exactly what the preview covered; a confirmation must send
    /// it back, so a deletion never covers more than the person saw.
    pub version: String,
}

#[derive(Debug, Serialize)]
pub struct Deleted {
    pub affected: Affected,
    pub done: bool,
}

fn service(app: &AppHandle) -> tauri::State<'_, Service> {
    app.state::<Service>()
}

/// The webview's mask, kept only if it lies inside the window.
fn masks(masks: Vec<Mask>) -> Result<Vec<capture::Mask>> {
    if masks.len() > capture::MAX_MASKS {
        return Err("invalid");
    }
    Ok(masks
        .into_iter()
        .map(|m| capture::Mask {
            x: m.x as f32,
            y: m.y as f32,
            width: m.w as f32,
            height: m.h as f32,
        })
        .collect())
}

/// The other installations of hhh whose windows are never offered.
const EXCLUDED: [&str; 1] = [hhh_edition::BUNDLE_ID];

#[tauri::command]
pub(crate) async fn media_support(app: AppHandle) -> Support {
    service(&app).support()
}

#[tauri::command]
pub(crate) async fn media_status(app: AppHandle, project: String) -> Result<MediaStatus> {
    background(move || {
        let svc = service(&app);
        if !svc.running() {
            return Ok(MediaStatus::off(project));
        }
        svc.call(move |m| Ok(m.status(&project)))
    })
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn media_prepare(
    app: AppHandle,
    project: String,
    session: Option<String>,
    scope_revision: u64,
    owner: String,
    request: String,
    options: crate::runtime::RecordingOptions,
) -> Result<Picked> {
    background(move || {
        if (!options.images && !options.video) || request.is_empty() {
            return Err("invalid");
        }
        let capture = service(&app).capture()?;
        let check = || {
            crate::record_options::check(&app, &owner)?;
            let (project, session) = (project.clone(), session.clone());
            app.state::<Host>()
                .call(move |p| p.prepare_window(&project, scope_revision, session.as_deref()))
        };
        let (epoch, db) = check()?;
        let picked = capture.pick(&EXCLUDED).map_err(service::pick_error)?;
        let mut release = service::PickGuard(Some(capture), picked.token);
        if check()? != (epoch, db.clone()) {
            return Err("stale");
        }
        let selection = service(&app).call(move |m| {
            release.0.take();
            let selection = m.register(
                picked,
                project,
                session.unwrap_or_default(),
                scope_revision,
                db,
                epoch,
            )?;
            m.prepare(
                &selection.token,
                service::Preparation {
                    owner,
                    request,
                    options,
                },
            )?;
            Ok(selection)
        })?;
        crate::show(&app);
        Ok(selection)
    })
    .await
}

#[tauri::command]
pub(crate) async fn media_discard(app: AppHandle, token: String) -> Result<()> {
    background(move || {
        service(&app).call(move |m| {
            m.discard(&token);
            Ok(())
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn media_pick(
    app: AppHandle,
    project: String,
    session: String,
    scope_revision: u64,
    request: String,
) -> Result<Picked> {
    let _ = request;
    background(move || {
        let capture = service(&app).capture()?;
        let owner = crate::record_options::identity(&app).1;
        let check = |project: String, session: String| {
            crate::record_options::check(&app, &owner)?;
            app.state::<Host>()
                .call(move |p| p.media_check(&project, &session, Some(scope_revision)))
        };
        let (epoch, db) = check(project.clone(), session.clone())?;
        // Waits for the person, off the main thread and every queue.
        let picked = capture.pick(&EXCLUDED).map_err(service::pick_error)?;
        let mut release = service::PickGuard(Some(capture), picked.token);
        // The session may have stopped while the picker was open.
        if check(project.clone(), session.clone())? != (epoch, db.clone()) {
            return Err("stale");
        }
        let current = app.clone();
        let selection = service(&app).call(move |m| {
            crate::record_options::check(&current, &owner)?;
            release.0.take();
            let selection = m.register(picked, project, session, scope_revision, db, epoch)?;
            m.bind_owner(&selection.token, owner)?;
            Ok(selection)
        })?;
        // The system picker may have left the selected application in front.
        // Restore hhh once, only after the selection survived both checks.
        crate::show(&app);
        if let Some(window) = app.get_webview_window("main")
            && matches!(window.is_focused(), Ok(false))
        {
            // Some desktops decline foreground activation. Signal once,
            // without pinning the window above the user's work.
            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
        }
        Ok(selection)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn media_start(
    app: AppHandle,
    project: String,
    session: String,
    token: String,
    consent: u32,
    mode: Mode,
    interval: Option<u32>,
    masks: Vec<Mask>,
    auto_timelapse: AutoTimelapse,
    request: String,
    images: Option<bool>,
    video: Option<bool>,
) -> Result<Started> {
    background(move || {
        let masks = self::masks(masks)?;
        let svc = service(&app);
        svc.capture()?;
        // A token picked for another session is refused when it is taken.
        let (scope, prepared, owner) = {
            let (project, token) = (project.clone(), token.clone());
            svc.call(move |m| {
                let (scope, prepared) = m.prepared(&token, &project)?;
                let owner = match &prepared {
                    Some(prep) => prep.owner.clone(),
                    None => m.active_owner(&token)?,
                };
                Ok((scope, prepared, owner))
            })?
        };
        let (epoch, effective_scope) = {
            let (project, session) = (project.clone(), session.clone());
            let current = app.clone();
            let candidate = prepared.clone();
            let expected = owner.clone();
            app.state::<Host>().call(move |p| {
                crate::record_options::check(&current, &expected)?;
                let effective = if let Some(prep) = candidate {
                    p.prepared_scope(&project, &session, scope, &prep)?
                } else {
                    scope
                };
                let (epoch, _) = p.media_check(&project, &session, Some(effective))?;
                Ok((epoch, effective))
            })?
        };
        let start = Start {
            project,
            session,
            token,
            consent,
            mode,
            interval,
            masks,
            auto: auto_timelapse,
            request,
        };
        let current = app.clone();
        svc.call(move |m| {
            crate::record_options::check(&current, &owner)?;
            if prepared.is_some() {
                m.confirm_scope(&start.token, scope, effective_scope)?;
            }
            m.start_outputs(start, epoch, images.unwrap_or(false), video.unwrap_or(true))
        })
    })
    .await
}

fn image_db(app: &AppHandle, project: &str, session: Option<&str>) -> Result<std::path::PathBuf> {
    let project = project.to_owned();
    let session = session.map(str::to_owned);
    app.state::<Host>()
        .call(move |p| p.window_image_db(&project, session.as_deref()))
}

/// In a build without capture, keep local viewing and deletion available.
/// Never create media directories or a key to answer an archive query.
fn image_access<T: Send + 'static>(
    app: &AppHandle,
    project: String,
    db: std::path::PathBuf,
    action: impl FnOnce(Option<&mut super::store::Store>) -> Result<T> + Send + 'static,
) -> Result<T> {
    let svc = service(app);
    if svc.running() {
        return svc.call(move |m| action(m.image_store(&project, &db)?));
    }
    static ARCHIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ARCHIVE.lock().map_err(|_| "busy")?;
    let records = hhh_core::watch::records_folder(
        &app.path().local_data_dir().map_err(|_| "path")?,
        hhh_core::edition::current()?,
    );
    let dir = super::store::media_dir(&records, &project)?;
    if !dir.join("index.sqlite").is_file() {
        return action(None);
    }
    let key = hhh_core::vault::existing_project_key(&db)?;
    let mut store = super::store::Store::open(&dir, key, &project)?;
    action(Some(&mut store))
}

#[tauri::command]
pub(crate) async fn window_images(
    app: AppHandle,
    project: String,
    session: Option<String>,
) -> Result<Vec<super::store::WindowImage>> {
    background(move || {
        let db = image_db(&app, &project, session.as_deref())?;
        image_access(&app, project, db, move |store| match store {
            Some(store) => store.images(session.as_deref()),
            None => Ok(vec![]),
        })
    })
    .await
}

// Viewing is modal. Serialize deletion against a pending or visible native
// viewer, including a second window on Windows.
static VIEWER: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[tauri::command]
pub(crate) async fn window_image_delete(
    app: AppHandle,
    project: String,
    session: Option<String>,
    id: String,
) -> Result<()> {
    background(move || {
        let _guard = VIEWER.try_lock().map_err(|_| "busy")?;
        let db = image_db(&app, &project, session.as_deref())?;
        image_access(&app, project, db, move |store| {
            store
                .ok_or("unknown")?
                .delete_image(&id, session.as_deref())
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn window_image_open(
    app: AppHandle,
    project: String,
    session: Option<String>,
    id: String,
) -> Result<()> {
    background(move || {
        let db = image_db(&app, &project, session.as_deref())?;
        let _guard = VIEWER.try_lock().map_err(|_| "busy")?;
        let bytes = image_access(&app, project, db, move |store| {
            store.ok_or("unknown")?.image(&id, session.as_deref())
        })?;
        show_image(&bytes)
    })
    .await
}

#[cfg(not(any(windows, target_os = "macos")))]
fn show_image(_bytes: &[u8]) -> Result<()> {
    Err("unsupported")
}

#[cfg(any(windows, target_os = "macos"))]
fn show_image(bytes: &[u8]) -> Result<()> {
    unsafe extern "C" {
        fn hhh_show_image(data: *const u8, len: usize) -> i32;
    }
    // SAFETY: platform code consumes the buffer synchronously without retaining its pointer.
    if unsafe { hhh_show_image(bytes.as_ptr(), bytes.len()) } == 1 {
        Ok(())
    } else {
        Err("invalid")
    }
}

#[tauri::command]
pub(crate) async fn media_add(
    app: AppHandle,
    project: String,
    run: String,
    token: String,
    masks: Vec<Mask>,
    request: String,
) -> Result<Started> {
    background(move || {
        let masks = self::masks(masks)?;
        let svc = service(&app);
        svc.capture()?;
        let (session, scope, owner) = {
            let (project, token) = (project.clone(), token.clone());
            svc.call(move |m| {
                let (session, scope) = m.peek(&token, &project)?;
                Ok((session, scope, m.active_owner(&token)?))
            })?
        };
        crate::record_options::check(&app, &owner)?;
        let epoch = {
            let project = project.clone();
            app.state::<Host>()
                .call(move |p| p.media_check(&project, &session, Some(scope)))?
                .0
        };
        let current = app.clone();
        svc.call(move |m| {
            crate::record_options::check(&current, &owner)?;
            m.add(&project, &run, &token, masks, request, epoch)
        })
    })
    .await
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    Images,
    Video,
}

#[tauri::command]
pub(crate) async fn media_stop(
    app: AppHandle,
    project: String,
    run: String,
    track: Option<String>,
    request: String,
    output: Option<Output>,
) -> Result<Stopped> {
    let _ = request;
    background(move || {
        service(&app).call(move |m| match output {
            None => m.stop(&project, &run, track.as_deref()),
            Some(output) => {
                m.stop_output(&project, &run, track.as_deref().ok_or("invalid")?, output)
            }
        })
    })
    .await
}

/// Stops every window recording at once. The gates close here, before
/// any queue; the writer seals the runs afterwards.
#[tauri::command]
pub(crate) async fn media_stop_all(app: AppHandle) -> Result<Empty> {
    service(&app).stop_all();
    Ok(Empty {})
}

#[tauri::command]
pub(crate) async fn timeline_page(
    app: AppHandle,
    project: String,
    session: String,
    from: Option<i64>,
    to: Option<i64>,
    cursor: Option<String>,
    limit: Option<usize>,
) -> Result<Page> {
    if limit.is_some_and(|n| n == 0 || n > PAGE_LIMIT) {
        return Err("limit");
    }
    background(move || {
        let svc = service(&app);
        if !svc.running() {
            return Ok(Page::default());
        }
        let (db, rows) = {
            let (project, session) = (project.clone(), session.clone());
            app.state::<Host>()
                .call(move |p| p.media_rows(&project, &session))?
        };
        svc.call(move |m| {
            m.page(PageRequest {
                project,
                session,
                db,
                rows,
                from,
                to,
                cursor,
                limit,
            })
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn timeline_link(
    app: AppHandle,
    project: String,
    session: String,
    row: i64,
    track: Option<String>,
    revision: u64,
) -> Result<Linked> {
    background(move || {
        let svc = service(&app);
        svc.capture()?;
        let (db, rows) = {
            let (project, session) = (project.clone(), session.clone());
            app.state::<Host>()
                .call(move |p| p.media_rows(&project, &session))?
        };
        let source = rows
            .iter()
            .find(|r| r.row == row)
            .map(|r| r.source)
            .ok_or("stale")?;
        svc.call(move |m| {
            m.link(LinkRequest {
                project,
                session,
                db,
                row,
                source,
                track,
                revision,
            })
        })
        .map(|revision| Linked { revision })
    })
    .await
}

fn playback(reply: std::sync::mpsc::Receiver<Result<jobs::Played>>) -> Result<Seeked> {
    let played = reply
        .recv_timeout(std::time::Duration::from_secs(10))
        .map_err(|_| "busy")??;
    Ok(Seeked {
        at: played.at,
        seq: played.seq,
        state: if played.playing { "playing" } else { "paused" },
    })
}

#[tauri::command]
pub(crate) async fn media_seek(
    app: AppHandle,
    target: Target,
    at: i64,
    seq: u64,
) -> Result<Seeked> {
    background(move || {
        let svc = service(&app);
        svc.capture()?;
        if !(0..=253_402_300_799_999).contains(&at) {
            return Err("invalid");
        }
        #[cfg(any(windows, target_os = "macos"))]
        let window = app.get_webview_window("main").ok_or("window")?;
        #[cfg(windows)]
        let parent = window.hwnd().map_err(|_| "window")?.0 as usize;
        #[cfg(target_os = "macos")]
        let parent = window.ns_window().map_err(|_| "window")? as usize;
        #[cfg(not(any(windows, target_os = "macos")))]
        let parent = 0;
        let request = jobs::PlayerRequest {
            track: target.track,
            render: target.render,
            at,
            seq,
            parent,
        };
        playback(svc.call(move |m| m.player(request))?)
    })
    .await
}

fn valid_bounds(b: [f64; 8]) -> bool {
    let [x, y, w, h, left, top, width, height] = b;
    const EPS: f64 = 0.000001;
    b.iter().all(|v| v.is_finite() && v.abs() <= 4.0)
        && b[2..].iter().all(|v| *v >= 0.)
        && left + width <= 1. + EPS
        && top + height <= 1. + EPS
        && left + EPS >= x
        && top + EPS >= y
        && left + width <= x + w + EPS
        && top + height <= y + h + EPS
}

#[tauri::command]
pub(crate) async fn media_play(
    app: AppHandle,
    owner: u64,
    seq: u64,
    playing: Option<bool>,
    bounds: Option<[f64; 8]>,
    close: bool,
) -> Result<Seeked> {
    background(move || {
        if bounds.is_some_and(|b| !valid_bounds(b)) {
            return Err("invalid");
        }
        let request = jobs::Control {
            owner,
            seq,
            playing,
            bounds,
            close,
        };
        playback(service(&app).call(move |m| m.control(request))?)
    })
    .await
}

#[test]
fn embedded_player_is_clipped_to_the_viewport() {
    assert!(valid_bounds([0.; 8]));
    assert!(valid_bounds([0.1, -0.2, 0.8, 0.5, 0.1, 0., 0.8, 0.3]));
    assert!(!valid_bounds([0.1, -0.2, 0.8, 0.5, 0.1, 0., 0.8, 0.5]));
    assert!(!valid_bounds([f64::NAN; 8]));
    assert!(!valid_bounds([0., 0., 1., 2., 0., 0., 1., 2.]));
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn timelapse_build(
    app: AppHandle,
    project: String,
    session: String,
    seconds: u32,
    layout: Layout,
    tracks: Option<Vec<String>>,
    excluded: Vec<Range>,
    hidden: Option<Vec<Range>>,
    pins: Vec<i64>,
    aspect: Aspect,
) -> Result<Job> {
    background(move || {
        let svc = service(&app);
        svc.capture()?;
        let (db, _) = {
            let (project, session) = (project.clone(), session.clone());
            app.state::<Host>()
                .call(move |p| p.media_rows(&project, &session))?
        };
        let tracks = match tracks {
            Some(list) => Some(
                list.iter()
                    .map(|t| match service::parse_id(t, 't') {
                        Ok((owner, id)) if owner == project => Ok(id),
                        _ => Err("unknown"),
                    })
                    .collect::<Result<Vec<i64>>>()?,
            ),
            None => None,
        };
        let hidden = hidden.unwrap_or_default();
        if hidden.len() > 128 || hidden.iter().any(|r| r.start >= r.end) {
            return Err("invalid");
        }
        let settings = jobs::BuildSettings {
            hidden: hidden.into_iter().map(|r| (r.start, r.end)).collect(),
            seconds,
            layout,
            aspect: match aspect {
                Aspect::Wide => edit::Aspect::Wide,
                Aspect::Tall => edit::Aspect::Tall,
                Aspect::Square => edit::Aspect::Square,
            },
            tracks,
            excluded: excluded
                .iter()
                .filter(|r| r.start < r.end)
                .map(|r| (r.start, r.end))
                .collect(),
            pins,
            base_ms: 0,
            short_edge: None,
        };
        let jobs = svc.call(move |m| m.build(&project, &session, Some(&db), settings))?;
        let job = jobs.first().cloned().ok_or("no_scenes")?;
        Ok(Job { job, jobs })
    })
    .await
}

#[tauri::command]
pub(crate) async fn timelapse_cancel(app: AppHandle, job: String) -> Result<Empty> {
    background(move || {
        service(&app)
            .call(move |m| m.cancel(&job))
            .map(|()| Empty {})
    })
    .await
}

#[tauri::command]
pub(crate) async fn media_export(
    app: AppHandle,
    render: String,
    version: String,
    request: String,
) -> Result<Exported> {
    let _ = request;
    background(move || {
        let svc = service(&app);
        svc.capture()?;
        let (reader, output, name) = svc.call(move |m| m.result(&render, &version))?;
        let Some(selection) = app
            .dialog()
            .file()
            .add_filter("MP4", &["mp4"])
            .set_file_name(format!("{name}.mp4"))
            .blocking_save_file()
        else {
            return Ok(Exported { state: "cancelled" });
        };
        let path = selection.into_path().map_err(|_| "scope")?;
        let dir = path.parent().ok_or("scope")?.to_path_buf();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("hhh timelapse")
            .to_owned();
        export(reader, output, &dir, &stem)?;
        Ok(Exported { state: "saved" })
    })
    .await
}

/// Writes a stored result to a new MP4; an existing file is never replaced.
#[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
pub(super) fn export(
    reader: super::store::Store,
    output: i64,
    dir: &std::path::Path,
    stem: &str,
) -> Result<()> {
    let source = jobs::ResultSource::stored(reader, output).map_err(|_| "damaged")?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    super::native_render::export_mp4(&source, jobs::RESULT, dir, stem, &cancel)
        .map(|_| ())
        .map_err(|_| "export")
}

#[cfg(not(all(any(windows, target_os = "macos"), feature = "screen-recording")))]
fn export(_: super::store::Store, _: i64, _: &std::path::Path, _: &str) -> Result<()> {
    Err("unsupported")
}

#[tauri::command]
pub(crate) async fn media_delete(
    app: AppHandle,
    project: String,
    run: Option<String>,
    track: Option<String>,
    render: Option<String>,
    confirm: Option<String>,
) -> Result<Deleted> {
    background(move || {
        let svc = service(&app);
        if !svc.running() {
            return Err(svc.capture().err().unwrap_or("unsupported"));
        }
        let db = {
            let project = project.clone();
            app.state::<Host>()
                .call(move |p| p.history_database(&project))?
        };
        let (affected, done) = svc.call(move |m| {
            m.delete(DeleteRequest {
                project,
                db,
                run,
                track,
                render,
                confirm,
            })
        })?;
        Ok(Deleted { affected, done })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inert_build_offers_nothing_and_says_why() {
        let svc = Service::inert("unsupported");
        let support = svc.support();
        assert_eq!(support.built, super::super::BUILT);
        assert!(!support.available);
        assert_eq!(support.reason, Some("unsupported"));
        assert!(!svc.running());
        assert_eq!(svc.capture().err(), Some("unsupported"));
        assert_eq!(svc.call(|_| Ok(())).unwrap_err(), "unsupported");
        assert!(svc.link().is_none());
        assert!(svc.statuses().is_empty());
        // The emergency stop and exit are safe with nothing running.
        svc.stop_all();
        svc.shutdown();
    }

    #[test]
    fn nothing_recorded_reads_as_off() {
        let json = serde_json::to_value(MediaStatus::off("p".into())).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "project": "p", "addImages":false,"addVideo":false,
                "mode": "smart",
                "state": "off", "images":false, "video":false,"imageCount":0,
                "tracks": [],
                "usedBytes": 0,
                "limitBytes": 10_000_000_000u64,
                "autoTimelapse": { "enabled": true, "seconds": 60 },
                "renders": [],
            })
        );
        assert_eq!(
            serde_json::to_value(Page::default()).unwrap(),
            serde_json::json!({ "markers": [], "tracks": [], "renders": [] })
        );
    }

    #[test]
    fn arguments_are_checked() {
        // Only the listed fields are accepted from the webview.
        let mask = serde_json::json!({ "x": 0, "y": 0, "w": 1, "h": 0.1, "path": "/" });
        assert!(serde_json::from_value::<Mask>(mask).is_err());
        let target = serde_json::json!({ "track": "t", "hwnd": 1 });
        assert!(serde_json::from_value::<Target>(target).is_err());
        let aspect: Aspect = serde_json::from_value(serde_json::json!("9:16")).unwrap();
        assert_eq!(aspect, Aspect::Tall);
        let auto: AutoTimelapse =
            serde_json::from_value(serde_json::json!({ "enabled": false, "seconds": 30 })).unwrap();
        assert_eq!(
            auto,
            AutoTimelapse {
                enabled: false,
                seconds: 30
            }
        );
        let many = vec![
            Mask {
                x: 0.0,
                y: 0.0,
                w: 0.1,
                h: 0.1
            };
            capture::MAX_MASKS + 1
        ];
        assert_eq!(masks(many).unwrap_err(), "invalid");
    }
}
