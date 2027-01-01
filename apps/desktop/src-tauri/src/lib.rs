//! Extension points: a build with an `online` cargo feature sets the cfg
//! `hhh_online` (see `build.rs`) and adds its own modules from `src/online`.
//! Each `cfg(hhh_online)` site in these sources only hands over to such a
//! module, and `scripts/qa/offline-boundary.test.mjs` pins every site. An
//! edition that declares no such feature never compiles them.

#[cfg(hhh_online)] #[rustfmt::skip] mod online;

// Never fall back to an ephemeral credential in a running desktop app.
#[cfg(not(hhh_online))]
use hhh_core::vault::project_key as service_key;
#[cfg(hhh_online)]
use online::service_key;
mod activity_host;
pub mod app_sessions;
#[cfg(test)]
#[path = "../../../../fixtures/docx/mod.rs"]
mod fixture;
mod journal;
#[cfg(target_os = "macos")]
mod macos;
mod media;
mod native_icons;
mod record_options;
mod report;
mod running;
mod shell;
mod story;
#[cfg(windows)]
mod windows;
fn activity_reason() -> Option<&'static str> {
    #[cfg(windows)]
    {
        windows::unavailable_reason()
    }
    #[cfg(target_os = "macos")]
    {
        macos::unavailable_reason()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Some("session_unavailable")
    }
}
mod runtime;

use runtime::{Host, View, write_export};
use serde::Serialize;
use tauri::{
    AppHandle, Manager, WindowEvent,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    recording_choices: bool,
    app_version: String,
    journal: serde_json::Value,
    scenes: bool,
    inspection: bool,
    restore_failed: bool,
    #[cfg(target_os = "macos")]
    #[serde(skip_serializing_if = "Option::is_none")]
    keychain: Option<hhh_core::vault::macos::Pending>,
    projects: Vec<View>,
    autostart: bool,
    apps: Vec<native_icons::Entry>,
    app_recording: app_sessions::consent::Status,
    /// Window recording by project, left out while nothing is recorded.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    media: std::collections::BTreeMap<String, media::commands::MediaStatus>,
    /// Fields an extension build adds. Empty otherwise.
    #[serde(flatten)]
    extension: serde_json::Map<String, serde_json::Value>,
}

// Dialogs block their caller, as can the OS credential store and worker replies.
async fn background<T: Send + 'static>(
    action: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(action)
        .await
        .map_err(|_| "worker")?
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[tauri::command]
async fn recording_item(app: AppHandle, item: runtime::Item) -> Result<()> {
    background(move || {
        let current = app.clone();
        app.state::<Host>().call(move |p| {
            if let Some(plan) = &item.plan {
                let account = record_options::check(&current, &plan.owner)?;
                return p.batch_for(item, &account);
            }
            p.batch(item)
        })
    })
    .await
}
#[tauri::command]
async fn index_report(
    app: AppHandle,
    id: String,
    revision: u64,
    query: hhh_core::store::catalog::Query,
) -> Result<serde_json::Value> {
    background(move || {
        let host = app.state::<Host>();
        let target = id.clone();
        let change = query.writes();
        if change {
            return host.call(move |p| {
                let (scope, _) = p.folder(&target, revision, vec![])?;
                let (path, key, _) = p.index_access(&target, revision, true)?;
                p.reset_preparation(&target, query.reset == Some(true) && query.policy.is_none())?;
                let erased = query.erase_local.clone();
                let report = hhh_core::store::catalog::report(&path, &scope, key, query)?;
                if let Some(ext) = erased {
                    p.forget_comparison(&target, &ext);
                }
                Ok(report)
            });
        }
        let ((scope, _), (path, key, _)) = host.call(move |p| {
            Ok((
                p.folder(&target, revision, vec![])?,
                p.index_access(&target, revision, change)?,
            ))
        })?;
        let result = hhh_core::store::catalog::report(&path, &scope, key, query)?;
        host.call(move |p| p.folder(&id, revision, vec![]).map(|_| result))
    })
    .await
}
#[tauri::command]
async fn project_files(
    webview: tauri::Webview,
    id: String,
    revision: u64,
    folder: Option<String>,
    offset: Option<usize>,
    progress: Option<tauri::ipc::JavaScriptChannelId>,
    exclusions: Option<Vec<std::path::PathBuf>>,
) -> Result<serde_json::Value> {
    background(move || {
        let progress = progress.map(|id| id.channel_on(webview.clone()));
        let host = webview.state::<Host>();
        let target = id.clone();
        let (scope, scan) =
            host.call(move |p| p.folder(&target, revision, exclusions.unwrap_or_default()))?;
        let result = if let Some(path) = folder {
            scope.children(std::path::Path::new(&path), offset.unwrap_or(0))?
        } else {
            use std::sync::atomic::Ordering::Relaxed;
            let target = id.clone();
            let (_, _, token) = host.call(move |p| p.index_access(&target, revision, true))?;
            let mut sent = std::time::Instant::now();
            // An exclusions preview must never replace an active catalog generation.
            let counts = scope.survey(|n| {
                if scan.load(Relaxed) != token {
                    return true;
                }
                if let Some(channel) = &progress
                    && sent.elapsed().as_millis() >= 350
                {
                    let _ = channel.send(n);
                    sent = std::time::Instant::now();
                }
                false
            })?;
            serde_json::json!(counts)
        };
        host.call(move |p| p.folder(&id, revision, vec![]).map(|_| result))
    })
    .await
}
#[tauri::command]
async fn state(app: AppHandle, detail: Option<String>) -> Result<Snapshot> {
    background(move || {
        let ((projects, restore_failed), app_recording, journal) =
            app.state::<Host>().call(move |p| {
                Ok((
                    p.views(),
                    p.sessions.snapshot(detail.as_deref()),
                    serde_json::json!(&p.journal),
                ))
            })?;
        Ok(Snapshot {
            recording_choices: true,
            app_version: app.package_info().version.to_string(),
            journal,
            scenes: true,
            inspection: cfg!(feature = "local-inspection"),
            projects,
            restore_failed,
            #[cfg(target_os = "macos")]
            keychain: hhh_core::vault::macos::pending(),
            autostart: app.autolaunch().is_enabled().unwrap_or(false),
            apps: running::apps(),
            app_recording,
            media: app.state::<media::service::Service>().statuses(),
            #[cfg(hhh_online)]
            extension: online::state(&app),
            #[cfg(not(hhh_online))]
            extension: serde_json::Map::new(),
        })
    })
    .await
}

#[tauri::command]
async fn inspect_record(app: AppHandle, id: String, row_id: i64) -> Result<serde_json::Value> {
    background(move || {
        if !cfg!(feature = "local-inspection") {
            return Err("unavailable");
        }
        let host = app.state::<Host>();
        let project = id.clone();
        let task = host.call(move |p| p.inspection(&project, row_id))?;
        let value = task.analyze()?;
        host.call(move |p| p.verify_inspection(&id, row_id, task))?;
        Ok(value)
    })
    .await
}
#[tauri::command]
async fn history_storage(app: AppHandle, id: String) -> Result<Option<runtime::StorageReport>> {
    background(move || {
        let db = app.state::<Host>().call(move |p| p.history_database(&id))?;
        runtime::storage_report(&db, hhh_core::vault::existing_project_key)
    })
    .await
}
#[tauri::command]
async fn pending_page(
    app: AppHandle,
    id: String,
    path: std::path::PathBuf,
    after: Option<std::path::PathBuf>,
    count_only: Option<bool>,
) -> Result<hhh_core::watch::PendingPage> {
    background(move || {
        app.state::<Host>().call(move |p| {
            p.pending_page(&id, &path, after.as_deref(), count_only.unwrap_or(false))
        })
    })
    .await
}

#[tauri::command]
async fn authorize_keychain(ticket: u32) -> Result<()> {
    #[cfg(target_os = "macos")]
    return background(move || hhh_core::vault::macos::authorize(ticket)).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = ticket;
        Err("unavailable")
    }
}
#[tauri::command]
async fn reconnect_folder(app: AppHandle) -> Result<Option<String>> {
    background(move || {
        let Some(selection) = app.dialog().file().blocking_pick_folder() else {
            return Ok(None);
        };
        let root = selection.into_path().map_err(|_| "scope")?;
        app.state::<Host>()
            .call(move |p| p.reconnect(root))
            .map(Some)
    })
    .await
}
#[tauri::command]
async fn split_project(app: AppHandle, token: String, revision: u64) -> Result<String> {
    background(move || {
        let host = app.state::<Host>();
        let plan = host.call(move |p| p.prepare_split(token, revision))?;
        let probe = plan.probe();
        host.call(move |p| p.finish_split(plan, probe))
    })
    .await
}
#[tauri::command]
async fn retire_child(app: AppHandle, id: String, revision: u64, reinclude: bool) -> Result<()> {
    background(move || {
        app.state::<Host>()
            .call(move |p| p.retire_child(id, revision, reinclude))
    })
    .await
}
#[tauri::command]
async fn cancel_split(app: AppHandle, token: String) -> Result<()> {
    background(move || app.state::<Host>().call(move |p| p.cancel_split(token))).await
}
#[tauri::command]
async fn choose_folder(app: AppHandle) -> Result<Option<runtime::ChooseResult>> {
    background(move || {
        let Some(selection) = app.dialog().file().blocking_pick_folder() else {
            return Ok(None);
        };
        let root = selection.into_path().map_err(|_| "scope")?;
        app.state::<Host>().call(move |p| p.choose(root)).map(Some)
    })
    .await
}

#[tauri::command]
async fn erase_app_session(app: AppHandle, project: String, session_id: String) -> Result<()> {
    background(move || {
        #[cfg(hhh_online)]
        return online::around_erase(&app, &project, &session_id, erase_session);
        #[cfg(not(hhh_online))]
        erase_session(&app.state::<Host>(), &project, &session_id, &mut || Ok(()))
    })
    .await
}
/// Erases the app recording of a session after checking that it belongs to
/// `project`. `between` runs after that check and before the erase, outside
/// the host thread.
fn erase_session(
    host: &Host,
    project: &str,
    session_id: &str,
    between: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    let (p, id) = (project.to_owned(), session_id.to_owned());
    host.call(move |projects| projects.sessions.preview(&id, &p, None).map(|_| ()))?;
    between()?;
    let id = session_id.to_owned();
    host.call(move |projects| projects.sessions.storage()?.erase(&id))
}
#[tauri::command]
async fn app_icon(key: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || native_icons::read(&key))
        .await
        .ok()
        .flatten()
}
#[tauri::command]
async fn list_app_sessions(
    app: AppHandle,
    before: Option<String>,
    project: String,
    row: Option<i64>,
) -> Result<serde_json::Value> {
    background(move || {
        app.state::<Host>()
            .call(move |p| p.sessions.list(&project, row, before.as_deref()))
    })
    .await
}
#[tauri::command]
async fn preview_session_apps(
    app: AppHandle,
    project: String,
    session_id: String,
    row: Option<i64>,
) -> Result<serde_json::Value> {
    background(move || {
        app.state::<Host>()
            .call(move |p| p.sessions.preview(&session_id, &project, row))
    })
    .await
}
#[tauri::command]
async fn set_app_recording_preference(app: AppHandle, mode: String) -> Result<()> {
    background(move || app.state::<Host>().call(move |p| p.set_preference(&mode))).await
}
#[tauri::command]
async fn stop_session_apps(app: AppHandle, project_id: String) -> Result<()> {
    background(move || {
        app.state::<Host>()
            .call(move |p| p.stop_session_apps(&project_id))
    })
    .await
}
#[tauri::command]
async fn start_tracking(
    apps: Option<app_sessions::consent::Choice>,
    app: AppHandle,
    id: String,
    exclusions: Option<Vec<std::path::PathBuf>>,
    plan: Option<record_options::Plan>,
) -> Result<()> {
    background(move || {
        if let Some(plan) = plan {
            let account = plan.validate(&app, &id, None)?;
            let current = app.clone();
            return app.state::<Host>().call(move |p| {
                record_options::check(&current, &plan.owner)?;
                p.begin_with_options(
                    &id,
                    &exclusions.unwrap_or_default(),
                    &account,
                    plan.scope_revision,
                    plan.revision,
                    plan.options,
                )?;
                if plan.token.is_some() {
                    p.bind_window_request(&id, plan.request, plan.scope_revision)?;
                }
                Ok(())
            });
        }
        app.state::<Host>()
            .call(move |p| p.begin(&id, &exclusions.unwrap_or_default(), apps))
    })
    .await
}

#[tauri::command]
async fn pause_tracking(app: AppHandle, id: String, session: Option<String>) -> Result<()> {
    background(move || {
        app.state::<Host>().call(move |p| {
            if let Some(sid) = session {
                p.action(&id, "pause", Some(&sid), None, None)
            } else {
                p.change(&id, journal::Phase::Manual, now_ms(), false)
            }
        })
    })
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn work_action(
    app: AppHandle,
    id: String,
    kind: String,
    session: Option<String>,
    title: Option<String>,
    settings: Option<journal::Settings>,
    apps: Option<app_sessions::consent::Choice>,
    plan: Option<record_options::Plan>,
) -> Result<()> {
    background(move || {
        if let Some(plan) = plan {
            if kind != "resume" {
                return Err("invalid");
            }
            let session = session.ok_or("session")?;
            let account = plan.validate(&app, &id, Some(&session))?;
            let current = app.clone();
            return app.state::<Host>().call(move |p| {
                record_options::check(&current, &plan.owner)?;
                p.resume_with_options(
                    &id,
                    &session,
                    &account,
                    plan.scope_revision,
                    plan.revision,
                    plan.options,
                )?;
                if plan.token.is_some() {
                    p.bind_window_request(&id, plan.request, plan.scope_revision)?;
                }
                Ok(())
            });
        }
        app.state::<Host>()
            .call(move |p| p.work_action(&id, &kind, session.as_deref(), title, settings, apps))
    })
    .await
}
#[tauri::command]
async fn work_history(
    app: AppHandle,
    id: String,
    retry_media: Option<bool>,
) -> Result<Vec<serde_json::Value>> {
    background(move || {
        let project = id.clone();
        let (sessions, db) = app.state::<Host>().call(move |p| {
            let sessions: Vec<journal::Session> = p
                .journal
                .history
                .iter()
                .filter(|s| s.project == id)
                .cloned()
                .collect();
            Ok((sessions, p.history_database(&id).ok()))
        })?;
        let media = app.state::<media::service::Service>();
        // A build that records windows lists each session's runs, so the
        // screen shows the timeline even for file-only sessions. A busy
        // media thread must not hold up the first page of file history.
        // Let a background retry wait longer, especially for large projects.
        let media_enabled = db.is_some() && media.running();
        let wait_ms = if retry_media == Some(true) { 5000 } else { 500 };
        let runs = match db {
            Some(db) if media.running() => {
                let ids: Vec<String> = sessions.iter().map(|s| s.id.clone()).collect();
                media
                    .call_timeout(std::time::Duration::from_millis(wait_ms), move |m| {
                        Ok(ids
                            .iter()
                            .map(|s| m.runs(&project, s, &db))
                            .collect::<Vec<_>>())
                    })
                    .ok()
            }
            _ => None,
        };
        sessions
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let mut value = serde_json::to_value(s).map_err(|_| "journal")?;
                if let Some(runs) = &runs {
                    value["media"] = serde_json::json!(runs.get(i).cloned().unwrap_or_default());
                } else if media_enabled {
                    // The timeline reads its own pages, independently of this list.
                    value["media"] = serde_json::json!([]);
                    value["mediaPending"] = serde_json::Value::Bool(true);
                }
                Ok(value)
            })
            .collect()
    })
    .await
}
#[tauri::command]
async fn set_autostart(app: AppHandle, enabled: bool) -> Result<()> {
    background(move || {
        let launch = app.autolaunch();
        if enabled {
            launch.enable()
        } else {
            launch.disable()
        }
        .map_err(|_| "autostart")
    })
    .await
}

#[tauri::command]
async fn export_record(app: AppHandle, id: String, row_id: i64) -> Result<()> {
    background(move || {
        let bytes = app.state::<Host>().call(move |p| p.export(&id, row_id))?;
        let Some(selection) = app
            .dialog()
            .file()
            .add_filter("JSON", &["json"])
            .set_file_name("record.json")
            .blocking_save_file()
        else {
            return Ok(());
        };
        write_export(&selection.into_path().map_err(|_| "scope")?, &bytes)
    })
    .await
}

#[tauri::command]
async fn import_history(
    app: AppHandle,
    mut input: runtime::HistoryCommand,
) -> Result<serde_json::Value> {
    background(move || {
        if input.kind == "pick" {
            let extensions: Vec<_> = hhh_core::registry::supported_formats()
                .iter()
                .map(|rule| rule.extension)
                .collect();
            if let Some(file) = app
                .dialog()
                .file()
                .add_filter(shell::file_label(), &extensions)
                .blocking_pick_file()
            {
                input.picked = Some(file.into_path().map_err(|_| "scope")?);
            } else {
                input.kind = "status".into();
            }
        }
        app.state::<Host>().call(move |p| p.import(input))
    })
    .await
}

#[cfg(all(target_os = "macos", feature = "screen-recording"))]
fn recording_title(seconds: u64) -> String {
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    if minutes < 60 {
        format!("🔴 {minutes:02}:{seconds:02}")
    } else {
        format!("🔴 {}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
    }
}

#[cfg(all(test, target_os = "macos", feature = "screen-recording"))]
#[test]
fn menu_bar_elapsed_time() {
    assert_eq!(recording_title(0), "🔴 00:00");
    assert_eq!(recording_title(3599), "🔴 59:59");
    assert_eq!(recording_title(3601), "🔴 1:00:01");
}

fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Tests resolve paths and credentials only under the test edition, and only
/// in a process whose home and local data folders are temporary. The global
/// edition would otherwise send every later path in this process to the real
/// home directory.
#[cfg(test)]
fn test_edition() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    for name in ["HOME", "LOCALAPPDATA"] {
        let dir = std::env::var_os(name).map(std::path::PathBuf::from);
        let dir = dir.and_then(|dir| dir.canonicalize().ok());
        assert!(
            dir.is_some_and(|dir| dir.starts_with(&temp)),
            "{name} must be a temporary folder"
        );
    }
    hhh_core::edition::install(hhh_core::edition::TEST).unwrap();
}

/// The edition `main` installs before calling [`run`].
#[cfg(not(hhh_online))]
pub fn edition() -> hhh_core::edition::Edition {
    hhh_edition::edition!()
}
#[cfg(hhh_online)]
pub use online::edition;

/// Answers a command-line request that opens no window, before [`run`].
#[cfg(not(hhh_online))]
pub fn command_line() -> Option<std::process::ExitCode> {
    #[cfg(windows)]
    {
        windows::webview_policy::preflight(std::env::args_os().skip(1))
    }
    #[cfg(not(windows))]
    None
}
#[cfg(hhh_online)]
pub use online::command_line;

/// Every command of the window. Each one still needs a permission in
/// `capabilities`, whichever handler it comes from.
fn commands() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    #[cfg(hhh_online)]
    return online::handler(local_commands());
    #[cfg(not(hhh_online))]
    local_commands()
}

/// The commands every edition has.
fn local_commands() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        shell::set_language,
        shell::window_control,
        state,
        history_storage,
        story::comparison_regions,
        story::comparison_policy,
        story::recording_links,
        story::scene_action,
        pending_page,
        inspect_record,
        activity_host::activity_support,
        activity_host::activity_grant,
        activity_host::activity_revoke,
        activity_host::activity_delete,
        activity_host::activity_reset,
        choose_folder,
        split_project,
        cancel_split,
        retire_child,
        reconnect_folder,
        authorize_keychain,
        set_app_recording_preference,
        stop_session_apps,
        project_files,
        index_report,
        recording_item,
        app_icon,
        list_app_sessions,
        preview_session_apps,
        erase_app_session,
        start_tracking,
        pause_tracking,
        work_action,
        work_history,
        set_autostart,
        export_record,
        report::report_prepare,
        report::report_status,
        report::report_preview,
        report::report_issue,
        report::report_cancel,
        report::report_history,
        report::report_forget,
        report::report_verify,
        import_history,
        media::commands::media_support,
        media::commands::media_status,
        record_options::recording_preferences,
        record_options::recording_remember,
        media::commands::media_prepare,
        media::commands::media_discard,
        media::commands::window_images,
        media::commands::window_image_open,
        media::commands::window_image_delete,
        media::commands::media_pick,
        media::commands::media_start,
        media::commands::media_add,
        media::commands::media_stop,
        media::commands::media_stop_all,
        media::commands::timeline_page,
        media::commands::timeline_link,
        media::commands::media_seek,
        media::commands::media_play,
        media::commands::timelapse_build,
        media::commands::timelapse_cancel,
        media::commands::media_export,
        media::commands::media_delete,
    ]
}

/// Exit status of a build whose bundle identifier is another edition's
/// (`EX_CONFIG` in sysexits.h).
const EDITION_MISMATCH: i32 = 78;

/// The message for a bundle identifier this edition does not accept, or
/// `None` when the build may start. The language preference is not known
/// before the window opens, so the message carries both languages.
fn edition_mismatch(identifier: &str) -> Option<String> {
    if hhh_edition::accepts_identifier(identifier) {
        return None;
    }
    let reason = |tag| {
        shell::native_text(tag, "native.editionMismatch")
            .expect("validated startup message")
            .replace("{name}", hhh_edition::APP_NAME)
            .replace("{identifier}", &format!("{identifier:?}"))
    };
    Some(format!("{}\n\n{}", reason("ko"), reason("en")))
}

/// Stops a build that carries another edition's identity, before any window,
/// plugin or store opens.
fn refuse_to_start(message: String) -> ! {
    eprintln!("hhh: edition_mismatch: {message}");
    // A GUI build has no console, so the user sees the reason here.
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(hhh_edition::APP_NAME)
        .set_description(message)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
    std::process::exit(EDITION_MISMATCH);
}

/// `main` installs the edition before calling this.
pub fn run() {
    let context = tauri::generate_context!();
    if let Some(message) = edition_mismatch(&context.config().identifier) {
        refuse_to_start(message);
    }
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    hhh_core::vault::macos::defer_prompts();
    #[cfg(not(hhh_online))]
    #[cfg(windows)]
    let builder = builder.plugin(
        tauri::plugin::Builder::<tauri::Wry>::new("local-navigation")
            .on_navigation(|_, url| windows::webview_policy::local_page(url))
            .build(),
    );
    builder
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .setup(|app| {
            let (open, quit, stop) = shell::tray_text("ko").ok_or("tray text")?;
            let open = MenuItem::with_id(app, "open", open, true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", quit, true, None::<&str>)?;
            // Only a build that records windows offers to stop them.
            let stop = media::BUILT
                .then(|| MenuItem::with_id(app, "stop_media", stop, true, None::<&str>))
                .transpose()?;
            let menu = match &stop {
                Some(stop) => Menu::with_items(app, &[&open, stop, &quit])?,
                None => Menu::with_items(app, &[&open, &quit])?,
            };
            app.manage(shell::TrayText(open, quit, stop));
            let icon = app
                .default_window_icon()
                .ok_or("missing tray icon")?
                .clone();
            let _tray = TrayIconBuilder::new()
                .icon(icon)
                .tooltip(hhh_edition::APP_NAME)
                .menu(&menu)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show(app),
                    // Closes every window gate at once, with no queue.
                    "stop_media" => app.state::<media::service::Service>().stop_all(),
                    "quit" => {
                        #[cfg(hhh_online)]
                        online::quit(app);
                        app.exit(0);
                    }
                    _ => (),
                })
                .build(app)?;
            let directory = hhh_core::watch::records_folder(
                &app.path().local_data_dir()?,
                hhh_core::edition::current()?,
            );
            // No OS/build has passed the initial lock and continuity gates.
            // A frontend flag, environment value or user grant cannot override this.
            app.manage(activity_host::Host::new(
                None,
                directory.with_file_name("activity.sqlite"),
                service_key,
                activity_reason,
            ));
            // An extension build sets up after the host runs, with the same
            // records folder.
            let media = media::service::launch(&directory)?;
            #[cfg(all(any(windows, target_os = "macos"), feature = "screen-recording"))]
            if media.running() {
                let handle = app.handle().clone();
                media.on_capture(move |seconds, images, video| {
                    #[cfg(target_os = "macos")]
                    let tray = _tray.clone();
                    #[cfg(windows)]
                    let _ = seconds;
                    let menu = handle.state::<shell::TrayText>().2.clone();
                    let _ = handle.run_on_main_thread(move || {
                        #[cfg(target_os = "macos")]
                        let _ = tray.set_title(seconds.map(recording_title));
                        let key = match (images, video) {
                            (true, true) => "native.stopBoth",
                            (true, false) => "native.stopImages",
                            (false, true) => "native.stopVideo",
                            _ => "native.stop",
                        };
                        if let Some(menu) = menu
                            && let Some(label) = shell::native_text(shell::language(), key)
                        {
                            let _ = menu.set_text(label);
                        }
                    });
                })?;
            }
            let link = media.link();
            app.manage(media);
            app.manage(report::Jobs::default());
            app.manage(Host::launch(directory.clone(), link)?);
            #[cfg(hhh_online)]
            online::setup(app, &directory)?;
            let handle = app.handle().clone();
            app.state::<Host>()
                .call(move |p| {
                    p.set_recording_owner(Box::new(move || record_options::identity(&handle)));
                    Ok(())
                })
                .map_err(std::io::Error::other)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && let WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(commands())
        .build(context)
        .expect("failed to launch hhh")
        .run(|app, event| {
            if !matches!(event, tauri::RunEvent::Exit) {
                return;
            }
            // Windows stop first: their gates close before anything waits,
            // and no timelapse starts while the app quits.
            if let Some(media) = app.try_state::<media::service::Service>() {
                media.stop_for_exit();
            }
            if let Some(host) = app.try_state::<Host>() {
                host.shutdown_sessions();
            }
            if let Some(media) = app.try_state::<media::service::Service>() {
                media.shutdown();
            }
        });
}

#[cfg(test)]
#[path = "windows/signals.rs"]
mod windows_signal_replay;

#[cfg(test)]
mod erase_check {
    use super::{Host, erase_session};
    use crate::app_sessions::store::Record;
    use crate::runtime::Projects;
    use hhh_core::app_session::Summary;

    fn host() -> Host {
        Host::serve(|| {
            let mut projects = Projects::default();
            projects.sessions.test_storage();
            let store = projects.sessions.storage().unwrap();
            let record = Record {
                project: "book".into(),
                summary: Summary {
                    end: 5000,
                    ..Default::default()
                },
                ..Default::default()
            };
            store.append("s", 1, &record).unwrap();
            store.seal("s").unwrap();
            projects
        })
    }
    fn kept(host: &Host) -> bool {
        host.call(|projects| projects.sessions.storage()?.verified("s").map(|_| ()))
            .is_ok()
    }

    #[test]
    fn another_project_is_refused_before_the_step_and_the_erase() {
        let host = host();
        let mut steps = 0;
        let result = erase_session(&host, "other", "s", &mut || {
            steps += 1;
            Ok(())
        });
        assert_eq!(result, Err("invalid"));
        assert_eq!(steps, 0);
        assert!(kept(&host));
    }

    #[test]
    fn a_failed_step_keeps_the_session() {
        let host = host();
        assert_eq!(
            erase_session(&host, "book", "s", &mut || Err("step")),
            Err("step")
        );
        assert!(kept(&host));
    }

    #[test]
    fn the_session_is_erased_after_the_check_and_the_step() {
        let host = host();
        let mut steps = 0;
        erase_session(&host, "book", "s", &mut || {
            assert!(kept(&host));
            steps += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(steps, 1);
        assert!(!kept(&host));
    }
}

#[cfg(test)]
mod edition_check {
    use super::edition_mismatch;

    #[test]
    fn the_bundled_identity_starts() {
        // Each edition checks its own config file against `BUNDLE_ID` in
        // crates/edition/tests/identifiers.rs.
        assert_eq!(edition_mismatch(hhh_edition::BUNDLE_ID), None);
    }

    #[test]
    fn another_identity_is_refused_with_a_reason_in_both_languages() {
        let other = "com.example.other";
        let message = edition_mismatch(other).unwrap();
        assert!(message.contains(&format!("{other:?}")), "{message}");
        assert_eq!(
            message.matches(hhh_edition::APP_NAME).count(),
            2,
            "{message}"
        );
        assert!(message.contains("실행할 수 없어요"), "{message}");
        assert!(message.contains("does not belong to"), "{message}");
        assert!(edition_mismatch(&format!("{}.", hhh_edition::BUNDLE_ID)).is_some());
    }
}
