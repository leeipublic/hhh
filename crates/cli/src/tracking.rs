use super::{USAGE, next_path};
use hhh_core::watch::{Tracker, database_path, history};
use std::{
    ffi::OsString,
    io::{self, Write},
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
    let mut t = Tracker::start(&root, &database_path(&root)?, &exclusions)?;
    eprintln!("Tracking supported local files. Ctrl+C to stop.");
    let mut last = None;
    let mut issues = vec![];
    loop {
        t.tick(Duration::from_millis(250))?;
        if t.last_insert != last {
            last = t.last_insert;
            if let Some(row) = t.rows()?.last() {
                writeln!(output, "{}", portable(row)).map_err(|_| "output")?;
                output.flush().map_err(|_| "output")?;
            }
        }
        let current = t.issues();
        if current != issues {
            if let Some(reason) = current.first() {
                eprintln!("Skipped {} file(s): {reason}", current.len());
            }
            issues = current;
        }
    }
}
