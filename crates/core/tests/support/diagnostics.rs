//! Opt-in archived QA only. Copy just the approved numbered inputs to an
//! isolated grant. Emit per-format totals, never file names or fingerprints.
use super::*;
use hhh_core::{reader::details, registry::supported_formats};
use std::{collections::BTreeMap, path::Path};

pub fn replay(source: PathBuf) {
    let source = Scope::new(&source.canonicalize().unwrap(), &[]).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("approved");
    fs::create_dir(&root).unwrap();
    for rule in supported_formats() {
        for i in 0..3 {
            for v in 0..3 {
                let name = format!("{i}{v}.{}", rule.extension);
                let mut input = source.open(&source.root().join(&name)).unwrap().file;
                let mut output = fs::File::create(root.join(name)).unwrap();
                std::io::copy(&mut input, &mut output).unwrap();
            }
        }
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let mut tracker = Tracker::with_key(&root, &base.join("db"), &[], KEY).unwrap();
    tracker.reconcile().unwrap();
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 117);
    for rule in supported_formats() {
        let ext = rule.extension;
        let start = Instant::now();
        let mut counts = BTreeMap::<&str, u32>::new();
        for i in 0..3 {
            for v in 0..3 {
                let name = format!("{i}{v}.{ext}");
                let row = rows.iter().find(|row| row["relative"] == name).unwrap();
                if rule.version_only {
                    assert!(row["record"]["observation"]["metrics"].is_null());
                }
                let id = row["id"].as_i64().unwrap();
                let task = tracker.inspection(&name, id).unwrap();
                let report = task.analyze().unwrap_or_else(|e| panic!("{ext} {e}"));
                tracker.verify_inspection(&task, id).unwrap();
                let direct = details::inspect(&scope, Path::new(&name), None).unwrap();
                assert_eq!(report, direct);
                *counts.entry("reports").or_default() += 1u32;
                for limit in report["limits"].as_array().unwrap() {
                    let code = limit.as_str().unwrap();
                    *counts
                        .entry(match code {
                            "format_unconfirmed" => "unconfirmed",
                            "encoded_samples_only" => "samples",
                            "paragraph_alignment_unavailable" => "unaligned",
                            "part_details_unavailable" => "parts_unavailable",
                            "sample_comparison_unavailable" => "samples_unavailable",
                            "container_unavailable" | "directory_unavailable" => {
                                "container_unavailable"
                            }
                            _ => "other_limit",
                        })
                        .or_default() += 1;
                }
                if v > 0 {
                    let previous = format!("{i}{}.{ext}", v - 1);
                    let pair =
                        details::inspect(&scope, Path::new(&name), Some(Path::new(&previous)))
                            .unwrap();
                    assert_eq!(pair["metrics"], report["metrics"]);
                    let changes = pair["changes"].as_object().unwrap();
                    let outcome = if changes.is_empty() {
                        "no_delta_fields"
                    } else {
                        "with_delta_fields"
                    };
                    *counts.entry(outcome).or_default() += 1;
                }
            }
        }
        println!(
            "{ext} {counts:?} elapsed_ms={}",
            start.elapsed().as_millis()
        );
    }
    assert_eq!(rows, tracker.rows().unwrap());
}
