//! Separate local activity ledger. Only a verified host may feed samples.
//! No project key, process name, input sample, or window information is stored.
use super::*;
use crate::activity::{Activity, AppId, Execution, Interval, Sample, daily_totals};
use rusqlite::OpenFlags;
use std::{cell::Cell, collections::BTreeMap};

struct Grants {
    revision: i64,
    payload: Vec<u8>,
    apps: Vec<AppId>,
}
impl Grants {
    fn read(db: &Connection, cipher: &Aes256Gcm) -> Result<Self> {
        let (revision, payload): (i64, Vec<u8>) = db
            .query_row(
                "SELECT revision,payload FROM consent_grants WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage)?;
        let apps: Vec<AppId> = serde_json::from_slice(&unseal(
            cipher,
            format!("consent:{revision}").as_bytes(),
            &payload,
        )?)
        .map_err(|_| "decrypt")?;
        // Writers serialize the ordered, unique set of nonzero identities.
        if revision < 0
            || apps.iter().any(|a| a.0 == [0; 32])
            || apps.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err("decrypt");
        }
        Ok(Self {
            revision,
            payload,
            apps,
        })
    }
    fn verify(&self, db: &Connection, cipher: &Aes256Gcm) -> Result<()> {
        let current = Self::read(db, cipher)?;
        if self.revision != current.revision
            || self.payload != current.payload
            || self.apps != current.apps
        {
            return Err("stale");
        }
        Ok(())
    }
}
enum Erase {
    None,
    App(AppId),
    All,
}

pub struct Ledger {
    db: Connection,
    cipher: Aes256Gcm,
    index: [u8; 32],
    boot: [u8; 16],
    clock: Activity,
    grants: Grants,
    failed: Cell<bool>,
}

impl Ledger {
    /// The caller owns a per-user vault key and a stable random identifier
    /// for the current boot's monotonic clock, independent of project files.
    pub fn open(path: &Path, key: [u8; 32], boot: [u8; 16]) -> Result<Self> {
        if boot == [0; 16] || key == [0; 32] {
            return Err("identity");
        }
        // Resolve only the private parent (e.g. /var on macOS), not the file.
        let parent = path.parent().ok_or("path")?;
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let path = parent
            .canonicalize()
            .map_err(|_| "path")?
            .join(path.file_name().ok_or("path")?);
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(storage)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;PRAGMA secure_delete=ON;PRAGMA synchronous=FULL;",
        )
        .map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let cipher = cipher(&mac(&key, b"activity:1"));
        let index = mac(&key, b"activity:index:1");
        let tables: i64 = tx
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE type='table'",
                [],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if tables == 0 {
            tx.execute_batch("CREATE TABLE consent_grants(id INTEGER PRIMARY KEY CHECK(id=1),revision INTEGER NOT NULL,payload BLOB NOT NULL) STRICT;
                CREATE TABLE intervals(id BLOB PRIMARY KEY,app_key BLOB NOT NULL,payload BLOB NOT NULL) STRICT;
                CREATE INDEX by_app ON intervals(app_key);").map_err(storage)?;
            let blob = seal(&cipher, b"consent:0", b"[]")?;
            tx.execute("INSERT INTO consent_grants VALUES(1,0,?)", [blob])
                .map_err(storage)?;
        }
        let grants = Grants::read(&tx, &cipher)?;
        tx.commit().map_err(storage)?;
        Ok(Self {
            db,
            cipher,
            index,
            boot,
            clock: Activity::restore(grants.apps.iter().copied()),
            grants,
            failed: Cell::new(false),
        })
    }
    pub fn running(&mut self, live: impl IntoIterator<Item = Execution>) {
        self.clock.running(live)
    }
    pub fn enabled(&self, execution: Execution) -> bool {
        !self.failed.get() && self.clock.enabled(execution)
    }
    pub fn remembered(&self, app: AppId) -> bool {
        !self.failed.get() && self.clock.persistent().contains(&app)
    }
    pub fn interrupt(&mut self) {
        self.clock.interrupt()
    }
    pub fn grant(&mut self, execution: Execution, remember: bool) -> Result<()> {
        if self.failed.get() || !self.clock.grant(execution, remember) {
            return Err("not_running");
        }
        self.save_grants(Erase::None)
    }
    pub fn revoke(&mut self, app: AppId, erase: bool) -> Result<()> {
        if self.failed.get() {
            return Err("suspended");
        }
        self.clock.revoke(app);
        self.save_grants(if erase { Erase::App(app) } else { Erase::None })
    }
    /// Also covers remembered applications absent from the latest inventory.
    /// Retain the known running list so a new explicit grant can follow.
    pub fn reset(&mut self, erase: bool) -> Result<()> {
        if self.failed.get() {
            return Err("suspended");
        }
        let mut apps = self.clock.apps();
        apps.extend(self.clock.persistent());
        for app in apps {
            self.clock.revoke(app);
        }
        self.save_grants(if erase { Erase::All } else { Erase::None })
    }
    fn save_grants(&mut self, erase: Erase) -> Result<()> {
        self.failed.set(true);
        self.clock.interrupt();
        let next = self.grants.revision.checked_add(1).ok_or("revision")?;
        let apps = self.clock.persistent();
        let bytes = serde_json::to_vec(&apps).map_err(|_| "invalid")?;
        let payload = seal(&self.cipher, format!("consent:{next}").as_bytes(), &bytes)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        self.grants.verify(&tx, &self.cipher)?;
        if tx
            .execute(
                "UPDATE consent_grants SET revision=?,payload=? WHERE revision=?",
                params![next, payload, self.grants.revision],
            )
            .map_err(storage)?
            != 1
        {
            return Err("stale");
        }
        match erase {
            Erase::App(id) => {
                tx.execute(
                    "DELETE FROM intervals WHERE app_key=?",
                    [mac(&self.index, &id.0)],
                )
                .map_err(storage)?;
            }
            Erase::All => {
                tx.execute("DELETE FROM intervals", []).map_err(storage)?;
            }
            Erase::None => {}
        }
        let updated = Grants {
            revision: next,
            payload,
            apps,
        };
        updated.verify(&tx, &self.cipher)?;
        tx.commit().map_err(storage)?;
        self.grants = updated;
        self.failed.set(false);
        Ok(())
    }
    pub fn sample(&mut self, now: Sample) -> Result<bool> {
        if self.failed.get() {
            return Err("suspended");
        }
        let Some(span) = self.clock.sample(now) else {
            return Ok(false);
        };
        self.failed.set(true);
        let tag = mac(&self.index, &span.app.0);
        let id = mac(
            &self.index,
            &[
                self.boot.as_slice(),
                &tag,
                &span.start_ms.to_be_bytes(),
                &span.end_ms.to_be_bytes(),
            ]
            .concat(),
        );
        let data = serde_json::to_vec(&(self.boot, span)).map_err(|_| "invalid")?;
        let payload = seal(&self.cipher, &id, &data)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        self.grants.verify(&tx, &self.cipher)?;
        let inserted = tx
            .execute(
                "INSERT INTO intervals VALUES(?,?,?) ON CONFLICT(id) DO NOTHING",
                params![id, tag, payload],
            )
            .map_err(storage)?;
        self.grants.verify(&tx, &self.cipher)?;
        tx.commit().map_err(storage)?;
        self.failed.set(false);
        Ok(inserted == 1)
    }
    pub fn totals(&self, app: AppId) -> Result<BTreeMap<i64, u64>> {
        if self.failed.get() {
            return Err("suspended");
        }
        self.failed.set(true);
        let tx = self.db.unchecked_transaction().map_err(storage)?;
        self.grants.verify(&tx, &self.cipher)?;
        let mut stmt = tx
            .prepare("SELECT id,payload FROM intervals WHERE app_key=?")
            .map_err(storage)?;
        let mut rows = stmt.query([mac(&self.index, &app.0)]).map_err(storage)?;
        let mut boots = BTreeMap::<[u8; 16], Vec<Interval>>::new();
        while let Some(r) = rows.next().map_err(storage)? {
            let id: [u8; 32] = r.get(0).map_err(storage)?;
            let payload: Vec<u8> = r.get(1).map_err(storage)?;
            let (boot, span): ([u8; 16], Interval) =
                serde_json::from_slice(&unseal(&self.cipher, &id, &payload)?)
                    .map_err(|_| "decrypt")?;
            if app != span.app {
                return Err("decrypt");
            }
            boots.entry(boot).or_default().push(span);
        }
        drop(rows);
        drop(stmt);
        tx.commit().map_err(storage)?;
        self.failed.set(false);
        let mut result = BTreeMap::new();
        for spans in boots.into_values() {
            for (day, seconds) in daily_totals(&spans, app) {
                *result.entry(day).or_default() += seconds;
            }
        }
        Ok(result)
    }
}
