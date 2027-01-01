use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use hhh_core::app_session::{Channel, Gap, Reason, Summary};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};
#[cfg(hhh_online)] #[rustfmt::skip] #[path = "../online/catalog_store.rs"] mod online_ext;
type Result<T> = std::result::Result<T, &'static str>;
fn db(_: rusqlite::Error) -> &'static str {
    "storage"
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<BTreeMap<u32, u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    pub project: String,
    #[serde(default)]
    pub links: BTreeMap<i64, u64>,
    pub scope: String,
    pub revision: u32,
    pub summary: Summary,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub icons: BTreeMap<u32, String>,
    pub products: BTreeMap<u32, Product>,
    pub interrupted: bool,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Product {
    pub name: String,
    pub category: String,
    pub product: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Checkpoint {
    seq: u32,
    head: [u8; 32],
    record: Record,
}
pub struct Store {
    conn: Connection,
    key: [u8; 32],
}
impl Store {
    pub fn open(path: &Path, key: [u8; 32]) -> Result<Self> {
        let conn = Connection::open(path).map_err(db)?;
        conn.execute_batch("PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY,state TEXT NOT NULL,payload BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS batches(id TEXT REFERENCES sessions ON DELETE CASCADE,seq INTEGER,ciphertext BLOB NOT NULL,PRIMARY KEY(id,seq));
CREATE TABLE IF NOT EXISTS preferences(key TEXT PRIMARY KEY,ciphertext BLOB NOT NULL);").map_err(db)?;
        Ok(Self { conn, key })
    }
    pub(super) fn encrypt(&self, aad: &str, msg: &[u8]) -> Result<Vec<u8>> {
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce).map_err(|_| "random")?;
        let body = Aes256Gcm::new((&self.key).into())
            .encrypt(
                (&nonce).into(),
                Payload {
                    aad: aad.as_bytes(),
                    msg,
                },
            )
            .map_err(|_| "encrypt")?;
        Ok([nonce.as_slice(), &body].concat())
    }
    pub(super) fn decrypt(&self, aad: &str, data: &[u8]) -> Result<Vec<u8>> {
        let (nonce, msg) = data.split_at_checked(12).ok_or("damaged")?;
        Aes256Gcm::new((&self.key).into())
            .decrypt(
                <&[u8; 12]>::try_from(nonce).map_err(|_| "damaged")?.into(),
                Payload {
                    aad: aad.as_bytes(),
                    msg,
                },
            )
            .map_err(|_| "damaged")
    }
    pub(crate) fn report_generation(&self) -> Result<(u64, i64)> {
        let external = self
            .conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))
            .map_err(db)?;
        Ok((self.conn.total_changes(), external))
    }
    pub(crate) fn report_log(&self, project: &str) -> Result<Vec<serde_json::Value>> {
        let key = format!("report.v1.{project}");
        let data: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT ciphertext FROM preferences WHERE key=?",
                [&key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        match data {
            Some(blob) => {
                serde_json::from_slice(&self.decrypt(&key, &blob)?).map_err(|_| "report_storage")
            }
            None => Ok(vec![]),
        }
    }
    pub(crate) fn save_report_log(&self, project: &str, log: &[serde_json::Value]) -> Result<()> {
        let key = format!("report.v1.{project}");
        let blob = self.encrypt(
            &key,
            &serde_json::to_vec(log).map_err(|_| "report_storage")?,
        )?;
        self.conn
            .execute("REPLACE INTO preferences VALUES (?,?)", params![key, blob])
            .map_err(db)?;
        Ok(())
    }
    pub(crate) fn save_work(&self, key: &str, value: &impl Serialize) -> Result<()> {
        let key = format!("work.v1.{key}");
        let data = self.encrypt(&key, &serde_json::to_vec(value).map_err(|_| "journal")?)?;
        self.conn
            .execute("REPLACE INTO preferences VALUES (?,?)", params![key, data])
            .map_err(db)?;
        Ok(())
    }
    pub(crate) fn work_records(&self) -> Result<Vec<(String, Vec<u8>)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key,ciphertext FROM preferences WHERE key GLOB 'work.v1.*'")
            .map_err(db)?;
        let mut cursor = stmt.query([]).map_err(db)?;
        let mut records = Vec::new();
        while let Some(row) = cursor.next().map_err(db)? {
            let key: String = row.get(0).map_err(db)?;
            let data: Vec<u8> = row.get(1).map_err(db)?;
            records.push((
                key.trim_start_matches("work.v1.").to_owned(),
                self.decrypt(&key, &data)?,
            ));
        }
        Ok(records)
    }
    fn recording_blob(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.conn
            .query_row(
                "SELECT ciphertext FROM preferences WHERE key=?",
                [key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)
    }
    /// Rotated on an explicit "ask" or "never" so old project answers
    /// cannot silently opt the person back in after a mode change.
    pub(crate) fn recording_consent(&self) -> Result<Vec<u8>> {
        let key = "recording-consent.v1";
        self.recording_blob(key)?
            .map(|blob| self.decrypt(key, &blob))
            .transpose()
            .map(Option::unwrap_or_default)
    }
    pub(crate) fn recording_choice(&self, scope: &str) -> Result<Option<Vec<u8>>> {
        let key = format!("recording.v1.{scope}");
        self.recording_blob(&key)?
            .map(|blob| self.decrypt(&key, &blob))
            .transpose()
    }
    pub(crate) fn save_recording_choice(
        &self,
        scope: &str,
        previous: Option<&[u8]>,
        consent: &[u8],
        data: &[u8],
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction().map_err(db)?;
        if self.recording_choice(scope)?.as_deref() != previous
            || self.recording_consent()? != consent
        {
            return Err("stale");
        }
        let key = format!("recording.v1.{scope}");
        let blob = self.encrypt(&key, data)?;
        tx.execute("REPLACE INTO preferences VALUES (?,?)", params![key, blob])
            .map_err(db)?;
        tx.commit().map_err(db)
    }
    pub fn preference(&self) -> Result<String> {
        let data: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT ciphertext FROM preferences WHERE key='mode'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        match data {
            Some(data) => String::from_utf8(self.decrypt("v1:mode", &data)?).map_err(|_| "damaged"),
            None => Ok("ask".into()),
        }
    }
    pub fn set_preference(&self, mode: &str) -> Result<()> {
        if !matches!(mode, "ask" | "always" | "never") {
            return Err("invalid");
        }
        let tx = self.conn.unchecked_transaction().map_err(db)?;
        tx.execute(
            "REPLACE INTO preferences VALUES ('mode',?)",
            [self.encrypt("v1:mode", mode.as_bytes())?],
        )
        .map_err(db)?;
        if matches!(mode, "ask" | "never") {
            let key = "recording-consent.v1";
            let epoch = self.encrypt(key, uuid::Uuid::new_v4().as_bytes())?;
            tx.execute("REPLACE INTO preferences VALUES (?,?)", params![key, epoch])
                .map_err(db)?;
        }
        tx.commit().map_err(db)
    }
    fn read(&self, id: &str, state: &str) -> Result<Checkpoint> {
        let bytes: Vec<u8> = self
            .conn
            .query_row(
                "SELECT payload FROM sessions WHERE id=? AND state=?",
                [id, state],
                |r| r.get(0),
            )
            .map_err(db)?;
        serde_json::from_slice(&self.decrypt(&format!("v1:{id}:{state}"), &bytes)?)
            .map_err(|_| "damaged")
    }
    fn encode(&self, id: &str, state: &str, c: &Checkpoint) -> Result<Vec<u8>> {
        self.encrypt(
            &format!("v1:{id}:{state}"),
            &serde_json::to_vec(c).map_err(|_| "invalid")?,
        )
    }
    /// Keep one encrypted cumulative snapshot plus a chained digest per batch.
    /// Storing every cumulative snapshot would grow quadratically.
    pub fn append(&mut self, id: &str, seq: u32, record: &Record) -> Result<()> {
        let prev = if seq == 1 {
            [0; 32]
        } else {
            let old = self.read(id, "recording")?;
            if old.seq.checked_add(1) != Some(seq)
                || old.record.project != record.project
                || old.record.summary.end > record.summary.end
            {
                return Err("invalid");
            }
            old.head
        };
        let digest = Sha256::digest(serde_json::to_vec(record).map_err(|_| "invalid")?);
        let batch = self.encrypt(&format!("v1:{id}:{seq}:{prev:x?}"), &digest)?;
        let c = Checkpoint {
            seq,
            head: Sha256::digest(&batch).into(),
            record: record.clone(),
        };
        let payload = self.encode(id, "recording", &c)?;
        let tx = self.conn.transaction().map_err(db)?;
        if seq == 1 {
            tx.execute(
                "INSERT INTO sessions VALUES (?,'recording',?)",
                params![id, payload],
            )
            .map_err(db)?;
        } else {
            tx.execute(
                "UPDATE sessions SET payload=? WHERE id=? AND state='recording'",
                params![payload, id],
            )
            .map_err(db)?;
        }
        tx.execute(
            "INSERT INTO batches VALUES (?,?,?)",
            params![id, seq, batch],
        )
        .map_err(db)?;
        tx.commit().map_err(db)
    }
    fn checked(&self, id: &str, state: &str) -> Result<Checkpoint> {
        let c = self.read(id, state)?;
        let mut head = [0u8; 32];
        let mut seq = 0u32;
        let mut stmt = self
            .conn
            .prepare("SELECT seq,ciphertext FROM batches WHERE id=? ORDER BY seq")
            .map_err(db)?;
        let mut rows = stmt.query([id]).map_err(db)?;
        while let Some(row) = rows.next().map_err(db)? {
            seq += 1;
            if row.get::<_, u32>(0).map_err(db)? != seq {
                return Err("damaged");
            }
            let data: Vec<u8> = row.get(1).map_err(db)?;
            self.decrypt(&format!("v1:{id}:{seq}:{head:x?}"), &data)?;
            head = Sha256::digest(&data).into();
        }
        if seq != c.seq || head != c.head {
            return Err("damaged");
        }
        Ok(c)
    }
    pub fn seal(&mut self, id: &str) -> Result<()> {
        self.close(id, false)
    }
    fn close(&mut self, id: &str, crash: bool) -> Result<()> {
        let mut c = self.checked(id, "recording")?;
        if crash {
            c.record.interrupted = true;
            let s = &mut c.record.summary;
            s.gaps.push(Gap {
                from_ms: s.end,
                to_ms: None,
                reason: Reason::Crash,
                channel: Channel::Both,
            });
        }
        let payload = self.encode(id, "sealed", &c)?;
        self.conn
            .execute(
                "UPDATE sessions SET state='sealed',payload=? WHERE id=? AND state='recording'",
                params![payload, id],
            )
            .map_err(db)?;
        Ok(())
    }
    pub fn verified(&self, id: &str) -> Result<Record> {
        Ok(self.checked(id, "sealed")?.record)
    }
    pub fn ids(&self, state: &str) -> Result<Vec<String>> {
        self.conn
            .prepare("SELECT id FROM sessions WHERE state=? ORDER BY rowid DESC")
            .map_err(db)?
            .query_map([state], |r| r.get(0))
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }
    /// Seals every session left recording by a crash as interrupted. A record
    /// that fails verification is moved aside as `damaged`, unchanged, so it
    /// cannot block the others. Other failures are reported after the rest
    /// have been tried.
    ///
    /// A wrong key fails verification the same way as real damage, so records
    /// moved aside earlier are tried again first. Their payload still carries
    /// the `recording` binding and seals normally once the right key is back.
    pub fn recover(&mut self) -> Result<()> {
        self.conn
            .execute(
                "UPDATE sessions SET state='recording' WHERE state='damaged'",
                [],
            )
            .map_err(db)?;
        let mut result = Ok(());
        for id in self.ids("recording")? {
            match self.close(&id, true) {
                Ok(()) => {}
                Err("damaged") => {
                    if let Err(e) = self.quarantine(&id) {
                        result = Err(e);
                    }
                }
                Err(e) => result = Err(e),
            }
        }
        result
    }
    fn quarantine(&self, id: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE sessions SET state='damaged' WHERE id=? AND state='recording'",
                [id],
            )
            .map_err(db)?;
        Ok(())
    }
    pub fn erase(&mut self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE id=? AND state='sealed'", [id])
            .map_err(db)?;
        Ok(())
    }
}
#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
