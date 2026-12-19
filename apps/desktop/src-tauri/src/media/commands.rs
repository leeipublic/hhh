//! Window-recording commands of the main window. Times are UTC ms.
//!
//! Until capture is wired in, reads answer that nothing is recorded and
//! every write answers `unsupported` (feature off) or `not_connected`
//! (feature on). The webview only ever receives media IDs, aliases, times
//! and counts: never pixels, video, keys, window handles or paths.

use super::run::GapReason;
use super::timeline::MarkerSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackStatus {
    pub id: String,
    pub alias: String,
    pub ordinal: u32,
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
}

impl MediaStatus {
    /// A project with nothing recorded.
    pub fn off(project: String) -> Self {
        Self {
            project,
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
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picked {
    pub token: String,
    pub alias: String,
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
    pub alias: String,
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
pub struct Played {
    pub state: &'static str,
    pub seq: u64,
}

#[derive(Debug, Serialize)]
pub struct Linked {
    pub revision: u64,
}

#[derive(Debug, Serialize)]
pub struct Job {
    pub job: String,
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
}

#[derive(Debug, Serialize)]
pub struct Deleted {
    pub affected: Affected,
    pub done: bool,
}

/// Window recording by project for the state poll. Empty while nothing is
/// recorded, so the snapshot keeps its earlier shape.
pub fn statuses() -> BTreeMap<String, MediaStatus> {
    BTreeMap::new()
}

/// The answer to every write until capture is wired in.
fn unavailable() -> &'static str {
    if super::BUILT {
        "not_connected"
    } else {
        "unsupported"
    }
}

#[tauri::command]
pub(crate) async fn media_support() -> Support {
    Support {
        built: super::BUILT,
        available: false,
        reason: Some(unavailable()),
        modes: vec![Mode::Smart, Mode::Interval, Mode::Normal],
        max_windows: 4,
        intervals: vec![1, 2, 5, 10],
    }
}

#[tauri::command]
pub(crate) async fn media_status(project: String) -> Result<MediaStatus> {
    Ok(MediaStatus::off(project))
}

#[tauri::command]
pub(crate) async fn media_pick(
    project: String,
    session: String,
    scope_revision: u64,
    request: String,
) -> Result<Picked> {
    let _ = (project, session, scope_revision, request);
    Err(unavailable())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn media_start(
    project: String,
    session: String,
    token: String,
    consent: u32,
    mode: Mode,
    interval: Option<u32>,
    masks: Vec<Mask>,
    auto_timelapse: AutoTimelapse,
    request: String,
) -> Result<Started> {
    let _ = (
        project,
        session,
        token,
        consent,
        mode,
        interval,
        masks,
        auto_timelapse,
        request,
    );
    Err(unavailable())
}

#[tauri::command]
pub(crate) async fn media_add(
    project: String,
    run: String,
    token: String,
    masks: Vec<Mask>,
    request: String,
) -> Result<Started> {
    let _ = (project, run, token, masks, request);
    Err(unavailable())
}

#[tauri::command]
pub(crate) async fn media_stop(
    project: String,
    run: String,
    track: Option<String>,
    request: String,
) -> Result<Stopped> {
    let _ = (project, run, track, request);
    Err(unavailable())
}

/// Stops every window recording at once. Nothing records yet, so this
/// always succeeds.
#[tauri::command]
pub(crate) async fn media_stop_all() -> Result<Empty> {
    Ok(Empty {})
}

#[tauri::command]
pub(crate) async fn timeline_page(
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
    let _ = (project, session, from, to, cursor);
    Ok(Page::default())
}

#[tauri::command]
pub(crate) async fn timeline_link(
    project: String,
    session: String,
    row: i64,
    track: Option<String>,
    revision: u64,
) -> Result<Linked> {
    let _ = (project, session, row, track, revision);
    Err(unavailable())
}

#[tauri::command]
pub(crate) async fn media_seek(target: Target, at: i64, seq: u64) -> Result<Seeked> {
    let _ = (target, at, seq);
    Err(unavailable())
}

#[tauri::command]
pub(crate) async fn media_play(target: Target, playing: bool, seq: u64) -> Result<Played> {
    let _ = (target, playing, seq);
    Err(unavailable())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn timelapse_build(
    project: String,
    session: String,
    seconds: u32,
    layout: Layout,
    tracks: Option<Vec<String>>,
    excluded: Vec<Range>,
    pins: Vec<i64>,
    aspect: Aspect,
) -> Result<Job> {
    let _ = (
        project, session, seconds, layout, tracks, excluded, pins, aspect,
    );
    Err(unavailable())
}

#[tauri::command]
pub(crate) async fn timelapse_cancel(job: String) -> Result<Empty> {
    let _ = job;
    Err(unavailable())
}

#[tauri::command]
pub(crate) async fn media_export(render: String, request: String) -> Result<Exported> {
    let _ = (render, request);
    Err(unavailable())
}

#[tauri::command]
pub(crate) async fn media_delete(
    project: String,
    run: Option<String>,
    track: Option<String>,
    render: Option<String>,
    confirm: bool,
) -> Result<Deleted> {
    let _ = (project, run, track, render, confirm);
    Err(unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait<T>(future: impl std::future::Future<Output = T>) -> T {
        tauri::async_runtime::block_on(future)
    }

    #[test]
    fn answers_unavailable_until_capture_is_wired() {
        let support = wait(media_support());
        assert_eq!(support.built, super::super::BUILT);
        assert!(!support.available);
        let code = if super::super::BUILT {
            "not_connected"
        } else {
            "unsupported"
        };
        assert_eq!(support.reason, Some(code));
        let pick = wait(media_pick("p".into(), "s".into(), 0, "r".into()));
        assert_eq!(pick.unwrap_err(), code);
        let delete = wait(media_delete("p".into(), None, None, None, false));
        assert_eq!(delete.unwrap_err(), code);
        assert!(wait(media_stop_all()).is_ok());
    }

    #[test]
    fn reads_report_nothing_recorded() {
        let status = wait(media_status("p".into())).unwrap();
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "project": "p",
                "mode": "smart",
                "state": "off",
                "tracks": [],
                "usedBytes": 0,
                "limitBytes": 10_000_000_000u64,
                "autoTimelapse": { "enabled": true, "seconds": 60 },
            })
        );
        let page = wait(timeline_page(
            "p".into(),
            "s".into(),
            None,
            None,
            None,
            Some(PAGE_LIMIT),
        ))
        .unwrap();
        assert_eq!(
            serde_json::to_value(&page).unwrap(),
            serde_json::json!({ "markers": [], "tracks": [], "renders": [] })
        );
        assert!(statuses().is_empty());
    }

    #[test]
    fn page_limit_and_arguments_are_checked() {
        for limit in [0, PAGE_LIMIT + 1] {
            let page = wait(timeline_page(
                "p".into(),
                "s".into(),
                None,
                None,
                None,
                Some(limit),
            ));
            assert_eq!(page.unwrap_err(), "limit");
        }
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
    }
}
