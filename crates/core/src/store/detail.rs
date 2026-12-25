//! Device-only measurements. No original pixels, paths or document text.
use super::*;
use crate::reader::details::experimental::Sample;
use crate::reader::details::{
    paragraphs::{Paragraphs, align},
    tiles,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod links;
pub(super) const DDL:&str="
CREATE TABLE IF NOT EXISTS recording_links(id INTEGER PRIMARY KEY CHECK(id=1), payload BLOB NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS recording_basis(version INTEGER PRIMARY KEY REFERENCES versions(id) ON DELETE CASCADE,payload BLOB NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS recording_policy(id INTEGER PRIMARY KEY CHECK(id=1),payload BLOB NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS recording_detail(version INTEGER PRIMARY KEY REFERENCES versions(id) ON DELETE CASCADE,
 rule INTEGER NOT NULL,payload BLOB NOT NULL,regions BLOB) STRICT;";

#[derive(Default, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
pub(crate) struct Policy {
    #[serde(default)]
    scope_revision: i64,
    #[serde(default)]
    optional_revision: u64,
    revision: i64,
    since: i64,
    keep: bool,
}
fn policy(db: &Connection, c: &Aes256Gcm) -> Result<Policy> {
    let value: Option<Vec<u8>> = db
        .query_row("SELECT payload FROM recording_policy WHERE id=1", [], |r| {
            r.get(0)
        })
        .optional()
        .map_err(storage)?;
    match value {
        None => Ok(Policy::default()),
        Some(bytes) => {
            serde_json::from_slice(&unseal(c, b"regions:policy", &bytes)?).map_err(|_| "invalid")
        }
    }
}
fn change(db: &Connection, c: &Aes256Gcm, keep: bool, changed_scope: bool) -> Result<()> {
    let previous = policy(db, c)?;
    let revision = previous.revision.checked_add(1).ok_or("limited")?;
    let since: i64 = db
        .query_row("SELECT coalesce(max(id),0) FROM versions", [], |r| r.get(0))
        .map_err(storage)?;
    persist_policy(
        db,
        c,
        &Policy {
            optional_revision: previous.optional_revision,
            scope_revision: if changed_scope {
                revision
            } else {
                previous.scope_revision
            },
            revision,
            keep,
            since,
        },
    )
}
fn persist_policy(db: &Connection, c: &Aes256Gcm, policy: &Policy) -> Result<()> {
    let data = serde_json::to_vec(policy).map_err(|_| "invalid")?;
    db.execute(
        "INSERT OR REPLACE INTO recording_policy VALUES(1,?)",
        [seal(c, b"regions:policy", &data)?],
    )
    .map_err(storage)?;
    Ok(())
}
pub(super) fn invalidate(db: &Connection, c: &Aes256Gcm) -> Result<()> {
    change(db, c, policy(db, c)?.keep, true)?;
    // Manual links have their own scope checks. They are not a comparison cache.
    db.execute("DELETE FROM recording_basis", [])
        .map_err(storage)?;
    db.execute("DELETE FROM recording_detail", [])
        .map_err(storage)?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Extras {
    pub optional: Option<Result<Box<Sample>>>,
    pub layers: Option<Vec<crate::reader::details::layers::Item>>,
    pub paragraphs: Option<Paragraphs>,
    pub bold_runs: Option<u32>,
    pub prior_text: Option<crate::text::Tokens>,
    pub pixels: Option<Tag>,
    pub legacy: Option<Value>,
    pub policy: Option<Policy>,
    regions: Option<Grid>,
    pub facts: BTreeMap<String, i64>,
}
#[derive(Serialize, Deserialize)]
struct Grid {
    columns: u32,
    rows: u32,
    changed: Vec<u32>,
}
impl Grid {
    fn valid(&self) -> bool {
        (1..=256).contains(&self.columns)
            && (1..=256).contains(&self.rows)
            && self.changed.windows(2).all(|p| p[0] < p[1])
            && self.changed.iter().all(|&i| i < self.rows * self.columns)
    }
}
impl Extras {
    pub fn tiles(&mut self, a: &tiles::TileSet, b: &tiles::TileSet) {
        let Some(changed) = tiles::changed(a, b) else {
            return;
        };
        self.facts
            .insert("tiles_changed".into(), changed.len() as i64);
        self.facts.insert("tiles_total".into(), a.count() as i64);
        if self.policy.is_some_and(|p| p.keep) && !changed.is_empty() {
            let (w, h) = a.dimensions();
            self.regions = Some(Grid {
                columns: w.div_ceil(64),
                rows: h.div_ceil(64),
                changed,
            });
        }
    }
}

fn aad(id: i64, previous: Option<i64>) -> String {
    format!("recording:2:{id}:{previous:?}")
}
fn read<T: serde::de::DeserializeOwned>(c: &Aes256Gcm, aad: &str, data: &[u8]) -> Result<T> {
    serde_json::from_slice(&unseal(c, aad.as_bytes(), data)?).map_err(|_| "invalid")
}
fn encode(c: &Aes256Gcm, aad: &str, v: &impl Serialize) -> Result<Vec<u8>> {
    seal(
        c,
        aad.as_bytes(),
        &serde_json::to_vec(v).map_err(|_| "invalid")?,
    )
}
impl Store {
    pub(crate) fn detail_policy(&self) -> Option<Policy> {
        policy(&self.db, &self.cipher).ok()
    }
    pub fn retain_regions(&self) -> Result<bool> {
        Ok(policy(&self.db, &self.cipher)?.keep)
    }
    pub fn set_region_retention(&mut self, keep: bool, erase: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        change(&tx, &self.cipher, keep, false)?;
        if erase {
            tx.execute("UPDATE recording_detail SET regions=NULL", [])
                .map_err(storage)?;
        }
        tx.commit().map_err(storage)
    }
    pub fn comparison_regions(&self, id: i64, basis: i64, revision: i64) -> Result<Value> {
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        let p = policy(&tx, &self.cipher)?;
        if !p.keep || p.revision != revision {
            return Err("stale");
        }
        if !read_rows(&tx, &self.cipher)?
            .iter()
            .any(|r| r["id"] == id && r["previous"] == basis && r["detail_v2"]["regions"] == true)
        {
            return Err("unavailable");
        }
        let bytes:Vec<u8>=tx.query_row("SELECT d.regions FROM recording_detail d JOIN versions v ON v.id=d.version WHERE d.version=? AND v.previous=? AND d.rule=2 AND length(d.regions)<=524288",params![id,basis],|r|r.get(0)).map_err(|_|"unavailable")?;
        let grid: Grid = read(
            &self.cipher,
            &format!("grid:{}", aad(id, Some(basis))),
            &bytes,
        )?;
        if !grid.valid() {
            return Err("invalid");
        }
        Ok(json!(grid))
    }
    pub(super) fn put_detail(
        &self,
        tx: &Connection,
        id: i64,
        input: &Commit<'_>,
        x: &Extras,
    ) -> Result<()> {
        let p = policy(tx, &self.cipher)?;
        if x.policy
            .is_none_or(|old| old.scope_revision != p.scope_revision)
        {
            return Ok(());
        }
        let mut facts = x.facts.clone();
        if x.optional.is_some()
            && x.policy
                .is_none_or(|old| old.optional_revision != p.optional_revision)
        {
            // A private comparison was revoked during analysis. The version
            // itself remains valid and is committed without local measurements.
            return Ok(());
        }
        self.advance_detail(tx, id, input, x, &mut facts)?;
        if facts.is_empty() {
            return Ok(());
        }
        let key = aad(id, input.previous);
        let regions = x
            .regions
            .as_ref()
            .filter(|g| {
                g.valid()
                    && x.policy == Some(p)
                    && p.keep
                    && input.previous.is_some_and(|i| i > p.since)
            })
            .map(|g| encode(&self.cipher, &format!("grid:{key}"), g))
            .transpose()?;
        let payload = encode(&self.cipher, &key, &facts)?;
        tx.execute(
            "INSERT INTO recording_detail VALUES(?,2,?,?)",
            params![id, payload, regions],
        )
        .map_err(storage)?;
        Ok(())
    }
}
pub(super) fn project(db: &Connection, c: &Aes256Gcm, rows: &mut [Value]) -> Result<()> {
    let p = policy(db, c)?;
    let mut stmt=db.prepare("SELECT version,payload,regions IS NOT NULL FROM recording_detail WHERE rule=2 AND length(payload)<=8192 ORDER BY version").map_err(storage)?;
    let mut cursor = stmt.query([]).map_err(storage)?;
    // A correction changes one edge, not subsequent direct comparisons.
    // Suppress only older references that cross that edge.
    let mut cuts = BTreeMap::new();
    for row in rows.iter() {
        let Some(id) = row["id"].as_i64() else {
            continue;
        };
        if row.get("correction").is_some() {
            cuts.insert(id, id);
        } else if let Some(boundary) = row["previous"].as_i64().and_then(|p| cuts.get(&p)).copied()
        {
            cuts.insert(id, boundary);
        }
    }
    let mut visible = rows.iter_mut().peekable();
    while let Some(r) = cursor.next().map_err(storage)? {
        let id: i64 = r.get(0).map_err(storage)?;
        while visible.peek().is_some_and(|v| v["id"].as_i64() < Some(id)) {
            visible.next();
        }
        let Some(row) = visible.next_if(|v| v["id"] == id) else {
            continue;
        };
        if row.get("correction").is_some() {
            continue;
        }
        let basis = row["previous"].as_i64();
        let data: Vec<u8> = r.get(1).map_err(storage)?;
        let Ok(mut facts) = read::<BTreeMap<String, i64>>(c, &aad(id, basis), &data) else {
            continue;
        };
        if let Some(boundary) = cuts.get(&id) {
            facts.retain(|key, v| {
                !matches!(key.as_str(), "same_file" | "same_body" | "same_pixels")
                    || *v >= *boundary
            });
            if facts.is_empty() {
                continue;
            }
        }
        let source = if row["record"]["observation"]["source"] == "rescan" {
            "rescan"
        } else {
            "live"
        };
        let mut summary = json!({"source":source,"state":if basis.is_some(){"compared"}else{"baseline"},"basis":basis,"revision":p.revision,"facts":facts});
        if p.keep && r.get::<_, bool>(2).map_err(storage)? {
            summary["regions"] = json!(true);
        }
        row["detail_v2"] = summary;
    }
    Ok(())
}

// A head owns just the first and last 32 signatures of its own linked run.
// Consuming the previous head prevents matches across forks and replacements.
type Tag = [u8; 32];
#[derive(Serialize, Deserialize)]
struct Mark {
    id: i64,
    file: Tag,
    pixels: Option<Tag>,
    body: Option<Tag>,
}
#[derive(Default, Serialize, Deserialize)]
struct Trail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    optional: Option<(String, Box<Sample>)>,
    layers: Option<Vec<crate::reader::details::layers::Item>>,
    paragraphs: Option<Paragraphs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bold_runs: Option<u32>,
    // Separate optional field keeps the old paragraph digest list readable.
    #[serde(default)]
    paragraph_spans: Option<Vec<std::ops::Range<usize>>>,
    marks: Vec<Mark>,
}
impl Trail {
    fn advance(&mut self, next: Mark, facts: &mut BTreeMap<String, i64>) {
        if let Some(last) = self.marks.last() {
            for old in self.marks.iter().rev().skip(1) {
                let kind = if next.file == old.file && next.file != last.file {
                    "same_file"
                } else if next.pixels.is_some()
                    && next.pixels == old.pixels
                    && next.pixels != last.pixels
                    && self
                        .marks
                        .iter()
                        .rev()
                        .take_while(|m| m.id > old.id)
                        .all(|m| m.pixels.is_some())
                {
                    "same_pixels"
                } else if next.body.is_some()
                    && next.body == old.body
                    && next.body != last.body
                    && self
                        .marks
                        .iter()
                        .rev()
                        .take_while(|m| m.id > old.id)
                        .all(|m| m.body.is_some())
                {
                    "same_body"
                } else {
                    continue;
                };
                facts.insert(kind.into(), old.id);
                break;
            }
        }
        if self.marks.len() >= 33 {
            self.marks.remove(1);
        }
        self.marks.push(next);
    }
}
impl Store {
    fn advance_detail(
        &self,
        tx: &Connection,
        id: i64,
        input: &Commit<'_>,
        x: &Extras,
        facts: &mut BTreeMap<String, i64>,
    ) -> Result<()> {
        let mut trail = Trail::default();
        if let Some(old) = input.previous {
            let blob:Option<Vec<u8>>=tx.query_row("SELECT payload FROM recording_basis WHERE version=? AND length(payload)<=8388608",[old],|r|r.get(0)).optional().map_err(storage)?;
            if let Some(data) = blob {
                trail = read(&self.cipher, &format!("trail:2:{old}"), &data).unwrap_or_default();
            }
        }
        if let (Some(a), Some(b)) = (&mut trail.paragraphs, &x.paragraphs)
            && let Some(delta) = align(a, b)
        {
            a.1 = trail.paragraph_spans.take();
            if let Some((plus, minus)) =
                delta.edit_counts(a, b, x.prior_text.as_deref(), input.tokens)
            {
                facts.insert("edit_characters_added".into(), plus);
                facts.insert("edit_characters_removed".into(), minus);
            }
            facts.insert("paragraph_moves".into(), delta.moves as i64);
            facts.insert("paragraph_edits".into(), delta.edits as i64);
            facts.insert("paragraphs_added".into(), delta.added as i64);
            facts.insert("paragraphs_removed".into(), delta.removed as i64);
        }
        if let (Some(a), Some(b)) = (&trail.layers, &x.layers) {
            crate::reader::details::layers::compare(a, b, facts);
        }
        if let (Some(a), Some(b)) = (trail.bold_runs, x.bold_runs)
            && a != b
        {
            facts.insert("bold_runs_delta".into(), i64::from(b) - i64::from(a));
        }
        trail.bold_runs = x.bold_runs;
        trail.layers = x.layers.clone();
        trail.paragraphs = x.paragraphs.clone();
        trail.paragraph_spans = trail.paragraphs.as_mut().and_then(|p| p.1.take());
        let observation = &input.record["observation"];
        let before = trail.optional.take();
        if let Some(sample) = &x.optional
            && let Some(ext) = observation["format"]
                .as_str()
                .filter(|f| crate::registry::version_only(f))
        {
            facts.insert(format!("optional_format_{ext}"), 1);
            match sample {
                Ok(s) => {
                    let previous = before.filter(|(f, _)| f == ext);
                    facts.insert("optional_baseline".into(), i64::from(previous.is_none()));
                    if let Some((_, old)) = previous {
                        for (name, delta) in old.compare(s, ext) {
                            facts.insert(format!("optional_{name}"), delta);
                        }
                    } else {
                        for (name, n) in s.totals() {
                            facts.insert(format!("optional_{name}"), n);
                        }
                    }
                    trail.optional = Some((ext.to_owned(), s.clone()));
                }
                Err(_) => {
                    facts.insert("optional_unavailable".into(), 1);
                }
            }
        }
        if observation["source"] != "local_snapshot" {
            trail.marks.clear();
        }
        let mut h = self.path_mac.clone();
        h.update(b"recording:file:2\0");
        h.update(input.hash.as_bytes());
        let file = h.finalize().into_bytes().into();
        let body = if matches!(observation["format"].as_str(), Some("docx" | "hwpx")) {
            input.tokens.map(|blocks| {
                use sha2::Digest;
                Sha256::digest(blocks.as_flattened()).into()
            })
        } else {
            None
        };
        trail.advance(
            Mark {
                id,
                file,
                pixels: x.pixels,
                body,
            },
            facts,
        );
        let blob = encode(&self.cipher, &format!("trail:2:{id}"), &trail)?;
        if blob.len() > 8388608 {
            return Err("limited");
        }
        tx.execute("INSERT INTO recording_basis VALUES(?,?)", params![id, blob])
            .map_err(storage)?;
        Ok(())
    }
}

impl Store {
    /// Stopping clears comparison inputs. Erasure additionally removes just the
    /// requested numeric measurements, keeping file versions and other facts.
    pub(super) fn forget_optional(&mut self, formats: &[&str], erase: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let c = &self.cipher;
        let mut p = policy(&tx, c)?;
        p.optional_revision = p.optional_revision.checked_add(1).ok_or("limited")?;
        persist_policy(&tx, c, &p)?;
        {
            let mut scan = tx
                .prepare("SELECT version,payload FROM recording_basis ORDER BY version")
                .map_err(storage)?;
            let mut rows = scan.query([]).map_err(storage)?;
            while let Some(r) = rows.next().map_err(storage)? {
                let id: i64 = r.get(0).map_err(storage)?;
                let tag = format!("trail:2:{id}");
                let mut trail: Trail = read(c, &tag, &r.get::<_, Vec<u8>>(1).map_err(storage)?)?;
                if trail
                    .optional
                    .as_ref()
                    .is_some_and(|(f, _)| formats.contains(&f.as_str()))
                {
                    trail.optional = None;
                    tx.execute(
                        "UPDATE recording_basis SET payload=? WHERE version=?",
                        params![encode(c, &tag, &trail)?, id],
                    )
                    .map_err(storage)?;
                }
            }
        }
        if erase {
            let mut scan=tx.prepare("SELECT d.version,v.previous,d.payload FROM recording_detail d JOIN versions v ON d.version=v.id WHERE d.rule=2 ORDER BY d.version").map_err(storage)?;
            let mut rows = scan.query([]).map_err(storage)?;
            while let Some(r) = rows.next().map_err(storage)? {
                let id: i64 = r.get(0).map_err(storage)?;
                let tag = aad(id, r.get(1).map_err(storage)?);
                let mut facts: BTreeMap<String, i64> =
                    read(c, &tag, &r.get::<_, Vec<u8>>(2).map_err(storage)?)?;
                if formats
                    .iter()
                    .any(|f| facts.contains_key(&format!("optional_format_{f}")))
                {
                    facts.retain(|k, _| !k.starts_with("optional_"));
                    if facts.is_empty() {
                        tx.execute("DELETE FROM recording_detail WHERE version=?", [id])
                            .map_err(storage)?;
                    } else {
                        tx.execute(
                            "UPDATE recording_detail SET payload=? WHERE version=?",
                            params![encode(c, &tag, &facts)?, id],
                        )
                        .map_err(storage)?;
                    }
                }
            }
        }
        tx.commit().map_err(storage)
    }
}
