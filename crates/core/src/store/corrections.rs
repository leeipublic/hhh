//! Local, reversible overlays. Never change a snapshot, cache, active writer
//! binding, historical import, or approved publication in response to a link.
use super::*;
use std::collections::BTreeMap;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum Correction {
    Separate,
    Link(i64),
    Restore,
}

fn aad(seq: i64, id: i64) -> String {
    format!("live-correction:1:{seq}:{id}")
}
fn live(tx: &Connection, cipher: &Aes256Gcm, id: i64) -> Result<Version> {
    let mut stmt = tx
        .prepare("SELECT id,previous,payload FROM versions WHERE id=?")
        .map_err(storage)?;
    let mut rows = stmt.query([id]).map_err(storage)?;
    let (_, v) = version(
        cipher,
        rows.next().map_err(storage)?.ok_or("unknown_record")?,
    )?;
    if v.epoch.is_none() || v.evidence.is_some() {
        return Err("invalid_link");
    }
    Ok(v)
}
impl Store {
    /// A manually linked predecessor must be earlier on this device. This
    /// makes cycles impossible even across many corrections and reversals.
    pub fn correct(&mut self, id: i64, action: Correction) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let target = live(&tx, &self.cipher, id)?;
        let grant = read_grant(&tx, &self.cipher)?;
        let scope = crate::scope::Scope::new(&grant.path, &grant.exclusions)?;
        if grant.identity != Some(scope.root_identity()?) {
            return Err("root_changed");
        }
        scope.approved(&grant.path.join(&target.relative))?;
        if let Correction::Link(parent) = action {
            if parent >= id || parent <= 0 {
                return Err("invalid_link");
            }
            let prior = live(&tx, &self.cipher, parent)?;
            scope.approved(&grant.path.join(&prior.relative))?;
            if prior.record["observation"]["format"] != target.record["observation"]["format"]
                || prior.hash == target.hash
            {
                return Err("invalid_link");
            }
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS live_corrections(
          seq INTEGER PRIMARY KEY,version INTEGER NOT NULL REFERENCES versions(id),payload BLOB NOT NULL
        ) STRICT; CREATE INDEX IF NOT EXISTS live_revision ON live_corrections(version,seq DESC);").map_err(storage)?;
        let seq: i64 = tx
            .query_row(
                "SELECT coalesce(max(seq),0)+1 FROM live_corrections",
                [],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let data = seal(
            &self.cipher,
            aad(seq, id).as_bytes(),
            &serde_json::to_vec(&action).map_err(|_| "invalid")?,
        )?;
        tx.execute(
            "INSERT INTO live_corrections VALUES(?,?,?)",
            params![seq, id, data],
        )
        .map_err(storage)?;
        // Reject invalid projections before making them visible to readers.
        let rows = read_rows(&tx, &self.cipher)?;
        if action != Correction::Separate {
            lineage::check_chain(&rows, id)?;
        }
        // A correction is an overlay. Discard mutable comparison bases, but
        // retain immutable evidence for Restore and for unrelated files.
        tx.execute("DELETE FROM recording_basis", [])
            .map_err(storage)?;
        tx.commit().map_err(storage)
    }
}

pub(super) fn project(db: &Connection, cipher: &Aes256Gcm, rows: &mut [Value]) -> Result<()> {
    let mut destinations = BTreeMap::<i64, Vec<String>>::new();
    if db.table_exists(None, "locations").map_err(storage)? {
        let mut stmt=db.prepare("SELECT seq,watermark,head,path_key,payload FROM locations WHERE head IS NOT NULL ORDER BY seq").map_err(storage)?;
        let mut cursor = stmt.query([]).map_err(storage)?;
        while let Some(r) = cursor.next().map_err(storage)? {
            let id: i64 = r.get(2).map_err(storage)?;
            let tag: [u8; 32] = r.get(3).map_err(storage)?;
            let blob: Vec<u8> = r.get(4).map_err(storage)?;
            let data = unseal(
                cipher,
                &location_aad(
                    r.get(0).map_err(storage)?,
                    r.get(1).map_err(storage)?,
                    Some(id),
                    &tag,
                ),
                &blob,
            )?;
            destinations
                .entry(id)
                .or_default()
                .push(String::from_utf8(data).map_err(|_| "decrypt")?);
        }
    }
    // Physical locations follow authenticated observations only. Manual links
    // are applied later and cannot move an unrelated file in the tree.
    for row in rows.iter_mut().rev() {
        let id = row["id"].as_i64().ok_or("decrypt")?;
        if let Some(paths) = destinations.remove(&id) {
            let path = paths.last().ok_or("decrypt")?;
            if row["relative"] != *path {
                row["currentRelative"] = json!(path);
            }
            // Keep intermediate locations even when a file returned to its
            // original path. Collapse repeat visits in the local tree only.
            let mut seen = std::collections::BTreeSet::new();
            let past: Vec<_> = paths
                .iter()
                .filter(|p| *p != path && row["relative"] != **p && seen.insert(*p))
                .collect();
            if !past.is_empty() {
                row["priorRelatives"] = json!(past);
            }
            if let Some(prior) = row["previous"].as_i64() {
                destinations.entry(prior).or_default().extend(paths);
            }
        }
    }
    if !db.table_exists(None, "live_corrections").map_err(storage)? {
        return Ok(());
    }
    let mut stmt = db
        .prepare(
            "SELECT seq,version,payload FROM live_corrections WHERE seq IN
        (SELECT max(seq) FROM live_corrections GROUP BY version)",
        )
        .map_err(storage)?;
    let mut cursor = stmt.query([]).map_err(storage)?;
    while let Some(r) = cursor.next().map_err(storage)? {
        let seq: i64 = r.get(0).map_err(storage)?;
        let id: i64 = r.get(1).map_err(storage)?;
        let blob: Vec<u8> = r.get(2).map_err(storage)?;
        let correction: Correction =
            serde_json::from_slice(&unseal(cipher, aad(seq, id).as_bytes(), &blob)?)
                .map_err(|_| "decrypt")?;
        let index = rows
            .binary_search_by_key(&id, |v| v["id"].as_i64().unwrap_or(0))
            .map_err(|_| "decrypt")?;
        let row = &mut rows[index];
        let (previous, state, marker, reason) = match correction {
            Correction::Restore => continue,
            Correction::Link(parent) => (Some(parent), "changed", "linked", "missing_basis"),
            Correction::Separate => (None, "baseline", "separated", "baseline"),
        };
        row["correction"] = json!(marker);
        row["previous"] = json!(previous);
        row["record"]["observation"]["state"] = json!(state);
        withhold_change(row, reason)?;
    }
    Ok(())
}

pub(super) fn withhold_change(row: &mut Value, reason: &str) -> Result<()> {
    row.as_object_mut()
        .ok_or("invalid")?
        .remove("local_changes");
    let obs = &mut row["record"]["observation"];
    obs.as_object_mut().ok_or("invalid")?.remove("changes");
    let limits = obs["limits"].as_array_mut().ok_or("invalid")?;
    limits.retain(|v| {
        !matches!(
            v.as_str(),
            Some("local_comparison" | "baseline" | "missing_basis")
        )
    });
    limits.push(json!(reason));
    crate::contract::validate_record(&serde_json::to_vec(&row["record"]).map_err(|_| "invalid")?)?;
    Ok(())
}
