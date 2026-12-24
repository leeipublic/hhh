use crate::{
    contract::validate_record,
    docx::read_docx,
    text::{count, delta},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek},
};

/// Hash a complete file, independent of the caller's current cursor.
pub fn digest(file: &File) -> Result<String, &'static str> {
    digest_until(file, crate::reader::cancelled)
}

pub(crate) fn digest_until(
    mut file: &File,
    cancelled: impl Fn() -> bool,
) -> Result<String, &'static str> {
    let expected = file.metadata().map_err(|_| "read")?.len();
    file.rewind().map_err(|_| "read")?;
    // Require EOF at the initial size. A concurrently appended file cannot
    // keep a worker hashing forever, even when its writer outpaces the reader.
    let mut input = file.take(expected.checked_add(1).ok_or("limited")?);
    let mut hash = Sha256::new();
    // Keep one byte available for the growth/EOF check even for an empty
    // file. A small document no longer zeros 1 MiB for every digest pass.
    let mut block = vec![0; input.limit().min(1024 * 1024) as usize];
    loop {
        if cancelled() {
            return Err("cancelled");
        }
        let n = input.read(&mut block).map_err(|_| "read")?;
        if n == 0 {
            break;
        }
        if input.limit() == 0 {
            return Err("unstable");
        }
        hash.update(&block[..n]);
    }
    if input.limit() != 1 || file.metadata().map_err(|_| "read")?.len() != expected {
        return Err("unstable");
    }
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    Ok(hex)
}
pub fn create(
    before: Option<&File>,
    after: &File,
    fingerprint: bool,
) -> Result<Value, &'static str> {
    let initial = digest(after)?;
    let snapshot = read_docx(after).map_err(|_| "unreadable")?;
    let mut obs = json!({"source":"historical_import","format":"docx","state":"standalone",
 "limits":["missing_basis"],"revision_marks":{"insertions":snapshot.insertions,"deletions":snapshot.deletions}});
    if let Some(file) = before {
        let prior = digest(file)?;
        let previous = read_docx(file).map_err(|_| "unreadable")?;
        if digest(file)? != prior {
            return Err("unstable");
        }
        if prior == initial {
            return Err("identical");
        }
        obs["state"] = json!("changed");
        if let Some((added, removed)) = delta(&previous.body, &snapshot.body) {
            obs["limits"] = json!(["local_comparison"]);
            obs["changes"] = json!({"characters_added":added,"characters_removed":removed});
        } else {
            obs["limits"] = json!(["limited"]);
        }
    } else if let Some(chars) = count(&snapshot.body) {
        obs["metrics"] = json!({"characters":chars});
    } else {
        obs["limits"] = json!(["missing_basis", "limited"]);
    }
    if digest(after)? != initial {
        return Err("unstable");
    }
    let mut record = json!({"schema_version":"1.0","analyzer":{"id":"hhh.docx","version":"1.0.0"},"observation":obs});
    if fingerprint {
        record["delivered_file_sha256"] = json!(initial)
    }
    validate_record(&serde_json::to_vec(&record).map_err(|_| "invalid")?)
}
fn verdict(equal: bool) -> Value {
    if equal {
        json!("match")
    } else {
        json!("mismatch")
    }
}
fn matches_selected(expected: &Value, actual: &Value) -> Value {
    let Some(fields) = expected.as_object() else {
        return json!("insufficient");
    };
    verdict(fields.iter().all(|(k, v)| actual.get(k) == Some(v)))
}
pub fn verify(
    raw: &[u8],
    file: Option<&File>,
    before: Option<&File>,
    after: Option<&File>,
) -> Result<Value, &'static str> {
    let mut report = json!({"schema":"match","fingerprint":"insufficient","characters":"insufficient","changes":"insufficient","revision_marks":"insufficient"});
    let record = match validate_record(raw) {
        Err("unsupported") => {
            report["schema"] = json!("unsupported");
            return Ok(report);
        }
        other => other?,
    };
    report["record"] = record.clone();
    let obs = &record["observation"];
    if let (Some(expected), Some(selected)) = (record["delivered_file_sha256"].as_str(), file) {
        report["fingerprint"] = verdict(expected == digest(selected)?);
    }
    if obs["format"] != "docx" || record["analyzer"]["version"] != "1.0.0" {
        for key in ["changes", "characters", "revision_marks"] {
            report[key] = json!("unsupported")
        }
        return Ok(report);
    }
    if let Some(selected) = after {
        let Ok(current) = read_docx(selected) else {
            return Ok(report);
        };
        report["revision_marks"] = matches_selected(
            &obs["revision_marks"],
            &json!({"insertions":current.insertions,"deletions":current.deletions}),
        );
        if let Some(n) = obs["metrics"]["characters"].as_u64()
            && let Some(chars) = count(&current.body)
        {
            report["characters"] = verdict(n == chars as u64);
        }
        if let Some(prior) = before
            && obs.get("changes").is_some()
            && digest(prior)? != digest(selected)?
            && let Ok(previous) = read_docx(prior)
            && let Some((added, removed)) = delta(&previous.body, &current.body)
        {
            report["changes"] = matches_selected(
                &obs["changes"],
                &json!({"characters_added":added,"characters_removed":removed}),
            );
        }
    }
    Ok(report)
}

#[cfg(test)]
mod digest_tests {
    use super::*;

    #[test]
    fn small_hashes_include_an_eof_probe_even_for_empty_inputs() {
        for size in [0, 1, 31, 4096] {
            let file = tempfile::tempfile().unwrap();
            file.set_len(size).unwrap();
            assert_eq!(
                digest(&file).unwrap(),
                Sha256::digest(vec![0; size as usize])
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            );
            let changed = digest_until(&file, || {
                file.set_len(size + 1).unwrap();
                false
            });
            assert_eq!(changed, Err("unstable"));
        }
    }

    #[test]
    fn rejects_growth_and_truncation_during_hashing() {
        for changed in [1, 3 * 1024 * 1024] {
            let file = tempfile::tempfile().unwrap();
            file.set_len(2 * 1024 * 1024).unwrap();
            let calls = std::cell::Cell::new(0);
            let result = digest_until(&file, || {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    file.set_len(changed).unwrap();
                }
                false
            });
            assert_eq!(result, Err("unstable"));
            assert!(calls.get() <= 3);
        }
    }
}
