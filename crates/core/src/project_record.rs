//! Produce a new publication using only selected, contract-approved fields.
use crate::contract::validate_record;
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

/// Local editor totals require separate consent. KRA has no other metrics in v1.
pub fn omit_private_time(observation: &mut Value) {
    if observation["format"] == "kra"
        && let Some(fields) = observation.as_object_mut()
    {
        fields.remove("metrics");
    }
}
pub fn project(input: &Value, share_day: bool, label: &str) -> Result<Value, &'static str> {
    validate_record(&serde_json::to_vec(input).map_err(|_| "invalid")?)?;
    let source = &input["observation"];
    let format = source["format"].as_str().ok_or("unsupported")?;
    if !crate::registry::supported_formats()
        .iter()
        .any(|rule| rule.extension == format)
    {
        return Err("unsupported");
    }
    let mut observation = json!({});
    for field in ["format", "state", "source", "limits"] {
        if let Some(value) = source.get(field) {
            observation[field] = value.clone();
        }
    }
    // Separate release allowlist. Adding a local metric or widening a schema
    // must never silently widen an approval.
    let (metrics, changes): (&[&str], &[&str]) = match format {
        "docx" | "hwpx" => (&["characters"], &["characters_added", "characters_removed"]),
        "psd" => (&["layers"], &["layers_net_change", "mask_changed"]),
        "kra" => (&[], &["composite_changed"]),
        "xlsx" => (&["worksheets"], &["worksheets_net_change"]),
        "pptx" => (&["slides"], &["slides_net_change"]),
        "tscn" => (&["nodes"], &["nodes_net_change"]),
        _ => (&[], &[]),
    };
    if source.get("changes").is_some() {
        let limits = source["limits"].as_array().ok_or("invalid_basis")?;
        if source["state"] != "changed"
            || !limits.iter().any(|v| v == "local_comparison")
            || limits.iter().any(|v| {
                matches!(
                    v.as_str(),
                    Some(
                        "missing_basis"
                            | "baseline"
                            | "unordered"
                            | "format_unconfirmed"
                            | "damaged"
                            | "encrypted"
                            | "unsupported"
                    )
                )
            })
        {
            return Err("invalid_basis");
        }
    }
    for (group, keys) in [("metrics", metrics), ("changes", changes)] {
        for &key in keys {
            if let Some(value) = source[group].get(key) {
                observation[group][key] = value.clone();
            }
        }
    }
    if share_day && source["source"] == "historical_import" {
        observation["date"] = source.get("date").ok_or("no_observed_day")?.clone();
        observation["date_source"] = source.get("date_source").ok_or("no_observed_day")?.clone();
    } else if share_day {
        if source["source"] != "local_snapshot" {
            return Err("no_observed_day");
        }
        let date = input["observed_at"]
            .as_str()
            .and_then(|s| s.get(..10))
            .ok_or("no_observed_day")?;
        observation["date"] = json!(date);
        observation["date_source"] = json!("observed");
    }
    let analyzer = &input["analyzer"];
    let record = json!({"schema_version":input["schema_version"],"analyzer":{"id":analyzer["id"],"version":analyzer["version"]},"observation":observation});
    let mut publication =
        json!({"record":validate_record(&serde_json::to_vec(&record).map_err(|_|"invalid")?)?});
    let text = label.trim();
    if text.graphemes(true).count() > 80 || text.chars().any(char::is_control) {
        return Err("invalid_label");
    }
    if !text.is_empty() {
        publication["presentation"] = json!({"work_label":text})
    }
    if serde_json::to_vec(&publication)
        .map_err(|_| "invalid")?
        .len()
        > 128 * 1024
    {
        return Err("too_large");
    }
    Ok(publication)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn import_sharing_distinguishes_work_day_from_analysis_time() {
        let doc = json!({"analyzer":{"id":"hhh.docx","version":"1.0.0"},"schema_version":"1.0","analyzed_at":"2026-12-14T02:00:00+07:00","observation":{"format":"docx","source":"historical_import","state":"standalone","date":"2022-04-21","date_source":"creator_assigned","limits":["unordered"]}});
        let hidden = project(&doc, false, "").unwrap().to_string();
        assert!(
            !hidden.contains("2022") && !hidden.contains("2026") && !hidden.contains("date_source")
        );
        let disclosed = project(&doc, true, "").unwrap();
        assert_eq!(disclosed["record"]["observation"]["date"], "2022-04-21");
        assert_eq!(
            disclosed["record"]["observation"]["date_source"],
            "creator_assigned"
        );
        assert!(!disclosed.to_string().contains("2026"));
    }
    #[test]
    fn never_release_local_identifiers_or_dates_by_default() {
        let mut doc = json!({"analyzer":{"id":"hhh.docx","version":"1.0.0"},"schema_version":"1.0","observed_at":"2026-12-14T02:00:00+07:00","observation":{"format":"docx","source":"local_snapshot","state":"changed","changes":{"characters_added":1,"characters_removed":0},"revision_marks":{"insertions":0},"limits":["local_comparison"]},"delivered_file_sha256":"0".repeat(64)});
        let hidden = project(&doc, false, "").unwrap();
        let raw = hidden.to_string();
        assert!(
            !raw.contains("2026") && !raw.contains("sha256") && !raw.contains("revision_marks")
        );
        assert_eq!(
            project(&doc, true, "첫 장").unwrap()["record"]["observation"]["date"],
            "2026-12-14"
        );
        doc["observation"]["changes"]["path"] = json!("private.docx");
        assert!(project(&doc, true, "").is_err());
    }
}
