//! Windows. Private working copy for a temporarily busy WAL writer. The
//! observer still performs normal admission, claim, two reads and sealing.
//! The database image and the deferred batches never leave RAM. Only the
//! encrypted admission and claim receipts use a separate FULL-sync journal.
//! A restart never trusts a partial attempt: normal recovery always scans
//! the entire approved root, including when no live tickets were published.
use super::*;
use rusqlite::{
    backup,
    hooks::{AuthAction, AuthContext, Authorization},
    params_from_iter,
    types::Value as Cell,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const LIMIT: u64 = 16 * 1024 * 1024;
// The page image and pending deltas have separate budgets. A large history
// must not let concurrent observers reserve unbounded memory.
const IMAGE: u64 = 128 * 1024 * 1024;
static RESERVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
struct Reservation(u64);
impl Reservation {
    fn new(size: u64) -> Result<Self> {
        use std::sync::atomic::Ordering::Relaxed;
        let reserve = size + LIMIT;
        RESERVED
            .try_update(Relaxed, Relaxed, |held| {
                (held + reserve <= 2 * (IMAGE + LIMIT)).then_some(held + reserve)
            })
            .map_err(|_| "limited")?;
        Ok(Self(reserve))
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        RESERVED.fetch_sub(self.0, std::sync::atomic::Ordering::Relaxed);
    }
}
// Indexed by the private change log. No SQL identifiers come from a database.
// Immutable data may only be appended. Other tables are not writable here.
const TABLES: &[(&str, &str, bool)] = &[
    ("versions", "id,path_key,previous,payload", true),
    (
        "live_file_revisions",
        "file_id,revision,version,path_key,payload",
        true,
    ),
    ("comparison_cache", "version,tokens", false),
    ("bindings", "version,identity", false),
    ("local_edits", "version,payload", true),
    ("recording_detail", "version,rule,payload,regions", true),
    ("recording_basis", "version,payload", false),
    ("scene_images", "tag,image", true),
    ("scenes", "id,version,tag,body", true),
    ("scene_settings", "id,value", false),
    (
        "live_intents",
        "seq,epoch,path_key,expected_head,payload",
        false,
    ),
    ("live_job_state", "seq,payload", false),
    (
        "live_scan_checkpoint",
        "generation,root,epoch,intent_seq,version_id,location_seq,proof",
        false,
    ),
    ("live_scan_state", "root,epoch,payload", false),
];
const SEQS: [&str; 2] = ["live_intents", "live_scan_checkpoint"];

fn version(c: &Connection) -> Result<i64> {
    c.query_row("PRAGMA main.data_version", [], |r| r.get(0))
        .map_err(storage)
}
fn valid_grant(s: &Store, epoch: u64) -> Result<()> {
    if !s.owns_epoch(epoch)? {
        return Err("stale");
    }
    let g = read_grant(&s.db, &s.cipher)?;
    let scope = crate::scope::Scope::new(&g.path, &g.exclusions)?;
    if g.identity.as_deref() != Some(scope.root_identity()?.as_str()) {
        return Err("root_changed");
    }
    Ok(())
}
fn authorize(ctx: AuthContext<'_>) -> Authorization {
    use AuthAction::*;
    let allow = match ctx.action {
        Insert { table_name } | Update { table_name, .. } | Delete { table_name } => {
            match ctx.database_name {
                Some("main") => TABLES.iter().any(|(n, ..)| *n == table_name),
                Some("temp") => table_name == "affected_rows",
                Some("receipts") => table_name == "hhh_wait_tickets" && ctx.accessor.is_some(),
                _ => false,
            }
        }
        Pragma {
            pragma_name,
            pragma_value,
        } => {
            pragma_value.is_none()
                && matches!(
                    pragma_name,
                    "busy_timeout" | "user_version" | "data_version" | "table_info"
                )
        }
        Read { .. } | Select | Function { .. } | Transaction { .. } | Savepoint { .. } => true,
        _ => false,
    };
    if allow {
        Authorization::Allow
    } else {
        Authorization::Deny
    }
}
fn sequences(db: &Connection) -> Result<[i64; 2]> {
    let mut seqs = [0; 2];
    for (i, table) in SEQS.iter().enumerate() {
        seqs[i] = db
            .query_row(
                "SELECT seq FROM main.sqlite_sequence WHERE name=?",
                [table],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?
            .unwrap_or(0);
    }
    Ok(seqs)
}
type Image = Option<Vec<Cell>>;
fn fetch(db: &Connection, i: usize, k: i64) -> Result<Image> {
    let (name, cols, _) = TABLES[i];
    let query = format!("SELECT {cols} FROM main.{name} WHERE rowid=?");
    db.query_row(&query, [k], |r| {
        (0..r.as_ref().column_count())
            .map(|j| r.get::<_, Cell>(j))
            .collect::<rusqlite::Result<Vec<_>>>()
    })
    .optional()
    .map_err(storage)
}
struct Change {
    table: usize,
    key: i64,
    before: Image,
    after: Image,
}
pub(crate) struct Changes {
    rows: Vec<Change>,
    before: [i64; 2],
    after: [i64; 2],
}
impl Changes {
    pub fn appended_paths(&self) -> impl Iterator<Item = &[u8]> {
        self.rows.iter().filter_map(|x| {
            if TABLES[x.table].0 != "versions" {
                return None;
            }
            match x.after.as_ref()?.get(1)? {
                Cell::Blob(k) => Some(k.as_slice()),
                _ => None,
            }
        })
    }
    pub fn empty(&self) -> bool {
        self.rows.is_empty() && self.before == self.after
    }
}
pub(crate) struct Wait {
    pub work: Store,
    _dir: tempfile::TempDir,
    deadline: Instant,
    original: i64,
    local: u64,
    epoch: u64,
    _reservation: Reservation,
    count: usize,
    previous: BTreeMap<(usize, i64), Image>,
    seq: [i64; 2],
}
impl Store {
    pub(crate) fn contended(&self, grace: Duration) -> Result<bool> {
        let wait = self.writer_timeout()?;
        Ok(self.reserve_writer(grace, wait)?.is_none())
    }
}
fn check_schema(db: &Connection) -> Result<()> {
    let has_name:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE lower(name) IN ('hhh_wait_tickets','affected_rows'))",[],|r|r.get(0)).map_err(storage)?;
    if has_name {
        return Err("schema");
    }
    let mut triggers = db
        .prepare("SELECT sql FROM main.sqlite_schema WHERE type='trigger'")
        .map_err(storage)?;
    let mut sql = triggers
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(storage)?;
    if let Some(text) = sql.next() {
        let canonical = |s: &str| {
            s.split_whitespace()
                .collect::<String>()
                .to_ascii_lowercase()
        };
        if canonical(&text.map_err(storage)?)
            != canonical(
                "CREATE TRIGGER clean_live_job AFTER DELETE ON live_intents BEGIN DELETE FROM live_job_state WHERE seq=OLD.seq; END",
            )
            || sql.next().is_some()
        {
            return Err("schema");
        }
    }
    for (t, cols, _) in TABLES {
        let names: String = db
            .query_row(
                "SELECT coalesce(group_concat(name,','),'') FROM pragma_table_info(?)",
                [t],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if names != *cols {
            return Err("schema");
        }
    }
    Ok(())
}
impl Wait {
    pub fn start(s: &Store, path: &Path, epoch: u64) -> Result<Self> {
        let deadline = Instant::now() + s.writer_timeout()?;
        let original = version(&s.db)?;
        let read = s.db.unchecked_transaction().map_err(storage)?;
        valid_grant(s, epoch)?;
        let size = read
            .query_row(
                "SELECT page_size*page_count FROM pragma_page_size,pragma_page_count",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(storage)?;
        if !(0..=IMAGE as i64).contains(&size) {
            return Err("limited");
        }
        check_schema(&read)?;
        let reservation = Reservation::new(size as u64)?;
        let mut db = Connection::open_in_memory().map_err(storage)?;
        db.execute_batch("PRAGMA temp_store=MEMORY;PRAGMA trusted_schema=OFF;")
            .map_err(storage)?;
        {
            let b = backup::Backup::new(&read, &mut db).map_err(storage)?;
            if !matches!(b.step(-1).map_err(storage)?, backup::StepResult::Done) {
                return Err("storage");
            }
        }
        read.commit().map_err(storage)?;
        let page_size = db
            .query_row("PRAGMA main.page_size", [], |r| r.get::<_, i64>(0))
            .map_err(storage)?;
        if !(512..=65536).contains(&page_size) {
            return Err("schema");
        }
        let pages = (size + LIMIT as i64) / page_size;
        db.execute_batch(&format!("PRAGMA foreign_keys=ON;PRAGMA recursive_triggers=ON;PRAGMA main.max_page_count={pages};")).map_err(storage)?;
        let seq = sequences(&db)?;
        let dir = tempfile::Builder::new()
            .prefix(".hhh-observe-")
            .tempdir_in(path.parent().ok_or("storage")?)
            .map_err(|_| "storage")?;
        db.execute(
            "ATTACH ? AS receipts",
            [dir.path().join("intent.sqlite").to_str().ok_or("path")?],
        )
        .map_err(storage)?;
        db.execute_batch("PRAGMA receipts.synchronous=FULL;PRAGMA receipts.page_size=4096;PRAGMA receipts.max_page_count=1024;
          CREATE TABLE receipts.hhh_wait_tickets(seq INTEGER, proof BLOB NOT NULL) STRICT;
          CREATE TEMP TABLE affected_rows(t INTEGER,r INTEGER,PRIMARY KEY(t,r)) WITHOUT ROWID;
          CREATE TEMP TRIGGER admit_log AFTER UPDATE ON main.live_intents BEGIN
              INSERT INTO hhh_wait_tickets VALUES(new.seq,new.payload); END;
          CREATE TEMP TRIGGER claim_log AFTER INSERT ON main.live_job_state BEGIN
              INSERT INTO hhh_wait_tickets VALUES(new.seq,new.payload); END;
          CREATE TEMP TRIGGER retry_log AFTER UPDATE ON main.live_job_state BEGIN
              INSERT INTO hhh_wait_tickets VALUES(new.seq,new.payload); END;
        ").map_err(storage)?;
        for (i, (table, _, append)) in TABLES.iter().enumerate() {
            for (kind, alias) in [("insert", "new"), ("update", "new"), ("delete", "old")] {
                let action = if *append && kind != "insert" {
                    "SELECT RAISE(ABORT,'immutable');".to_string()
                } else {
                    format!(
                        "INSERT INTO affected_rows VALUES({i},{alias}.rowid) ON CONFLICT DO NOTHING;"
                    )
                };
                db.execute_batch(&format!("CREATE TEMP TRIGGER q{i}_{kind} AFTER {kind} ON main.{table} BEGIN {action} END;")).map_err(storage)?;
            }
        }
        db.authorizer(Some(authorize)).map_err(storage)?;
        let work = Store {
            db,
            cipher: s.cipher.clone(),
            path_mac: s.path_mac.clone(),
        };
        let out = Self {
            work,
            _dir: dir,
            deadline,
            original,
            epoch,
            local: s.db.total_changes(),
            _reservation: reservation,
            count: 0,
            previous: BTreeMap::new(),
            seq,
        };
        out.check(s)?;
        Ok(out)
    }
    pub fn check(&self, s: &Store) -> Result<()> {
        if s.db.total_changes() != self.local || version(&s.db)? != self.original {
            return Err("stale");
        }
        if Instant::now() >= self.deadline {
            return Err("storage");
        }
        valid_grant(s, self.epoch)?;
        if version(&s.db)? != self.original {
            return Err("stale");
        }
        Ok(())
    }
    pub fn capture(&mut self, s: &Store) -> Result<Changes> {
        self.check(s)?;
        let db = &self.work.db;
        let mut rows = Vec::new();
        let mut changed = db
            .prepare("SELECT t,r FROM temp.affected_rows ORDER BY t,r")
            .map_err(storage)?;
        let keys = changed
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)?))
            })
            .map_err(storage)?;
        for key in keys {
            let (i, k) = key.map_err(storage)?;
            let &(name, _, append) = TABLES.get(i).ok_or("storage")?;
            // Only the unavailable marker and chain tip are outputs. A
            // receipt can never create, revoke or rotate the capture token.
            if name == "scene_settings" && !matches!(k, 2 | 3) {
                return Err("stale");
            }
            let after = fetch(db, i, k)?;
            let before = match self.previous.get(&(i, k)) {
                Some(v) => v.clone(),
                None => fetch(&s.db, i, k)?,
            };
            if append && (before.is_some() || after.is_none()) {
                return Err("stale");
            }
            self.count += 64;
            for c in before.iter().chain(after.iter()).flatten() {
                self.count += match c {
                    Cell::Blob(b) => b.len(),
                    Cell::Integer(_) | Cell::Null => 8,
                    _ => return Err("storage"),
                };
            }
            if self.count > LIMIT as usize {
                return Err("limited");
            }
            self.previous.insert((i, k), after.clone());
            if before != after {
                rows.push(Change {
                    table: i,
                    key: k,
                    before,
                    after,
                });
            }
        }
        db.execute("DELETE FROM temp.affected_rows", [])
            .map_err(storage)?;
        let after = sequences(db)?;
        let before = std::mem::replace(&mut self.seq, after);
        Ok(Changes {
            rows,
            before,
            after,
        })
    }
    pub fn apply(&mut self, s: &Store, parts: Vec<Changes>) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&s.db, TransactionBehavior::Immediate)
            .map_err(storage)?;
        self.check(s)?;
        for c in parts {
            c.publish(&tx)?;
        }
        if Instant::now() >= self.deadline {
            return Err("storage");
        }
        valid_grant(s, self.epoch)?;
        tx.commit().map_err(storage)?;
        self.local = s.db.total_changes();
        Ok(())
    }
}
impl Changes {
    fn publish(self, tx: &Connection) -> Result<()> {
        if sequences(tx)? != self.before {
            return Err("stale");
        }
        for x in &self.rows {
            if fetch(tx, x.table, x.key)? != x.before {
                return Err("stale");
            }
        }
        // Remove dependent claims before their intents (including the
        // compatible cleanup trigger); immutable history is never removed.
        for x in self.rows.iter().rev().filter(|x| x.after.is_none()) {
            let (name, _, immutable) = TABLES[x.table];
            if immutable
                || tx
                    .execute(&format!("DELETE FROM main.{name} WHERE rowid=?"), [x.key])
                    .map_err(storage)?
                    != 1
            {
                return Err("stale");
            }
        }
        for x in &self.rows {
            let Some(values) = &x.after else { continue };
            let (name, cols, immutable) = TABLES[x.table];
            let n = if x.before.is_some() {
                if immutable {
                    return Err("stale");
                }
                let set = cols
                    .split(',')
                    .map(|c| format!("{c}=?"))
                    .collect::<Vec<_>>()
                    .join(",");
                tx.execute(
                    &format!("UPDATE main.{name} SET {set} WHERE rowid=?"),
                    params_from_iter(values.iter().chain([&Cell::Integer(x.key)])),
                )
            } else {
                let markers = ",?".repeat(values.len());
                tx.execute(
                    &format!("INSERT INTO main.{name}(rowid,{cols}) VALUES(?{markers})"),
                    params_from_iter([&Cell::Integer(x.key)].into_iter().chain(values)),
                )
            }
            .map_err(storage)?;
            if n != 1 {
                return Err("stale");
            }
        }
        for (i, table) in SEQS.iter().enumerate() {
            let wanted = self.after[i];
            if wanted < self.before[i] {
                return Err("stale");
            }
            if sequences(tx)?[i] < wanted
                && tx
                    .execute(
                        "UPDATE main.sqlite_sequence SET seq=? WHERE name=?",
                        params![wanted, table],
                    )
                    .map_err(storage)?
                    == 0
            {
                tx.execute(
                    "INSERT INTO main.sqlite_sequence(name,seq) VALUES(?,?)",
                    params![table, wanted],
                )
                .map_err(storage)?;
            }
        }
        if sequences(tx)? != self.after {
            return Err("stale");
        }
        for x in &self.rows {
            if fetch(tx, x.table, x.key)? != x.after {
                return Err("stale");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "contention_tests.rs"]
mod tests;
