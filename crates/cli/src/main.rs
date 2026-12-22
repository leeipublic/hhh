mod tracking;
use hhh_core::export::{create, verify};
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
hhh watch folder [--exclude relative_path ...]
hhh history folder
hhh inspect absolute_folder relative_current [--before relative_previous]
본 제품은 한컴의 HWP 문서 파일(.hwp) 공개 문서를 참고하여 개발하였습니다.
hhh inspect absolute_godot_project relative_scene --references
hhh inspect absolute_folder work-v3.docx --candidates work-v1.docx work-v2.docx ...
hhh export --after draft.docx [--before prior.docx] [--include-fingerprint]
hhh verify record.json [--file delivery] [--after draft.docx [--before prior.docx]]

--include-fingerprint lets anyone check a candidate copy against the exported SHA-256.
Exit 0 if no item mismatches (including insufficient or unsupported evidence), 1 for mismatch, 2 for errors.";
const MAX_RECORD: usize = 128 * 1024;
const READ_ERROR: &str = "cannot read local input";

fn main() -> ExitCode {
    // Before any thread or store access. The CLI and the desktop app of one
    // edition share records and credentials.
    if let Err(message) = hhh_core::edition::install(hhh_edition::edition!()) {
        eprintln!("hhh: {message}");
        return ExitCode::from(2);
    }
    if let Some(exit) = hhh_core::reader::start() {
        return exit;
    }
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("hhh: {message}");
            ExitCode::from(2)
        }
    }
}

fn next_path(args: &mut impl Iterator<Item = OsString>) -> Result<PathBuf, &'static str> {
    let value = args.next().ok_or(USAGE)?;
    if value.is_empty() || value.as_encoded_bytes().starts_with(b"--") {
        return Err(USAGE);
    }
    Ok(value.into())
}

fn run() -> Result<ExitCode, &'static str> {
    let mut args = env::args_os().skip(1);
    let record = match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some(action @ ("watch" | "history")) => return tracking::run(action, args),
        Some("inspect") => {
            let root = next_path(&mut args)?;
            let current = next_path(&mut args)?;
            let mut references = false;
            let mut candidates = Vec::new();
            let previous = match args.next() {
                Some(flag) if flag == "--candidates" => {
                    candidates.push(next_path(&mut args)?);
                    for path in args.by_ref() {
                        if candidates.len() >= 32
                            || path.is_empty()
                            || path.as_encoded_bytes().starts_with(b"--")
                        {
                            return Err(USAGE);
                        }
                        candidates.push(PathBuf::from(path));
                    }
                    None
                }
                Some(flag) if flag == "--references" => {
                    references = true;
                    None
                }
                Some(flag) if flag == "--before" => Some(next_path(&mut args)?),
                None => None,
                _ => return Err(USAGE),
            };
            if args.next().is_some() {
                return Err(USAGE);
            }
            let scope = hhh_core::scope::Scope::new(&root, &[])?;
            // This CLI process has no other jobs. On deadline exit without
            // waiting for a stuck decoder or publishing a partial report.
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .spawn(move || {
                    let _ = tx.send(if !candidates.is_empty() {
                        hhh_core::reader::details::suggest(&scope, &current, &candidates)
                    } else if references {
                        hhh_core::reader::details::references(&scope, &current)
                    } else {
                        hhh_core::reader::details::inspect(&scope, &current, previous.as_deref())
                    });
                })
                .map_err(|_| "unavailable")?;
            let report = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .map_err(|_| "limited")??;
            writeln!(io::stdout().lock(), "{report}").map_err(|_| "cannot write output")?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("export") => None,
        Some("verify") => Some(next_path(&mut args)?),
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        _ => return Err(USAGE),
    };

    let (mut before, mut after, mut file) = (None, None, None);
    let mut fingerprint = false;
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--before") if before.is_none() => before = Some(next_path(&mut args)?),
            Some("--after") if after.is_none() => after = Some(next_path(&mut args)?),
            Some("--file") if record.is_some() && file.is_none() => {
                file = Some(next_path(&mut args)?)
            }
            Some("--include-fingerprint") if record.is_none() && !fingerprint => fingerprint = true,
            _ => return Err(USAGE),
        }
    }
    if after.is_none() && (record.is_none() || before.is_some()) {
        return Err(USAGE);
    }

    let before = before.as_deref().map(open_docx).transpose()?;
    let after = after.as_deref().map(open_docx).transpose()?;
    let (value, code) = if let Some(path) = record {
        let mut raw = Vec::new();
        open_local(&path)?
            .take((MAX_RECORD + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|_| READ_ERROR)?;
        if raw.len() > MAX_RECORD {
            return Err("record exceeds 128 KiB");
        }
        let file = file.as_deref().map(open_local).transpose()?;
        let report = verify(&raw, file.as_ref(), before.as_ref(), after.as_ref())?;
        let fields = report.as_object().ok_or("invalid verification report")?;
        let mismatch = fields.values().any(|status| status == "mismatch");
        (report, ExitCode::from(u8::from(mismatch)))
    } else {
        let record = create(before.as_ref(), after.as_ref().ok_or(USAGE)?, fingerprint)?;
        (record, ExitCode::SUCCESS)
    };
    writeln!(io::stdout().lock(), "{value}").map_err(|_| "cannot write output")?;
    Ok(code)
}

fn open_docx(path: &Path) -> Result<File, &'static str> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
    {
        return Err("expected a DOCX input");
    }
    open_local(path)
}

fn open_local(path: &Path) -> Result<File, &'static str> {
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err(READ_ERROR);
        }
    }
    if !path.symlink_metadata().map_err(|_| READ_ERROR)?.is_file() {
        return Err(READ_ERROR);
    }
    File::open(path).map_err(|_| READ_ERROR)
}
