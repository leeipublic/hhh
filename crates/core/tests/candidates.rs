//! Independent synthetic labels, never emitted to the store.
#[path = "support/history_candidates.rs"]
mod candidates;
#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;

use candidates::{Group, Index, Version, features};
use hhh_core::{docx::read_docx, import::ImportBatch, scope::Scope, store::Store};
use std::{collections::HashMap, fs};

fn group(work: u32) -> Group {
    Group {
        owner: 1,
        grant: 1,
        epoch: 1,
        work,
        format: "docx",
    }
}

#[test]
fn recommendations_are_local_and_never_confirmed_automatically() {
    // Explicit version labels and independent chronology supplied by the QA
    // manifest. A date by itself never makes a candidate eligible.
    let versions = [1, 2, 3, 4, 4, 5, 6, 7, 1, 2];
    let days = [1, 2, 3, 4, 4, 5, 4, 7, 1, 2];
    let parent = [
        None,
        Some(0),
        Some(1),
        Some(2),
        Some(2),
        Some(3),
        None,
        None,
        None,
        None,
    ];
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("approved");
    let db = dir.path().join("history.sqlite");
    let mut labels = HashMap::new();
    for work in 0..13 {
        let group = root.join(format!("group{work}"));
        fs::create_dir_all(&group).unwrap();
        for i in 0..10 {
            let path = group.join(format!("draft{i}.docx"));
            let content = match i {
                6 => "stage forest tree branch wind".to_owned(),
                7 => "stage forest tree branch wind sky".to_owned(),
                8 | 9 => "same template text and cover".to_owned(),
                _ => format!(
                    "scene{work} story moon water leaf {}",
                    ["light", "night", "sky", "blue", "red", "snow"][i]
                ),
            };
            fixture::write_docx(&path, &content, &format!("synthetic{i}"));
            labels.insert(path, (work, i));
        }
    }
    let scope = Scope::new(&root, &[]).unwrap();
    let id = scope.root_identity().unwrap();
    let mut batch = ImportBatch::open(&root, &db, [1; 32], &[], &id).unwrap();
    while batch.step().unwrap() {}
    assert_eq!(batch.report.new_versions, 130);
    let store = Store::open(&db, &root, [1; 32]).unwrap();
    let rows = store.rows().unwrap();
    let mut evidence = Vec::new();
    let mut truth = HashMap::new();
    let mut positions = HashMap::new();
    for row in &rows {
        let path = root.join(row["relative"].as_str().unwrap());
        let (work, i) = labels[&path];
        let body = read_docx(&scope.open(&path).unwrap().file).unwrap().body;
        let row_id = row["id"].as_u64().unwrap();
        let mut g = group(work);
        if i >= 8 {
            g.work += 13;
        }
        evidence.push(Version {
            id: row_id,
            group: g,
            ordinal: versions[i],
            day: days[i],
            features: features(&[1; 32], &body).unwrap(),
        });
        truth.insert(row_id, parent[i].map(|n| (work, n)));
        positions.insert((work, i), row_id);
    }
    let index = Index::new(&evidence);
    let (mut correct, mut wrong, mut abstained, mut missed) = (0, 0, 0, 0);
    for row in &evidence {
        let expected = truth[&row.id].map(|k| positions[&k]);
        match index.suggest(row) {
            Some(proposal) if Some(proposal) == expected => correct += 1,
            Some(_) => wrong += 1,
            None => {
                abstained += 1;
                missed += usize::from(expected.is_some());
            }
        }
    }
    assert_eq!((correct, wrong, abstained, missed), (26, 0, 104, 39));
    assert_eq!(store.rows().unwrap(), rows);
    assert!(rows.iter().all(|row| row["earlier"].is_null()));
}

#[test]
fn negative_controls_with_similar_text() {
    let old = Version {
        id: 1,
        group: group(1),
        ordinal: 1,
        day: 1,
        features: features(&[1; 32], "one two three four five six").unwrap(),
    };
    let new = Version {
        id: 2,
        group: group(1),
        ordinal: 2,
        day: 2,
        features: features(&[1; 32], "one two three four five seven").unwrap(),
    };
    for g in [
        Group {
            owner: 2,
            ..group(1)
        },
        Group {
            grant: 2,
            ..group(1)
        },
        Group {
            epoch: 2,
            ..group(1)
        },
        group(2),
        Group {
            format: "hwpx",
            ..group(1)
        },
    ] {
        let rows = [
            old.clone(),
            Version {
                group: g,
                ..new.clone()
            },
        ];
        assert_eq!(Index::new(&rows).suggest(&rows[1]), None);
    }
    for (ordinal, day) in [(1, 2), (3, 2), (2, 0), (2, 1)] {
        let rows = [
            old.clone(),
            Version {
                ordinal,
                day,
                ..new.clone()
            },
        ];
        assert_eq!(Index::new(&rows).suggest(&rows[1]), None);
    }
}

// Distinct works copied from a common template, incorrectly placed in
// one work group. Report false suggestions separately from the clean series.
// This is a research measurement, not an acceptance test for enabling the UI.
#[test]
fn measure_near_template_false_suggestions() {
    let item = |id: u32, subject: &str| Version {
        id: id.into(),
        group: group(1),
        ordinal: id,
        day: id,
        features: features(
            &[1; 32],
            &format!("template chapter date author title {subject}"),
        )
        .unwrap(),
    };
    let rows = [item(1, "independent"), item(2, "unrelated")];
    let index = Index::new(&rows);
    let false_suggestions = usize::from(index.suggest(&rows[1]).is_some());
    println!("unrelated near-template false suggestions: {false_suggestions}/1");
    // No source of truth can be altered by the immutable index.
    assert_eq!(index.suggest(&rows[0]), None);
}

// A second corpus exercises the opt-in command's actual reader. Each group
// contains five successive drafts and five independently filled copies of a
// shared form. Their naming convention and ordering are indistinguishable.
#[test]
fn selected_version_series_and_reused_forms() {
    use hhh_core::reader::details::suggest;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let mut correct = 0;
    let mut wrong = 0;
    let mut withheld = 0;
    let mut missed = 0;
    for group in 0..13 {
        for draft in [false, true] {
            let mut alternatives = Vec::new();
            for version in 1..=5 {
                let path = std::path::PathBuf::from(format!("work{group}-{draft}-v{version}.docx"));
                let (first, second) = if draft {
                    (version / 2, (version - 1) / 2)
                } else {
                    (version, 0)
                };
                let parts = [
                    "opening".to_owned(),
                    format!("private {first}"),
                    "bridge".to_owned(),
                    format!("other {second}"),
                    "closing".to_owned(),
                ];
                let text = parts
                    .map(|p| format!("<w:p><w:r><w:t>{p}</w:t></w:r></w:p>"))
                    .join("");
                let xml = format!(
                    "<w:document xmlns:w=\"{}\"><w:body>{text}</w:body></w:document>",
                    fixture::WORD
                );
                fixture::write_package(&root.join(&path), &xml, "PRIVATE");
                let report = suggest(&scope, &path, &alternatives).unwrap();
                let expected = draft && version > 1;
                match report["candidate_position"].as_u64() {
                    Some(i) if expected && i == version - 1 => correct += 1,
                    Some(_) => wrong += 1,
                    None => {
                        withheld += 1;
                        missed += usize::from(expected);
                    }
                }
                alternatives.push(path);
            }
        }
    }
    assert_eq!((correct, wrong, withheld, missed), (39, 0, 91, 13));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 130);
}
