//! Issuance is scoped to one immutable preview. Keep all paths, originals,
//! images and the signing process out of the webview.
#[cfg(test)]
mod job_tests;
mod snapshot;
mod worker;
use crate::{Host, Result, background, now_ms};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use snapshot::Options;
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use tempfile::TempDir;
const FAILED: &str = "report_failed";
const STORAGE: &str = "report_storage";
const STALE: &str = "report_stale";
const MAX: u64 = 512 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Jobs(Mutex<Option<Arc<Job>>>);
struct Job {
    project: String,
    id: String,
    cutoff: u64,
    options: Options,
    dir: TempDir,
    executable: PathBuf,
    cancelled: AtomicBool,
    state: Mutex<Value>,
    lease: Mutex<Option<[u8; 32]>>,
    draft: std::sync::OnceLock<String>,
    operation: Mutex<()>,
}
fn private_dir() -> Result<TempDir> {
    let mut b = tempfile::Builder::new();
    b.prefix("hhh-project-report-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        b.permissions(fs::Permissions::from_mode(0o700));
    }
    b.tempdir().map_err(|_| STORAGE)
}
fn hash(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn reference(value: Option<String>) -> Result<Option<String>> {
    value
        .map(|s| {
            if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(s.to_ascii_lowercase())
            } else {
                Err("report_invalid")
            }
        })
        .transpose()
}
fn stage(path: &Path, data: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(STORAGE)?).map_err(|_| STORAGE)?;
    file.write_all(data)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| STORAGE)?;
    Ok(file)
}
fn save_new(file: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    file.persist_noclobber(path).map_err(|_| STORAGE)?;
    Ok(())
}
fn lease(data: &[u8], policy: &Value) -> [u8; 32] {
    Sha256::new()
        .chain_update(data)
        .chain_update(policy.to_string())
        .finalize()
        .into()
}
impl Job {
    fn live(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) || now_ms().saturating_sub(self.cutoff) > 3600000
        {
            return Err(STALE);
        }
        Ok(())
    }
    fn run(&self, action: &str, input: Vec<u8>) -> Result<Value> {
        self.live()?;
        worker::run(
            &self.executable,
            self.dir.path(),
            action,
            input,
            &self.cancelled,
        )
    }
    fn prepare(&self, app: &AppHandle) -> Result<()> {
        let (bytes, mut summary, _) = snapshot::collect(app, self, None)?;
        *self.lease.lock().map_err(|_| FAILED)? = Some(lease(&bytes, &summary["policy"]));
        summary.as_object_mut().ok_or(FAILED)?.remove("policy");
        *self.state.lock().map_err(|_| FAILED)? = json!({"stage":"rendering"});
        let pages = self.run("render", bytes)?["pages"]
            .as_u64()
            .filter(|&p| p > 0)
            .ok_or(FAILED)?;
        let draft = self.dir.path().join("draft.pdf");
        self.draft
            .set(hash(&read_pdf(&draft)?))
            .map_err(|_| FAILED)?;
        summary["byteLength"] = json!(draft.metadata().map_err(|_| STORAGE)?.len());
        *self.state.lock().map_err(|_| FAILED)? =
            json!({"stage":"ready","pages":pages,"summary":summary});
        Ok(())
    }
    fn pages(&self) -> Result<u64> {
        self.state.lock().map_err(|_| FAILED)?["pages"]
            .as_u64()
            .ok_or("report_busy")
    }
}
fn find(app: &AppHandle, id: &str) -> Result<Arc<Job>> {
    let job = app
        .state::<Jobs>()
        .0
        .lock()
        .map_err(|_| FAILED)?
        .as_ref()
        .filter(|j| j.id == id)
        .cloned()
        .ok_or(STALE)?;
    job.live()?;
    Ok(job)
}
fn discard(app: &AppHandle, id: &str) -> Result<()> {
    let jobs = app.state::<Jobs>();
    let mut slot = jobs.0.lock().map_err(|_| FAILED)?;
    if slot.as_ref().is_some_and(|j| j.id == id)
        && let Some(job) = slot.take()
    {
        job.cancelled.store(true, Ordering::Release);
    }
    Ok(())
}
#[tauri::command]
pub(crate) fn report_prepare(
    app: AppHandle,
    project_id: String,
    options: Options,
) -> Result<String> {
    options.validate()?;
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| FAILED)?;
    let id = URL_SAFE_NO_PAD.encode(random);
    let job = Arc::new(Job {
        project: project_id,
        id: id.clone(),
        cutoff: now_ms(),
        options,
        dir: private_dir()?,
        executable: worker::executable(&app)?,
        cancelled: AtomicBool::new(false),
        state: Mutex::new(json!({"stage":"collecting"})),
        lease: Mutex::new(None),
        draft: std::sync::OnceLock::new(),
        operation: Mutex::new(()),
    });
    {
        let jobs = app.state::<Jobs>();
        let mut slot = jobs.0.lock().map_err(|_| FAILED)?;
        if slot.as_ref().is_some_and(|j| {
            j.live().is_ok() && j.state.lock().is_ok_and(|s| s["stage"] != "failed")
        }) {
            return Err("report_busy");
        }
        *slot = Some(job.clone());
    }
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = job.prepare(&app)
            && let Ok(mut state) = job.state.lock()
        {
            *state = json!({"stage":"failed","error":if e.starts_with("report_"){e}else{STORAGE}});
        }
    });
    Ok(id)
}
#[tauri::command]
pub(crate) fn report_status(app: AppHandle, job_id: String) -> Result<Value> {
    Ok(find(&app, &job_id)?
        .state
        .lock()
        .map_err(|_| FAILED)?
        .clone())
}
#[tauri::command]
pub(crate) fn report_cancel(app: AppHandle, job_id: String) -> Result<()> {
    discard(&app, &job_id)
}
#[tauri::command]
pub(crate) async fn report_preview(app: AppHandle, job_id: String, page: u64) -> Result<String> {
    background(move || {
        let job = find(&app, &job_id)?;
        if page == 0 || page > job.pages()? {
            return Err("report_invalid");
        }
        let png = job.run("preview", json!({"page":page}).to_string().into_bytes())?;
        Ok(format!(
            "data:image/png;base64,{}",
            png["image"].as_str().ok_or(FAILED)?
        ))
    })
    .await
}

#[tauri::command]
pub(crate) async fn report_issue(app: AppHandle, job_id: String) -> Result<Option<Value>> {
    background(move || issue(app, job_id)).await
}
fn issue(app: AppHandle, job_id: String) -> Result<Option<Value>> {
    let job = find(&app, &job_id)?;
    let _guard = job.operation.try_lock().map_err(|_| "report_busy")?;
    let pages = job.pages()?;
    let Some(selected) = app
        .dialog()
        .file()
        .add_filter("PDF", &["pdf"])
        .set_file_name("project-record.pdf")
        .blocking_save_file()
    else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(|_| STORAGE)?;
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        || path.symlink_metadata().is_ok()
    {
        return Err(STORAGE);
    }
    let parent = path
        .parent()
        .ok_or(STORAGE)?
        .canonicalize()
        .map_err(|_| STORAGE)?;
    let path = parent.join(path.file_name().ok_or(STORAGE)?);
    let draft = read_pdf(&job.dir.path().join("draft.pdf"))?;
    if job.draft.get() != Some(&hash(&draft)) {
        return Err(STALE);
    }
    let signed = job.dir.path().join("signed.pdf");
    if !signed.exists() && job.run("sign", b"{}".to_vec())?["ok"] != true {
        return Err(FAILED);
    }
    let data = read_pdf(&signed)?;
    if !data.starts_with(&draft) {
        return Err(STALE);
    }
    drop(draft);
    let digest = hash(&data);
    let checked = job.run("verify", b"{}".to_vec())?;
    if checked["signature"] != "intact"
        || checked["attachment"] != "match"
        || checked["reportId"] != job.id
        || hash(&read_pdf(&signed)?) != digest
    {
        return Err(FAILED);
    }
    let check = (job.project.clone(), parent.clone());
    app.state::<Host>()
        .call(move |p| p.report_check(&check.0, Some(&check.1)))?;
    let (bytes, summary, guard) = snapshot::collect(&app, &job, Some(parent.clone()))?;
    if *job.lease.lock().map_err(|_| FAILED)? != Some(lease(&bytes, &summary["policy"])) {
        return Err(STALE);
    }
    drop(bytes);
    let id = job.project.clone();
    let mut receipt = json!({"reportId":job.id,"sha256":digest,"cutoffMs":job.cutoff,"issuedMs":job.cutoff,"pages":pages,"byteLength":data.len()});
    let record = receipt.clone();
    let frozen = job.clone();
    let saved = app.state::<Host>().call(move |p| {
        p.report_check(&id, Some(&parent))?;
        frozen.live()?;
        if parent.canonicalize().map_err(|_| STORAGE)? != parent {
            return Err(STORAGE);
        }
        guard.finish(p, &id, || {
            let staged = stage(&path, &data)?;
            frozen.live()?;
            save_new(staged, &path)
        })?;
        frozen.cancelled.store(true, Ordering::Release);
        Ok(p.store()
            .and_then(|s| {
                let mut history = s.report_log(&id)?;
                history.insert(0, record);
                s.save_report_log(&id, &history)
            })
            .is_ok())
    })?;
    discard(&app, &job_id)?;
    receipt["saved"] = json!(saved);
    Ok(Some(receipt))
}

#[tauri::command]
pub(crate) async fn report_history(app: AppHandle, project_id: String) -> Result<Vec<Value>> {
    background(move || {
        app.state::<Host>().call(move |p| {
            p.history_database(&project_id)?;
            let mut log = p.store()?.report_log(&project_id)?;
            for item in &mut log {
                if let Some(fields) = item.as_object_mut() {
                    fields.remove("registrations");
                }
            }
            Ok(log)
        })
    })
    .await
}
#[tauri::command]
pub(crate) async fn report_forget(
    app: AppHandle,
    project_id: String,
    report_id: String,
) -> Result<()> {
    background(move || {
        app.state::<Host>().call(move |p| {
            p.history_database(&project_id)?;
            let store = p.store()?;
            let mut rows = store.report_log(&project_id)?;
            rows.retain(|v| v["reportId"] != report_id);
            store.save_report_log(&project_id, &rows)
        })
    })
    .await
}

fn read_pdf(path: &Path) -> Result<Vec<u8>> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(STORAGE);
    }
    let f = File::open(path).map_err(|_| STORAGE)?;
    let len = f.metadata().map_err(|_| STORAGE)?.len();
    if len > MAX {
        return Err("report_limit");
    }
    let mut data = Vec::new();
    (&f).take(MAX + 1)
        .read_to_end(&mut data)
        .map_err(|_| STORAGE)?;
    if data.len() as u64 != len || hhh_core::export::digest(&f)? != hash(&data) {
        return Err(STALE);
    }
    Ok(data)
}
#[cfg(hhh_online)]
pub(crate) fn qr(app: &AppHandle, text: &str) -> Result<String> {
    let dir = private_dir()?;
    let image = worker::run(
        &worker::executable(app)?,
        dir.path(),
        "qr",
        json!({"text":text}).to_string().into_bytes(),
        &AtomicBool::new(false),
    )?;
    Ok(format!(
        "data:image/png;base64,{}",
        image["image"].as_str().ok_or(FAILED)?
    ))
}
pub(crate) fn verify_selected(app: &AppHandle, expected: Option<String>) -> Result<Option<Value>> {
    let expected = reference(expected)?;
    let Some(selected) = app
        .dialog()
        .file()
        .add_filter("PDF", &["pdf"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(|_| STORAGE)?;
    let data = read_pdf(&path)?;
    let sha = hash(&data);
    let dir = private_dir()?;
    fs::write(dir.path().join("signed.pdf"), &data).map_err(|_| STORAGE)?;
    let mut result = worker::run(
        &worker::executable(app)?,
        dir.path(),
        "verify",
        b"{}".to_vec(),
        &AtomicBool::new(false),
    )?;
    if hash(&read_pdf(&path)?) != sha {
        return Err(STALE);
    }
    result["comparison"] = json!(match expected {
        Some(s) if s == sha => "match",
        Some(_) => "different",
        None => "no_reference",
    });
    result["sha256"] = json!(sha);
    result["byteLength"] = json!(data.len());
    Ok(Some(result))
}
#[tauri::command]
pub(crate) async fn report_verify(
    app: AppHandle,
    expected_sha256: Option<String>,
) -> Result<Option<Value>> {
    background(move || verify_selected(&app, expected_sha256)).await
}
