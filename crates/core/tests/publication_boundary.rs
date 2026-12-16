use hhh_core::project_record::project;
use serde_json::json;
#[test]
fn conflicting_basis_never_releases_a_delta_and_zero_is_real() {
    let mut row = json!({"analyzer":{"id":"hhh.docx","version":"1.0.0"},"schema_version":"1.0","observed_at":"2026-12-14T02:00:00+07:00","observation":{"format":"docx","source":"local_snapshot","state":"changed","changes":{"characters_added":1,"characters_removed":0},"limits":["local_comparison","missing_basis"]}});
    assert!(project(&row, false, "").is_err());
    // No known conflict is insufficient without a confirmed comparison.
    row["observation"]["limits"] = json!(["unavailable"]);
    assert!(project(&row, false, "").is_err());
    row["observation"]["limits"] = json!(["local_comparison"]);
    assert_eq!(
        project(&row, false, "").unwrap()["record"]["observation"]["changes"]["characters_removed"],
        0
    );
    assert_eq!(
        project(&row, false, &format!("a{}", "\u{301}".repeat(70000))),
        Err("too_large")
    );
    row["observation"]["limits"] = json!(["local_comparison", "unsupported"]);
    assert_eq!(project(&row, false, ""), Err("invalid_basis"));
    row["analyzer"]["id"] = json!("hhh.kra");
    row["observation"] = json!({"format":"kra","source":"local_snapshot","state":"changed","metrics":{"editor_seconds":123},"changes":{"composite_changed":false},"limits":["local_comparison"]});
    let view = project(&row, false, "").unwrap();
    assert_eq!(
        view["record"]["observation"]["changes"]["composite_changed"],
        false
    );
    assert!(view["record"]["observation"].get("metrics").is_none());
}

#[test]
fn rescan_dates_and_nested_identifiers_are_never_released() {
    use hhh_core::contract::validate_record;
    let row = json!({"schema_version":"1.0","analyzer":{"id":"hhh.docx","version":"1.0.0"},
        "analyzed_at":"2026-12-14T00:00:00Z","delivered_file_sha256":"f".repeat(64),
        "observation":{"format":"docx","source":"rescan","state":"standalone","limits":["unordered"],
        "metrics":{"characters":0},"date":"2025-12-01","date_source":"filesystem"}});
    let view = project(&row, false, "").unwrap();
    assert_eq!(view["record"]["observation"]["metrics"]["characters"], 0);
    for marker in ["2026", "2025", "filesystem", "sha256"] {
        assert!(!view.to_string().contains(marker));
    }
    assert_eq!(project(&row, true, ""), Err("no_observed_day"));
    let duplicate = row
        .to_string()
        .replace("\"characters\":0", "\"characters\":0,\"characters\":1");
    assert_eq!(validate_record(duplicate.as_bytes()), Err("invalid"));
    let mut unknown = row;
    unknown["observation"]["metrics"]["unapproved_path"] = json!("PRIVATE");
    assert!(project(&unknown, false, "").is_err());
}
