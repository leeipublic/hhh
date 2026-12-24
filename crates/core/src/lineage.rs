//! Local edits are an encrypted overlay. Original observations, watcher
//! predecessors, cached tokens and approved network bytes stay unchanged.
use super::*;
use crate::{
    contract::validate_record,
    import::{Batch, Completed, copy_of},
    text::{Tokens, compare_text},
};
use std::time::{Duration, Instant};

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Edit {
    // Flatten keeps existing encrypted local_edits readable in both directions.
    #[serde(flatten)]
    current: Decision,
    #[serde(default)]
    prior: Vec<Decision>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Decision {
    undo: Option<usize>,
    joint: Option<(i64, usize)>,
    day_source: Option<String>,
    day: Option<String>,
    earlier: Option<i64>,
    changes: Option<Value>,
}

fn edits(db: &Connection, cipher: &Aes256Gcm, id: i64) -> Result<Edit> {
    let raw: Option<Vec<u8>> = db
        .query_row(
            "SELECT payload FROM local_edits WHERE version=?",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    let Some(blob) = raw else {
        return Ok(Edit::default());
    };
    let bytes = unseal(cipher, format!("local-edit:{id}").as_bytes(), &blob)?;
    serde_json::from_slice(&bytes).map_err(|_| "decrypt")
}

fn write_edit(db: &Connection, cipher: &Aes256Gcm, id: i64, edit: &Edit) -> Result<()> {
    let blob = seal(
        cipher,
        format!("local-edit:{id}").as_bytes(),
        &serde_json::to_vec(edit).map_err(|_| "invalid")?,
    )?;
    db.execute(
        "INSERT OR REPLACE INTO local_edits(version,payload) VALUES(?,?)",
        params![id, blob],
    )
    .map_err(storage)?;
    Ok(())
}

fn original(db: &Connection, cipher: &Aes256Gcm, id: i64) -> Result<Version> {
    let mut stmt = db
        .prepare("SELECT id,previous,payload FROM versions WHERE id=?")
        .map_err(storage)?;
    let mut cursor = stmt.query([id]).map_err(storage)?;
    let row = cursor.next().map_err(storage)?.ok_or("unknown_record")?;
    Ok(version(cipher, row)?.1)
}

fn require_import(db: &Connection, cipher: &Aes256Gcm, id: i64) -> Result<Version> {
    let v = original(db, cipher, id)?;
    if v.record["observation"]["source"] != "historical_import" {
        return Err("not_imported");
    }
    Ok(v)
}

fn apply(mut record: Value, edit: &Decision) -> Result<Value> {
    let obs = &mut record["observation"];
    if let Some(day) = &edit.day {
        obs["date"] = json!(day);
        obs["date_source"] = json!("creator_assigned");
    }
    if edit.earlier.is_some() && edit.changes.is_none() {
        obs["state"] = json!("changed");
        let missing = obs.get("metrics").is_some() || obs["format"] == "kra";
        if let Some(limits) = obs["limits"].as_array_mut() {
            if missing && !limits.iter().any(|v| v == "missing_basis") {
                limits.push(json!("missing_basis"));
            }
            limits.retain(|reason| reason != "unordered");
            limits.push(json!("local_comparison"));
        }
    }
    if let Some(changes) = &edit.changes {
        if obs["format"] != "kra" {
            obs.as_object_mut().ok_or("invalid")?.remove("metrics");
        }
        obs["changes"] = changes.clone();
        obs["limits"] = if obs["format"] == "psd" && changes.get("mask_changed").is_none() {
            json!(["local_comparison", "unavailable"])
        } else {
            json!(["local_comparison"])
        };
        obs["state"] = json!("changed");
    }
    validate_record(&serde_json::to_vec(&record).map_err(|_| "invalid")?)
}

pub(super) fn row(db: &Connection, cipher: &Aes256Gcm, id: i64, v: Version) -> Result<Value> {
    // The decoded version belongs to this projection. Move its potentially
    // large record instead of serializing a second copy for each refresh.
    let mut row = json!({"id":id});
    row["relative"] = Value::String(v.relative);
    let mut record = v.record;
    if let Some(changes) = v.local_changes {
        row["local_changes"] = changes;
    }
    if let Some(events) = v.history {
        row["history"] = json!(events);
    }
    if let Some(evidence) = v.evidence {
        row["evidence"] = evidence;
        let state = edits(db, cipher, id)?;
        if !state.prior.is_empty() {
            row["history_revision"] = json!(state.prior.len());
            row["can_undo"] = json!(state.current.undo.is_some());
            if state.current.joint.is_some() {
                row["paired_undo"] = json!(true);
            }
        }
        let edit = state.current;
        if let Some(source) = &edit.day_source {
            row["evidence"]["assigned_source"] = json!(source);
        }
        if let Some(earlier) = edit.earlier {
            row["earlier"] = json!(earlier);
            row["link_basis"] = json!("creator_assigned");
        }
        if edit.day.is_some() || edit.earlier.is_some() {
            record = apply(record, &edit)?;
        }
    }
    row["record"] = record;
    Ok(row)
}

pub(super) fn cached(db: &Connection, cipher: &Aes256Gcm, id: i64) -> Result<Option<Tokens>> {
    let cache: Option<Vec<u8>> = db
        .query_row(
            "SELECT tokens FROM comparison_cache WHERE version=?",
            [id],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    let Some(blob) = cache else { return Ok(None) };
    let bytes = unseal(cipher, format!("tokens:1.0.0:{id}").as_bytes(), &blob)?;
    let (tokens, tail) = bytes.as_chunks::<32>();
    if !tail.is_empty() {
        return Err("decrypt");
    }
    Ok(Some(tokens.to_vec()))
}

#[path = "store/history_batch.rs"]
mod history_batch;

// A destination may have no snapshots under its current path. Conversely,
// snapshots before a vacancy belong to the old occupant of that path.
fn matching_version(
    db: &Connection,
    cipher: &Aes256Gcm,
    tag: &[u8],
    name: &str,
    hash: &str,
    generation: i64,
) -> Result<Option<i64>> {
    let Some((head, v)) = current(db, cipher, tag)? else {
        return Ok(None);
    };
    if v.relative != name {
        return Err("decrypt");
    }
    if v.hash == hash {
        return Ok(Some(head));
    }
    if head > generation {
        return Err("unstable");
    }
    let watermark: i64 = db
        .query_row(
            "SELECT watermark FROM locations WHERE path_key=? ORDER BY seq DESC LIMIT 1",
            [tag],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?
        .unwrap_or_default();
    // A copy may still match an older imported version after an edit.
    let mut stmt=db.prepare("SELECT id,previous,payload FROM versions WHERE path_key=? AND id>? AND id<? ORDER BY id DESC").map_err(storage)?;
    let mut cursor = stmt.query(params![tag, watermark, head]).map_err(storage)?;
    while let Some(row) = cursor.next().map_err(storage)? {
        let (id, v) = version(cipher, row)?;
        if v.relative != name {
            return Err("decrypt");
        }
        if v.hash == hash {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

impl Store {
    pub(crate) fn find_copy(&self, relative: &str, hash: &str) -> Result<bool> {
        let Some(original) = copy_of(Path::new(relative)) else {
            return Ok(false);
        };
        let name = original.to_str().ok_or("path")?;
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        Ok(matching_version(
            &tx,
            &self.cipher,
            &self.path_key(name),
            name,
            hash,
            i64::MAX,
        )?
        .is_some())
    }

    pub(crate) fn epoch(&self) -> Result<u64> {
        current_epoch(&self.db)
    }

    pub(crate) fn import_generation(
        &self,
        epoch: u64,
        exclusions: &[PathBuf],
        batch: Option<&Batch>,
    ) -> Result<i64> {
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        if current_epoch(&tx)? != epoch || read_grant(&tx, &self.cipher)?.exclusions != exclusions {
            return Err("stale");
        }
        if let Some(batch) = batch {
            batch.check(&tx)?;
        }
        tx.query_row("SELECT coalesce(max(id),0) FROM versions", [], |r| r.get(0))
            .map_err(storage)
    }

    pub(crate) fn import_version(
        &mut self,
        input: Commit<'_>,
        evidence: &Value,
        tracking: bool,
        generation: i64,
        exclusions: &[PathBuf],
        checkpoint: Option<(&Batch, usize)>,
    ) -> Result<bool> {
        let tag = self.path_key(input.relative);
        let original = copy_of(Path::new(input.relative));
        let canonical = original
            .as_ref()
            .and_then(|p| p.to_str())
            .unwrap_or(input.relative);
        let group = self.path_key(canonical);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if current_epoch(&tx)? != input.epoch
            || read_grant(&tx, &self.cipher)?.exclusions != exclusions
        {
            return Err("stale");
        }
        let mut same = matching_version(
            &tx,
            &self.cipher,
            &tag,
            input.relative,
            input.hash,
            generation,
        )?;
        if same.is_none() && group != tag {
            same = matching_version(&tx, &self.cipher, &group, canonical, input.hash, i64::MAX)?;
        }
        let id = match same {
            Some(id) => id,
            // Only confirmed duplicates may complete while tracking.
            None if tracking => return Err("tracking"),
            None => insert_version(&tx, &self.cipher, &tag, &input, Some(evidence), None, None)?,
        };
        if let Some(tokens) = input.tokens
            && (same.is_none()
                || !tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM comparison_cache WHERE version=?)",
                        [id],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(storage)?)
        {
            save_tokens(&tx, &self.cipher, id, tokens)?;
        }
        if let Some((batch, index)) = checkpoint {
            batch.save(
                &tx,
                &self.cipher,
                index,
                &Completed {
                    version: id,
                    identity: input.identity.to_owned(),
                    hash: input.hash.to_owned(),
                    inserted: same.is_none(),
                    conflict: same.is_none() && evidence["conflict"] == true,
                },
            )?;
        }
        tx.commit().map_err(storage)?;
        Ok(same.is_none())
    }

    fn comparison(&self, earlier: i64, later: i64, after: &Version) -> Result<Option<Value>> {
        if earlier == later {
            return Err("invalid_link");
        }
        let before = original(&self.db, &self.cipher, earlier)?;

        if before.hash == after.hash
            || before.record["observation"]["format"] != after.record["observation"]["format"]
        {
            return Err("invalid_link");
        }
        // Both snapshots are immutable. Do the expensive work outside the write lock.
        let changes = if after.record["observation"]["format"] == "docx" {
            let a = cached(&self.db, &self.cipher, earlier)?.ok_or("missing_basis")?;
            let b = cached(&self.db, &self.cipher, later)?.ok_or("missing_basis")?;
            let (added, removed) =
                compare_text(&a, &b, Instant::now() + Duration::from_secs(30)).ok_or("limited")?;
            Some(json!({"characters_added":added,"characters_removed":removed}))
        } else if let (Some(a), Some(b)) = (
            cached(&self.db, &self.cipher, earlier)?,
            cached(&self.db, &self.cipher, later)?,
        ) {
            if after.record["observation"]["format"] == "hwpx" {
                crate::hwpx::compare(&a, &b)
            } else {
                crate::reader::linked(&a, &b)
            }
        } else {
            None
        };
        Ok(changes)
    }

    pub fn confirm_edge(&mut self, earlier: i64, later: i64) -> Result<Value> {
        self.edit_history(later, None, HistoryEdit::Link(earlier))
    }

    pub fn separate(&mut self, later: i64) -> Result<()> {
        self.edit_history(later, None, HistoryEdit::Separate)
            .map(drop)
    }

    pub fn assign_day(&mut self, id: i64, day: Option<&str>) -> Result<()> {
        self.edit_history(id, None, HistoryEdit::Date(day, None))
            .map(drop)
    }

    /// The desktop sends the revision it displayed. Offline callers can omit
    /// it, but a concurrent edit during comparison still loses the race.
    pub fn edit_history(
        &mut self,
        id: i64,
        expected: Option<usize>,
        action: HistoryEdit<'_>,
    ) -> Result<Value> {
        let epoch = self.epoch()?;
        let snapshot = require_import(&self.db, &self.cipher, id)?;
        let mut edit = edits(&self.db, &self.cipher, id)?;
        let revision = edit.prior.len();
        if expected.is_some_and(|n| n != revision) {
            return Err("stale");
        }
        let mut next = edit.current.clone();
        next.undo = Some(revision);
        next.joint = None;
        let mut pair = None;
        let mut check_parent = false;
        match action {
            HistoryEdit::Date(day, source) => {
                let origin = match (day, source) {
                    (None, None) => None,
                    (Some(_), None | Some("manual")) => Some("manual"),
                    (Some(day), Some(kind @ ("file" | "embedded"))) => {
                        let name = if kind == "file" {
                            "file_day"
                        } else {
                            "embedded_day"
                        };
                        if snapshot.evidence.as_ref().and_then(|e| e[name].as_str()) != Some(day) {
                            return Err("invalid_date");
                        }
                        Some(kind)
                    }
                    _ => return Err("invalid_date"),
                };
                if day.is_some_and(|s| s.len() != 10) {
                    return Err("invalid_date");
                }
                next.day = day.map(str::to_owned);
                next.day_source = origin.map(str::to_owned);
            }
            HistoryEdit::Separate => {
                next.earlier = None;
                next.changes = None;
            }
            HistoryEdit::Link(earlier) => {
                // Do not compare an excluded predecessor, even if a stale
                // dialog still knows its numeric ID.
                check_access(&self.db, &self.cipher, id, Some(earlier))?;
                next.changes = self.comparison(earlier, id, &snapshot)?;
                next.earlier = Some(earlier);
                check_parent = true;
            }
            HistoryEdit::Insert {
                middle,
                middle_revision,
            } => {
                let first = edit.current.earlier.ok_or("invalid_link")?;
                if first == middle || middle == id {
                    return Err("invalid_link");
                }
                check_access(&self.db, &self.cipher, id, Some(middle))?;
                check_access(&self.db, &self.cipher, middle, Some(first))?;
                let b = require_import(&self.db, &self.cipher, middle)?;
                let history = edits(&self.db, &self.cipher, middle)?;
                if history.prior.len() != middle_revision || history.current.earlier.is_some() {
                    return Err("stale");
                }
                // Both comparisons finish before taking the SQLite writer.
                let mut between = history.current.clone();
                between.earlier = Some(first);
                between.changes = self.comparison(first, middle, &b)?;
                between.undo = Some(middle_revision);
                between.joint = Some((id, revision));
                next.earlier = Some(middle);
                next.changes = self.comparison(middle, id, &snapshot)?;
                next.joint = Some((middle, middle_revision));
                apply(b.record, &between)?;
                pair = Some((middle, history, between));
                check_parent = true;
            }
            HistoryEdit::Undo => {
                if let Some((other, index)) = edit.current.joint {
                    let history = edits(&self.db, &self.cipher, other)?;
                    // Never roll back an independent edit on the other row.
                    if history.current.undo != Some(index)
                        || history.current.joint != Some((id, edit.current.undo.ok_or("stale")?))
                    {
                        return Err("stale");
                    }
                    let restore = history.prior.get(index).cloned().ok_or("stale")?;
                    pair = Some((other, history, restore));
                }
                next = edit
                    .current
                    .undo
                    .and_then(|i| edit.prior.get(i))
                    .cloned()
                    .ok_or("stale")?;
                check_parent = next.earlier.is_some() && next.earlier != edit.current.earlier;
            }
        }
        let mut record = apply(snapshot.record, &next).map_err(|_| match action {
            HistoryEdit::Date(..) => "invalid_date",
            _ => "invalid",
        })?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if edits(&tx, &self.cipher, id)?.prior.len() != revision {
            return Err("stale");
        }
        check_access(
            &tx,
            &self.cipher,
            id,
            if check_parent { next.earlier } else { None },
        )?;
        if current_epoch(&tx)? != epoch {
            return Err("stale");
        }
        let paired_id = pair.as_ref().map(|p| p.0);
        if let Some((other, mut history, restored)) = pair {
            if edits(&tx, &self.cipher, other)?.prior.len() != history.prior.len() {
                return Err("stale");
            }
            check_access(&tx, &self.cipher, other, restored.earlier)?;
            history.prior.push(history.current);
            history.current = restored;
            write_edit(&tx, &self.cipher, other, &history)?;
        }
        edit.prior.push(edit.current);
        edit.current = next;
        write_edit(&tx, &self.cipher, id, &edit)?;
        if check_parent || edit.current.earlier.is_some() || paired_id.is_some() {
            let rows = read_rows(&tx, &self.cipher)?;
            if let Some(other) = paired_id {
                check_chain(&rows, other)?;
            }
            if check_parent {
                check_chain(&rows, id)?;
            }
            // An assigned day may survive the parent becoming private. Return
            // the same filtered result as the project view in that case.
            record = rows
                .into_iter()
                .find(|r| r["id"] == id)
                .ok_or("outside_scope")?["record"]
                .take();
        }
        tx.commit().map_err(storage)?;
        Ok(record["observation"].take())
    }
}

#[derive(Clone, Copy)]
pub enum HistoryEdit<'a> {
    Date(Option<&'a str>, Option<&'a str>),
    Link(i64),
    Insert { middle: i64, middle_revision: usize },
    Separate,
    Undo,
}

fn check_access(db: &Connection, cipher: &Aes256Gcm, id: i64, parent: Option<i64>) -> Result<()> {
    let grant = read_grant(db, cipher)?;
    let scope = crate::scope::Scope::new(&grant.path, &grant.exclusions)?;
    if grant.identity != Some(scope.root_identity()?) {
        return Err("root_changed");
    }
    for key in std::iter::once(id).chain(parent) {
        scope.approved(&grant.path.join(original(db, cipher, key)?.relative))?;
    }
    if !grant.exclusions.is_empty() {
        let rows = read_rows(db, cipher)?;
        for key in std::iter::once(id).chain(parent) {
            if !rows.iter().any(|r| r["id"] == key) {
                return Err("outside_scope");
            }
        }
    }
    Ok(())
}

// Walk the actual projected edges, including explicit live corrections.
// Version IDs need not be chronological for historical imports.
pub(super) fn check_chain(rows: &[Value], start: i64) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    let mut cursor = Some(start);
    while let Some(id) = cursor {
        if !seen.insert(id) {
            return Err("cycle");
        }
        let index = rows
            .binary_search_by_key(&id, |r| r["id"].as_i64().unwrap_or(0))
            .map_err(|_| "outside_scope")?;
        let row = &rows[index];
        cursor = row["earlier"].as_i64().or_else(|| row["previous"].as_i64());
    }
    Ok(())
}

// Keep the creator's day, but withhold all comparisons derived from a
// predecessor that is no longer visible within this grant.
pub(super) fn hide_parent(db: &Connection, cipher: &Aes256Gcm, row: &mut Value) -> Result<()> {
    let id = row["id"].as_i64().ok_or("decrypt")?;
    let mut current = edits(db, cipher, id)?.current;
    current.earlier = None;
    current.changes = None;
    row["record"] = apply(require_import(db, cipher, id)?.record, &current)?;
    let object = row.as_object_mut().ok_or("invalid")?;
    object.remove("earlier");
    object.remove("link_basis");
    Ok(())
}
