#[path = "../../../fixtures/docx/mod.rs"]
mod fixture;
use fixture::{RELS, TYPES, WORD, write_docx, write_parts};
use hhh_core::{
    import::{ImportBatch, ImportReport},
    scope::Scope,
    store::Store,
    watch::Tracker,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const KEY: [u8; 32] = [38; 32];

fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    fs::create_dir(&root).unwrap();
    let db = tmp.path().join("history.sqlite");
    (tmp, root, db)
}
fn start(root: &Path, db: &Path, exclude: &[PathBuf]) -> ImportBatch {
    let selected = Scope::new(root, &[]).unwrap().root_identity().unwrap();
    ImportBatch::open(root, db, KEY, exclude, &selected).unwrap()
}
fn collect(mut batch: ImportBatch) -> ImportReport {
    while batch.step().unwrap() {}
    batch.report
}

#[test]
fn history_08() {
    let (_tmp, root, db) = project();
    write_docx(
        &root.join("private-title.docx"),
        "SENSITIVE_SENTINEL",
        "draft",
    );
    fs::copy(
        root.join("private-title.docx"),
        root.join("private-title - Copy.docx"),
    )
    .unwrap();
    write_docx(&root.join("later.docx"), "next", "draft2");
    fs::write(root.join("bad.docx"), b"not a zip").unwrap();
    write_docx(&root.join("excluded.docx"), "no", "no");
    write_docx(&root.join("~$skip.docx"), "no", "no");
    let mut batch = start(&root, &db, &["excluded.docx".into()]);
    assert_eq!(batch.report.total, 4);
    assert!(batch.step().unwrap());
    assert_eq!(batch.report.processed, 1);
    drop(batch);
    let reimport_same_folder = || collect(start(&root, &db, &[]));
    let resumed = reimport_same_folder();
    assert_eq!(resumed.new_versions, 2);
    assert_eq!(resumed.failed, 1);
    assert_eq!(resumed.duplicates, 1);
    assert_eq!(reimport_same_folder().new_versions, 0);
    let store = Store::open(&db, &root, KEY).unwrap();
    let rows = store.rows().unwrap();
    assert_eq!(rows.len(), 2);
    for row in &rows {
        let record = &row["record"];
        assert_eq!(record["observation"]["source"], "historical_import");
        assert!(record["observed_at"].is_null() && record["analyzed_at"].is_string());
        assert!(record["observation"]["date"].is_null());
        assert!(!record.to_string().contains("private-title"));
    }
    assert!(!rows[0].to_string().contains("SENSITIVE_SENTINEL"));
    for file in fs::read_dir(db.parent().unwrap()).unwrap().flatten() {
        if file.path().is_file() {
            let bytes = fs::read(file.path()).unwrap();
            for secret in ["SENSITIVE_SENTINEL", "private-title"] {
                assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
            }
        }
    }
}
#[test]
fn conflicting_dates_are_candidates_and_must_be_selected() {
    let (_tmp, root, db) = project();
    write_parts(
        &root.join("draft.docx"),
        &[
            ("[Content_Types].xml", TYPES),
            ("_rels/.rels", RELS),
            (
                "word/document.xml",
                &format!(r#"<w:document xmlns:w="{WORD}"><w:body><w:p/></w:body></w:document>"#),
            ),
            (
                "docProps/core.xml",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dcterms="http://purl.org/dc/terms/"><dcterms:modified>2016-02-29T00:05:00+09:00</dcterms:modified></cp:coreProperties>"#,
            ),
        ],
    );
    let result = collect(start(&root, &db, &[]));
    assert_eq!(result.conflicts, 1);
    let mut store = Store::open(&db, &root, KEY).unwrap();
    let first = &store.rows().unwrap()[0];
    assert_eq!(first["evidence"]["embedded_day"], "2016-02-29");
    assert_eq!(
        first["evidence"]["embedded_stamp"],
        "2016-02-29T00:05:00+09:00"
    );
    assert_eq!(first["evidence"]["file_zone"], "UTC");
    assert_eq!(first["evidence"]["conflict"], true);
    assert!(first["record"]["observation"]["date"].is_null());
    assert!(store.assign_day(1, Some("2019-02-29")).is_err());
    store.assign_day(1, Some("2016-02-29")).unwrap();
    let updated = &store.rows().unwrap()[0]["record"]["observation"];
    assert_eq!(updated["date"], "2016-02-29");
    assert_eq!(updated["date_source"], "creator_assigned");
    store.assign_day(1, None).unwrap();
    let mut cleared = first.clone();
    cleared["history_revision"] = serde_json::json!(2);
    cleared["can_undo"] = serde_json::json!(true);
    assert_eq!(store.rows().unwrap()[0], cleared);
    use hhh_core::store::HistoryEdit;
    store
        .edit_history(
            1,
            Some(2),
            HistoryEdit::Date(Some("2016-02-29"), Some("embedded")),
        )
        .unwrap();
    assert_eq!(
        store.rows().unwrap()[0]["evidence"]["assigned_source"],
        "embedded"
    );
    assert_eq!(
        store.edit_history(
            1,
            Some(3),
            HistoryEdit::Date(Some("2016-02-29"), Some("file"))
        ),
        Err("invalid_date")
    );
    store.edit_history(1, Some(3), HistoryEdit::Undo).unwrap();
    assert_eq!(store.rows().unwrap()[0]["record"], first["record"]);
}
/// R7: a file last modified before 1970 still offers its UTC day, and the
/// creator can give the record that day or an earlier one that exists.
#[test]
fn a_file_modified_before_1970_offers_its_day() {
    use hhh_core::store::HistoryEdit;
    let (_tmp, root, db) = project();
    let path = root.join("old.docx");
    write_docx(&path, "old", "draft");
    let noon = std::time::UNIX_EPOCH - std::time::Duration::from_secs(12 * 3600);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(noon)
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), noon);
    assert_eq!(collect(start(&root, &db, &[])).new_versions, 1);
    let mut store = Store::open(&db, &root, KEY).unwrap();
    let row = &store.rows().unwrap()[0];
    assert_eq!(row["evidence"]["file_day"], "1969-12-31");
    assert_eq!(row["evidence"]["file_stamp"], "1969-12-31T12:00:00Z");
    assert!(row["record"]["observation"]["date"].is_null());
    store
        .edit_history(
            1,
            Some(0),
            HistoryEdit::Date(Some("1969-12-31"), Some("file")),
        )
        .unwrap();
    let observation = &store.rows().unwrap()[0]["record"]["observation"];
    assert_eq!(observation["date"], "1969-12-31");
    assert_eq!(observation["date_source"], "creator_assigned");
    store.assign_day(1, Some("1900-01-01")).unwrap();
    assert!(store.assign_day(1, Some("1900-02-29")).is_err());
    let observation = &store.rows().unwrap()[0]["record"]["observation"];
    assert_eq!(observation["date"], "1900-01-01");
}
#[test]
fn manual_order_only_and_reversible_local_diffs() {
    let (_tmp, root, db) = project();
    for (n, body) in [("a", "a"), ("b", "ab"), ("c", "abcd")] {
        write_docx(&root.join(format!("{n}.docx")), body, "version");
    }
    collect(start(&root, &db, &[]));
    let mut s = Store::open(&db, &root, KEY).unwrap();
    let direct = s.confirm_edge(1, 3).unwrap();
    assert_eq!(direct["changes"]["characters_added"], 3);
    assert!(s.confirm_edge(3, 1).is_err());
    s.confirm_edge(1, 2).unwrap();
    s.confirm_edge(2, 3).unwrap();
    let rows = s.rows().unwrap();
    assert_eq!(rows[2]["earlier"], 2);
    assert_eq!(
        rows[2]["record"]["observation"]["changes"]["characters_added"],
        2
    );
    assert!(rows[2]["record"]["observation"]["metrics"].is_null());
    s.separate(3).unwrap();
    let unlinked = &s.rows().unwrap()[2];
    assert!(unlinked["earlier"].is_null());
    assert_eq!(
        unlinked["record"]["observation"]["metrics"]["characters"],
        4
    );
    assert_eq!(direct["changes"]["characters_added"], 3);
}
#[test]
fn import_and_watch_cannot_replace_current_generation() {
    let (_tmp, root, db) = project();
    let path = root.join("live.docx");
    write_docx(&path, "a", "draft");
    collect(start(&root, &db, &[]));
    let mut tracker = Tracker::with_key(&root, &db, &[], KEY).unwrap();
    tracker.reconcile().unwrap();
    assert_eq!(tracker.rows().unwrap().len(), 1);
    let stale = start(&root, &db, &[]);
    write_docx(&path, "abc", "changed");
    tracker.reconcile().unwrap();
    assert_eq!(collect(stale).new_versions, 0);
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[1]["record"]["observation"]["changes"]["characters_added"],
        2
    );
    write_docx(&path, "abcd", "changed");
    let _ = collect(start(&root, &db, &[]));
    tracker.reconcile().unwrap();
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[2]["record"]["observation"]["changes"]["characters_added"],
        1
    );
    assert_eq!(
        Store::open(&db, &root, KEY)
            .unwrap()
            .head("live.docx")
            .unwrap()
            .unwrap()
            .id,
        3
    );
}

#[test]
fn a_new_exclusion_cancels_the_older_batch_before_reading() {
    let (_tmp, root, db) = project();
    write_docx(&root.join("private.docx"), "sensitive", "1");
    let mut previous = start(&root, &db, &[]);
    let updated = start(&root, &db, &["private.docx".into()]);
    assert_eq!(updated.report.total, 0);
    assert_eq!(previous.step(), Err("stale"));
    assert!(
        Store::open(&db, &root, KEY)
            .unwrap()
            .rows()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn unrelated_templates_are_distinct_and_may_be_reanalyzed() {
    let (_tmp, root, db) = project();
    write_docx(&root.join("a.docx"), "same template", "1");
    fs::copy(root.join("a.docx"), root.join("other.docx")).unwrap();
    assert_eq!(collect(start(&root, &db, &[])).new_versions, 2);
    let mut store = Store::open(&db, &root, KEY).unwrap();
    assert!(store.confirm_edge(1, 2).is_err());
    store.assign_day(1, Some("2017-02-28")).unwrap();
    write_docx(&root.join("a.docx"), "updated", "2");
    assert_eq!(collect(start(&root, &db, &[])).new_versions, 1);
    assert_eq!(
        store.rows().unwrap()[0]["record"]["observation"]["date"],
        "2017-02-28"
    );
    assert!(store.rows().unwrap()[2]["record"]["observation"]["date"].is_null());
}

#[test]
fn external_observer_must_pause_before_new_exclusions_and_owns_pending_new_files() {
    let (_tmp, root, db) = project();
    let mut tracker = Tracker::with_key(&root, &db, &[], KEY).unwrap();
    write_docx(&root.join("incoming.docx"), "unobserved", "created");
    let id = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
    assert!(matches!(
        ImportBatch::open(&root, &db, KEY, &["incoming.docx".into()], &id),
        Err("pause_required")
    ));
    let report = collect(start(&root, &db, &[]));
    assert_eq!(report.new_versions, 0);
    assert_eq!(report.reasons.get("tracking"), Some(&1));
    assert!(tracker.rows().unwrap().is_empty());
    tracker.reconcile().unwrap();
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_ne!(
        rows[0]["record"]["observation"]["source"],
        "historical_import"
    );
    assert_eq!(collect(start(&root, &db, &[])).duplicates, 1);
    drop(tracker);
    assert_eq!(start(&root, &db, &["incoming.docx".into()]).report.total, 0);
}

#[test]
fn rescan_recognizes_copies_of_older_imported_versions() {
    let (_tmp, root, db) = project();
    let original = root.join("a.docx");
    write_docx(&original, "first", "1");
    fs::copy(&original, root.join("a - Copy.docx")).unwrap();
    assert_eq!(collect(start(&root, &db, &[])).new_versions, 1);
    write_docx(&original, "second", "2");
    let report = collect(start(&root, &db, &[]));
    assert_eq!((report.new_versions, report.duplicates), (1, 1));
    let mut tracker = Tracker::with_key(&root, &db, &[], KEY).unwrap();
    tracker.reconcile().unwrap();
    assert_eq!(tracker.rows().unwrap().len(), 2);
}

#[test]
fn excluding_a_confirmed_parent_hides_its_comparison_and_revokes_edits() {
    let (_tmp, root, db) = project();
    write_docx(&root.join("a.docx"), "a", "draft");
    write_docx(&root.join("b.docx"), "abc", "final");
    collect(start(&root, &db, &[]));
    let mut store = Store::open(&db, &root, KEY).unwrap();
    store.confirm_edge(1, 2).unwrap();
    store.assign_day(2, Some("2017-01-01")).unwrap();
    collect(start(&root, &db, &["a.docx".into()]));
    let rows = store.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["earlier"].is_null());
    let obs = &rows[0]["record"]["observation"];
    assert!(obs["changes"].is_null());
    assert_eq!(obs["metrics"]["characters"], 3);
    assert_eq!(obs["date"], "2017-01-01");
    let projected = store
        .edit_history(
            2,
            Some(2),
            hhh_core::store::HistoryEdit::Date(Some("2018-01-01"), None),
        )
        .unwrap();
    assert!(projected["changes"].is_null());
    assert!(store.assign_day(1, Some("2016-01-01")).is_err());
    assert!(store.confirm_edge(1, 2).is_err());
    assert!(store.confirm_edge(2, 1).is_err());
    store.separate(2).unwrap();
}

#[test]
fn reassignment_undo_and_relink_preserve_snapshots_and_approved_projection() {
    use hhh_core::{project_record::project as preview, store::HistoryEdit::*};
    let (_tmp, root, db) = project();
    for (file, body) in [("a", "a"), ("b", "ab"), ("c", "abcd")] {
        write_docx(&root.join(format!("{file}.docx")), body, file);
    }
    collect(start(&root, &db, &[]));
    let mut s = Store::open(&db, &root, KEY).unwrap();
    let db_copy = rusqlite::Connection::open(&db).unwrap();
    let snapshots = || {
        db_copy
            .prepare("SELECT payload FROM versions ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, Vec<u8>>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let encrypted = snapshots();
    let update = |s: &mut Store, id, rev, action| s.edit_history(id, Some(rev), action);
    update(&mut s, 3, 0, Link(1)).unwrap();
    update(&mut s, 3, 1, Date(Some("2017-02-03"), Some("manual"))).unwrap();
    let approved = s.rows().unwrap()[2].clone();
    let bytes = serde_json::to_vec(&preview(&approved["record"], true, "").unwrap()).unwrap();
    let payload = String::from_utf8(bytes.clone()).unwrap();
    assert!(payload.contains("2017-02-03"));
    for forbidden in [
        "manual",
        "earlier",
        "assigned_source",
        "history_revision",
        "evidence",
        "file_stamp",
        "a.docx",
    ] {
        assert!(!payload.contains(forbidden));
    }
    assert_eq!(update(&mut s, 3, 1, Separate), Err("stale"));
    assert_eq!(
        update(&mut s, 3, 2, Date(Some("2017-02-03"), Some("embedded"))),
        Err("invalid_date")
    );
    assert_eq!(
        update(&mut s, 3, 2, Date(Some("2017-02-03"), Some("other"))),
        Err("invalid_date")
    );
    update(&mut s, 3, 2, Separate).unwrap();
    update(&mut s, 2, 0, Link(1)).unwrap();
    update(&mut s, 3, 3, Link(2)).unwrap();
    assert_eq!(update(&mut s, 1, 0, Link(3)), Err("cycle"));
    update(&mut s, 3, 4, Date(Some("2018-01-01"), None)).unwrap();
    drop(s);
    let mut s = Store::open(&db, &root, KEY).unwrap();
    let edited = s.rows().unwrap()[2].clone();
    assert_eq!(
        edited["record"]["observation"]["changes"]["characters_added"],
        2
    );
    assert_eq!(edited["evidence"]["assigned_source"], "manual");
    assert_eq!(edited["history_revision"], 5);
    assert_ne!(approved["record"], edited["record"]);
    for (rev, parent) in [(5, Some(2)), (6, None), (7, Some(1))] {
        update(&mut s, 3, rev, Undo).unwrap();
        let row = &s.rows().unwrap()[2];
        assert_eq!(row["earlier"].as_i64(), parent);
        assert_eq!(row["record"]["observation"]["date"], "2017-02-03");
    }
    assert_eq!(
        bytes,
        serde_json::to_vec(&preview(&s.rows().unwrap()[2]["record"], true, "").unwrap()).unwrap()
    );
    assert_eq!(encrypted, snapshots());
    assert_eq!(collect(start(&root, &db, &[])).new_versions, 0);
    assert_eq!(s.rows().unwrap()[2]["history_revision"], 8);
}

#[test]
fn restoring_a_past_link_cannot_close_a_new_cycle() {
    use hhh_core::store::HistoryEdit;
    let (_tmp, root, db) = project();
    write_docx(&root.join("a.docx"), "a", "1");
    write_docx(&root.join("b.docx"), "ab", "2");
    collect(start(&root, &db, &[]));
    let mut s = Store::open(&db, &root, KEY).unwrap();
    s.confirm_edge(1, 2).unwrap();
    s.separate(2).unwrap();
    s.confirm_edge(2, 1).unwrap();
    let before = s.rows().unwrap();
    assert_eq!(s.edit_history(2, Some(2), HistoryEdit::Undo), Err("cycle"));
    assert_eq!(before, s.rows().unwrap());
}

#[test]
fn inserting_an_intermediate_version_and_undoing_it_are_atomic() {
    use hhh_core::store::HistoryEdit::{Insert, Undo};
    let (_tmp, root, db) = project();
    for (name, text) in [("a", "a"), ("b", "ab"), ("c", "abcd")] {
        write_docx(&root.join(format!("{name}.docx")), text, name);
    }
    collect(start(&root, &db, &[]));
    let mut s = Store::open(&db, &root, KEY).unwrap();
    s.confirm_edge(1, 3).unwrap();
    let pending = Insert {
        middle: 2,
        middle_revision: 0,
    };
    let initial = s.rows().unwrap();
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER abort_second BEFORE INSERT ON local_edits WHEN NEW.version=3 BEGIN SELECT RAISE(ABORT,'abort'); END;").unwrap();
    assert!(s.edit_history(3, Some(1), pending).is_err());
    assert_eq!(s.rows().unwrap(), initial);
    sql.execute_batch("DROP TRIGGER abort_second").unwrap();
    s.assign_day(2, Some("2017-02-01")).unwrap();
    assert_eq!(s.edit_history(3, Some(1), pending), Err("stale"));
    s.edit_history(
        3,
        Some(1),
        Insert {
            middle: 2,
            middle_revision: 1,
        },
    )
    .unwrap();
    let rows = s.rows().unwrap();
    for (index, n) in [(1, 1), (2, 2)] {
        assert_eq!(rows[index]["earlier"], index);
        assert_eq!(
            rows[index]["record"]["observation"]["changes"]["characters_added"],
            n
        );
    }
    s.assign_day(2, Some("2018-02-01")).unwrap();
    assert_eq!(s.edit_history(3, Some(2), Undo), Err("stale"));
    s.edit_history(2, Some(3), Undo).unwrap();
    drop(s);
    let mut s = Store::open(&db, &root, KEY).unwrap();
    s.edit_history(3, Some(2), Undo).unwrap();
    let rows = s.rows().unwrap();
    assert_eq!(rows[1]["record"]["observation"]["date"], "2017-02-01");
    assert!(rows[1]["earlier"].is_null());
    assert_eq!(rows[2]["earlier"], 1);
    assert_eq!(rows[2]["record"], initial[2]["record"]);
    s.edit_history(
        3,
        Some(3),
        Insert {
            middle: 2,
            middle_revision: 5,
        },
    )
    .unwrap();
    s.edit_history(2, Some(6), Undo).unwrap();
    assert_eq!(s.rows().unwrap()[2]["earlier"], 1);
}
