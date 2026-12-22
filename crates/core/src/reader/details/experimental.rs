//! Only for explicitly selected inputs in the deadline-supervised diagnostic.
//! No registry entry, automatic opening, publication or persistence.
use super::{
    BAD, BTreeMap, Component, File, LIMIT, Path, Result, Scope, Tag, Value, fingerprint, json, tag,
};
mod aseprite;
mod drawings;
mod pages;
pub(super) fn format(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    ["cmc", "ase", "aseprite", "sketch", "ora"]
        .into_iter()
        .find(|candidate| ext.eq_ignore_ascii_case(candidate))
}
#[derive(Default)]
struct Sample {
    counts: BTreeMap<&'static str, u64>,
    drawing: Option<drawings::Drawing>,
    pages: Option<Vec<i64>>,
}
fn read(file: &File, ext: &str, key: &Tag) -> Result<Sample> {
    let mut sample = Sample::default();
    match ext {
        "ase" | "aseprite" => aseprite::read(file, &mut sample)?,
        "ora" | "sketch" => drawings::read(file, ext, key, &mut sample)?,
        "cmc" => pages::read(file, key, &mut sample)?,
        _ => return Err("unsupported"),
    }
    Ok(sample)
}
pub(super) fn inspect(
    scope: &Scope,
    ext: &str,
    current: &Path,
    previous: Option<&Path>,
) -> Result<Value> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "unavailable")?;
    let open = |p: &Path| {
        if p.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err("outside_scope");
        }
        if format(p) != Some(ext) {
            return Err("different_format");
        }
        scope.open_other(&scope.root().join(p))
    };
    let load = |p: &Path| -> Result<_> {
        let input = open(p)?;
        let stamp = fingerprint(&input.file)?;
        let sample = read(&input.file, ext, &key)?;
        Ok((input, stamp, sample))
    };
    let (handle, digest, now) = load(current)?;
    let mut report = json!({"format":ext,"experimental":true,"bytes":digest.1,"metrics":now.counts,"limits":["native_validation_pending"]});
    if let Some(p) = previous {
        let (before, old, then) = load(p)?;
        let mut changes = BTreeMap::new();
        for (&field, &n) in &now.counts {
            if let Some(&m) = then.counts.get(field) {
                changes.insert(field, n as i64 - m as i64);
            }
        }
        if let (Some(a), Some(b)) = (&then.pages, &now.pages) {
            changes.insert("page_moves", super::alignment(a, b).moves as i64);
        }
        if let (Some(a), Some(b)) = (&then.drawing, &now.drawing) {
            a.compare(b, &mut changes);
        }
        report["changes"] = json!(changes);
        report["bytes_changed"] = json!(old != digest);
        if old != fingerprint(&before.file)? || !before.unchanged(&open(p)?) {
            return Err("unstable");
        }
    }
    if digest != fingerprint(&handle.file)? || !handle.unchanged(&open(current)?) {
        return Err("unstable");
    }
    Ok(report)
}
