//! The UI supplies no executable, file path, environment or worker command.
use super::*;
use std::{
    process::{Command, Stdio},
    thread,
    time::Instant,
};
pub(super) fn executable(app: &AppHandle) -> Result<PathBuf> {
    let name = if cfg!(windows) {
        "hhh-report.exe"
    } else {
        "hhh-report"
    };
    let path = app
        .path()
        .resource_dir()
        .map_err(|_| "report_unavailable")?
        .join("project-report")
        .join(name);
    #[cfg(debug_assertions)]
    let path = if !path.is_file() {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/project-report")
            .join(name)
    } else {
        path
    };
    if !path.is_file() {
        return Err("report_unavailable");
    }
    Ok(path)
}
pub(super) fn run(
    executable: &Path,
    dir: &Path,
    command: &str,
    input: Vec<u8>,
    cancel: &AtomicBool,
) -> Result<Value> {
    if input.len() > 400 * 1024 * 1024 {
        return Err("report_limit");
    }
    let mut cmd = Command::new(executable);
    cmd.arg(command)
        .current_dir(dir)
        .env_clear()
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
        if let Some(root) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", root);
        }
    }
    let mut child = cmd.spawn().map_err(|_| "report_unavailable")?;
    let mut stdin = child.stdin.take().ok_or(FAILED)?;
    let stdout = child.stdout.take().ok_or(FAILED)?;
    let writer = thread::spawn(move || stdin.write_all(&input));
    let reader = thread::spawn(move || {
        let mut buf = vec![];
        stdout
            .take(12 * 1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map(|_| buf)
    });
    let start = Instant::now();
    let result = loop {
        if cancel.load(Ordering::Acquire) {
            break Err("report_stale");
        }
        if start.elapsed() > Duration::from_secs(180) {
            break Err("report_timeout");
        }
        match child.try_wait() {
            Ok(Some(s)) if s.success() => break Ok(()),
            Ok(None) => thread::sleep(Duration::from_millis(30)),
            _ => break Err(FAILED),
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let wrote = writer.join();
    let read = reader.join();
    result?;
    wrote.map_err(|_| FAILED)?.map_err(|_| FAILED)?;
    serde_json::from_slice(&read.map_err(|_| FAILED)?.map_err(|_| FAILED)?).map_err(|_| FAILED)
}
