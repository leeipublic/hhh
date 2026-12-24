//! Build an allowlisted projection. Local history, paths and original file
//! identifiers never cross the document boundary.
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "report_invalid";
static SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../contracts/project-report.schema.json"
    ))
    .expect("report schema");
    jsonschema::draft202012::options()
        .build(&schema)
        .expect("report validator")
});
pub fn instant(date: &str) -> Option<i64> {
    let d = OffsetDateTime::parse(date, &Rfc3339).ok()?;
    (d.unix_timestamp_nanos() / 1_000_000).try_into().ok()
}

pub type ProjectRows = (Vec<Value>, Vec<Value>, BTreeMap<i64, usize>, usize);
pub fn project_rows(rows: &[Value], sessions: &BTreeMap<i64, String>) -> Result<ProjectRows> {
    let mut files = Vec::new();
    // A baseline or rescan can have no comparison basis even at the
    // same path. Group the alias locally, never infer a comparison.
    let mut paths = BTreeMap::new();
    let mut sequences = BTreeMap::<String, usize>::new();
    let mut events: Vec<Value> = Vec::new();
    let mut indices: BTreeMap<i64, usize> = BTreeMap::new();
    let mut corrected = 0;
    let mut children = BTreeMap::new();
    let parent = |r: &Value| r["previous"].as_i64().or_else(|| r["earlier"].as_i64());
    for row in rows {
        if let Some(k) = parent(row) {
            *children.entry(k).or_insert(0) += 1;
        }
    }
    for row in rows {
        if !row["correction"].is_null() {
            corrected += 1;
            continue;
        }
        let id = row["id"].as_i64().ok_or(INVALID)?;
        let r = &row["record"];
        let public = crate::project_record::project(r, false, "").map_err(|_| INVALID)?;
        let o = &public["record"]["observation"];
        let fmt = r["observation"]["format"].as_str().ok_or(INVALID)?;
        let prev = parent(row)
            .filter(|k| *k < id && children.get(k) == Some(&1))
            .and_then(|v| indices.get(&v))
            .map(|&n| &events[n]);
        let path = row["relative"].as_str().map(|name| (name, fmt));
        let file = if let Some(p) = prev {
            p["fileId"].as_str().ok_or(INVALID)?.to_string()
        } else if parent(row).is_none()
            && let Some(alias) = path.and_then(|k| paths.get(&k))
        {
            String::clone(alias)
        } else {
            let key = format!("F{:02}", files.len() + 1);
            files.push(json!({"id":key,"alias":key,"format":fmt}));
            key
        };
        if let Some(k) = path {
            paths.insert(k, file.clone());
        }
        let sequence = sequences.entry(file.clone()).or_default();
        *sequence += 1;
        let previous = prev.map(|p| &p["id"]);
        let at = r["observed_at"]
            .as_str()
            .or_else(|| r["analyzed_at"].as_str())
            .and_then(instant);
        let mut measures = vec![];
        for part in ["metrics", "changes"] {
            if part == "changes" && previous.is_none() {
                continue;
            }
            if let Some(map) = o[part].as_object() {
                for (key, v) in map {
                    let value = v
                        .as_i64()
                        .or_else(|| v.as_bool().map(i64::from))
                        .ok_or(INVALID)?;
                    let is_delta = part == "changes";
                    let unit = if v.is_boolean() { "boolean" } else { "count" };
                    measures.push(json!({"key":key,"unit":unit,"value":(!is_delta).then_some(value),"delta":is_delta.then_some(value),"basisEventId":if is_delta{previous}else{None},"reason":null}));
                }
            }
        }
        if indices.insert(id, events.len()).is_some() {
            return Err(INVALID);
        }
        events.push(json!({"id":format!("E{:04}",events.len()+1),"fileId":file,"sessionId":sessions.get(&id),"sequence":sequence,"previousId":previous,"observedMs":at,"source":o["source"],"correction":false,"measurements":measures,"limits":o["limits"],"sceneIds":[]}));
    }
    Ok((files, events, indices, corrected))
}

pub fn validate_report(r: &Value) -> Result<()> {
    if !SCHEMA.is_valid(r) {
        return Err(INVALID);
    }
    let rows = |k: &str| r[k].as_array().expect("validated array");
    let mut ids = BTreeSet::new();
    for key in [
        "events",
        "sessions",
        "files",
        "recordings",
        "scenes",
        "apps",
        "exceptions",
    ] {
        if r["totals"][key] != rows(key).len() {
            return Err(INVALID);
        }
        if key != "exceptions" {
            for item in rows(key) {
                if !ids.insert(item["id"].as_str().ok_or(INVALID)?) {
                    return Err(INVALID);
                }
            }
        }
    }
    let known = |v: &Value, prefix: char| {
        v.as_str()
            .is_some_and(|s| s.starts_with(prefix) && ids.contains(s))
    };
    let mut work = [0_u64; 3];
    for item in rows("intervals") {
        if !known(&item["sessionId"], 'S') {
            return Err(INVALID);
        }
        let pos = match item["kind"].as_str() {
            Some("running") => 0,
            Some("gap") => 2,
            _ => 1,
        };
        let elapsed = item["endMs"]
            .as_u64()
            .ok_or(INVALID)?
            .checked_sub(item["startMs"].as_u64().ok_or(INVALID)?)
            .ok_or(INVALID)?;
        work[pos] = work[pos].checked_add(elapsed).ok_or(INVALID)?;
    }
    for (key, n) in ["workMs", "pauseMs", "gapMs"].iter().zip(work) {
        if r["totals"][*key] != n {
            return Err(INVALID);
        }
    }
    let mut links = BTreeSet::new();
    for e in rows("events") {
        if !known(&e["fileId"], 'F')
            || (!e["sessionId"].is_null() && !known(&e["sessionId"], 'S'))
            || (!e["previousId"].is_null() && !known(&e["previousId"], 'E'))
        {
            return Err(INVALID);
        }
        for s in e["sceneIds"].as_array().ok_or(INVALID)? {
            if !known(s, 'C') || !links.insert((s.as_str(), e["id"].as_str())) {
                return Err(INVALID);
            }
        }
    }
    for s in rows("scenes") {
        if !s["eventId"].is_null() && !links.remove(&(s["id"].as_str(), s["eventId"].as_str())) {
            return Err(INVALID);
        }
    }
    if !links.is_empty()
        || r["totals"]["images"]
            != rows("scenes")
                .iter()
                .filter(|s| s["imageStatus"] == "included")
                .count()
    {
        return Err(INVALID);
    }
    for a in rows("appIntervals") {
        if (!a["sessionId"].is_null() && !known(&a["sessionId"], 'S'))
            || (!a["appId"].is_null() && !known(&a["appId"], 'A'))
        {
            return Err(INVALID);
        }
    }
    for v in rows("recordings") {
        if !known(&v["sessionId"], 'S')
            || v["links"]
                .as_array()
                .ok_or(INVALID)?
                .iter()
                .any(|l| !known(&l["eventId"], 'E'))
        {
            return Err(INVALID);
        }
    }
    Ok(())
}
