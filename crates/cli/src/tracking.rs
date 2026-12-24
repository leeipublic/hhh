use super::{USAGE, next_path};
use hhh_core::watch::{Tracker, database_path, history};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

fn portable(row: &serde_json::Value) -> serde_json::Value {
    let mut record = row["record"].clone();
    hhh_core::project_record::omit_private_time(&mut record["observation"]);
    record
}
#[cfg(test)]
#[test]
fn history_excludes_editor_time() {
    let row = serde_json::json!({"record":{"observation":{"format":"kra","metrics":{"editor_seconds":11},"changes":{"composite_changed":false}}}});
    let output = portable(&row);
    assert!(!output.to_string().contains("editor_seconds"));
    assert_eq!(output["observation"]["changes"]["composite_changed"], false);
}
pub fn run(
    command: &str,
    mut args: impl Iterator<Item = OsString>,
) -> Result<ExitCode, &'static str> {
    let root = std::path::absolute(next_path(&mut args)?).map_err(|_| "scope")?;
    let mut output = io::stdout().lock();
    if command == "history" {
        if args.next().is_some() {
            return Err(USAGE);
        }
        for row in history(&root)? {
            writeln!(output, "{}", portable(&row)).map_err(|_| "output")?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut exclusions = vec![];
    while let Some(flag) = args.next() {
        if flag != "--exclude" {
            return Err(USAGE);
        }
        exclusions.push(next_path(&mut args)?)
    }
    hhh_core::watch::run_observer(|| observe(&root, &exclusions, &mut output))
}

fn observe(
    root: &Path,
    exclusions: &[PathBuf],
    output: &mut impl Write,
) -> Result<ExitCode, &'static str> {
    let mut t = Tracker::start(root, &database_path(root)?, exclusions)?;
    eprintln!("Tracking supported local files. Ctrl+C to stop.");
    let mut reported = Coverage::default();
    loop {
        let saves = t.tick_batch(Duration::from_millis(250))?;
        if !saves.is_empty() {
            let rows = t.rows()?;
            for row in rows
                .iter()
                .filter(|row| saves.iter().any(|saved| row["id"] == saved.row))
            {
                writeln!(output, "{}", portable(row)).map_err(|_| "output")?;
            }
            output.flush().map_err(|_| "output")?;
        }
        let current = Coverage::of(&t);
        if current != reported {
            for line in current.lines() {
                eprintln!("{line}");
            }
            reported = current;
        }
    }
}

/// Files that were skipped and problems with the folder check, reported apart
/// so a folder problem is not counted as a file.
#[derive(Default, PartialEq, Debug)]
struct Coverage {
    files: Vec<&'static str>,
    unreadable: usize,
    examples: Vec<std::path::PathBuf>,
    pass: Vec<&'static str>,
}
impl Coverage {
    fn of(t: &Tracker) -> Self {
        let unreadable = t.unreadable();
        Self {
            files: t.file_issues(),
            unreadable: unreadable.total,
            examples: unreadable.files,
            pass: t.pass_issues(),
        }
    }
    fn lines(&self) -> Vec<String> {
        let mut lines = vec![];
        let skipped = self.files.len() + self.unreadable;
        if let Some(reason) = self.files.first().copied().or(
            // Only unreadable documents remain.
            (self.unreadable > 0).then_some("unreadable"),
        ) {
            lines.push(format!("Skipped {skipped} file(s): {reason}"));
        }
        for path in &self.examples {
            lines.push(format!("  Couldn't open {}", path.display()));
        }
        if let Some(reason) = self.pass.first() {
            lines.push(format!("Folder check incomplete: {reason}"));
        }
        lines
    }
}
#[cfg(test)]
#[test]
fn skipped_count_includes_only_files() {
    let folder = Coverage {
        pass: vec!["folder_unavailable"],
        ..Default::default()
    };
    assert_eq!(
        folder.lines(),
        ["Folder check incomplete: folder_unavailable"]
    );
    let mixed = Coverage {
        files: vec!["damaged"],
        unreadable: 4,
        examples: vec!["a.docx".into()],
        pass: vec![],
    };
    assert_eq!(
        mixed.lines(),
        ["Skipped 5 file(s): damaged", "  Couldn't open a.docx"]
    );
    let only = Coverage {
        unreadable: 2,
        pass: vec!["unopenable"],
        ..Default::default()
    };
    assert_eq!(
        only.lines(),
        [
            "Skipped 2 file(s): unreadable",
            "Folder check incomplete: unopenable"
        ]
    );
}
