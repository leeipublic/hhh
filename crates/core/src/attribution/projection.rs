//! Isolated experimental databases only. No v1 or staged v2 project writes.
//! One serialized journal writer, a distinct protected key per database,
//! and a retryable single-project projection. No permissions are restored.
use super::{Batch, Span, Target};
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::Sha256;
use std::{collections::BTreeMap, path::Path};

type Result<T> = std::result::Result<T, &'static str>;
type Id = [u8; 32];
fn storage(_: rusqlite::Error) -> &'static str {
    "storage"
}
fn mac(key: &Id, data: &[u8]) -> Id {
    let mut h = Hmac::<Sha256>::new_from_slice(key).expect("fixed key");
    h.update(data);
    h.finalize().into_bytes().into()
}
struct Vault {
    db: Connection,
    key: Id,
    cipher: Aes256Gcm,
}
impl Vault {
    fn open(path: &Path, key: Id, scope: &[u8]) -> Result<Self> {
        if key == [0; 32] {
            return Err("key");
        }
        // Resolve the host's private parent (e.g. /var on macOS), never
        // follow a link in the database filename itself.
        let path = path
            .parent()
            .ok_or("path")?
            .canonicalize()
            .map_err(|_| "path")?
            .join(path.file_name().ok_or("path")?);
        let mut db = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
                | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(storage)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA secure_delete=ON; PRAGMA synchronous=FULL;",
        )
        .map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let key = mac(&key, scope);
        let marker = mac(&key, b"attribution:1");
        if !tx
            .table_exists(None, "attribution_scope")
            .map_err(storage)?
        {
            if tx
                .query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get::<_, bool>(0)
                })
                .map_err(storage)?
            {
                return Err("scope");
            }
            tx.execute_batch(
                "CREATE TABLE attribution_scope(marker BLOB PRIMARY KEY) STRICT;
            CREATE TABLE activity_spans(id BLOB PRIMARY KEY,payload BLOB NOT NULL) STRICT;
            CREATE TABLE checkpoints(id BLOB PRIMARY KEY,payload BLOB NOT NULL) STRICT;",
            )
            .map_err(storage)?;
            tx.execute("INSERT INTO attribution_scope VALUES(?)", [marker])
                .map_err(storage)?;
        } else if tx
            .query_row("SELECT marker FROM attribution_scope", [], |r| {
                r.get::<_, Id>(0)
            })
            .map_err(storage)?
            != marker
        {
            return Err("scope");
        }
        tx.commit().map_err(storage)?;
        Ok(Self {
            db,
            key,
            cipher: Aes256Gcm::new(&mac(&key, b"seal").into()),
        })
    }
}
fn seal(cipher: &Aes256Gcm, id: &Id, bytes: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).map_err(|_| "random")?;
    let mut blob = cipher
        .encrypt(
            &nonce.into(),
            Payload {
                msg: bytes,
                aad: id,
            },
        )
        .map_err(|_| "encrypt")?;
    blob.extend(nonce);
    Ok(blob)
}
fn open(cipher: &Aes256Gcm, id: &Id, blob: &[u8]) -> Result<Vec<u8>> {
    let (msg, nonce) = blob.split_last_chunk::<12>().ok_or("decrypt")?;
    cipher
        .decrypt(nonce.into(), Payload { msg, aad: id })
        .map_err(|_| "decrypt")
}
fn load(db: &Connection, cipher: &Aes256Gcm, id: &Id) -> Result<Option<Vec<u8>>> {
    db.query_row("SELECT payload FROM activity_spans WHERE id=?", [id], |r| {
        r.get::<_, Vec<u8>>(0)
    })
    .optional()
    .map_err(storage)?
    .map(|b| open(cipher, id, &b))
    .transpose()
}
fn save(db: &Connection, cipher: &Aes256Gcm, id: &Id, raw: &[u8]) -> Result<()> {
    db.execute("INSERT INTO activity_spans VALUES(?,?) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",params![id,seal(cipher,id,raw)?]).map_err(storage)?;
    Ok(())
}
fn visit(
    db: &Connection,
    cipher: &Aes256Gcm,
    mut f: impl FnMut(Id, Vec<Span>) -> Result<()>,
) -> Result<()> {
    let mut stmt = db
        .prepare("SELECT id,payload FROM activity_spans")
        .map_err(storage)?;
    let mut cursor = stmt.query([]).map_err(storage)?;
    while let Some(row) = cursor.next().map_err(storage)? {
        let id: Id = row.get(0).map_err(storage)?;
        let raw = open(cipher, &id, &row.get::<_, Vec<u8>>(1).map_err(storage)?)?;
        f(id, serde_json::from_slice(&raw).map_err(|_| "decrypt")?)?;
    }
    Ok(())
}

pub struct Journal(Vault);
pub struct Project(Vault, [u8; 16]);
impl Journal {
    pub fn open(path: &Path, key: Id) -> Result<Self> {
        Ok(Self(Vault::open(path, key, b"journal")?))
    }

    /// Persist only classified intersections. The head prevents overlapping
    /// replay from a second grant using the same monotonic clock.
    pub fn record(
        &mut self,
        clock: &crate::activity::Activity,
        adapter: &super::Adapter,
        batch: &Batch,
    ) -> Result<Option<Id>> {
        if !adapter.permits(clock, batch) {
            return Err("revoked");
        }
        if batch.spans.is_empty() {
            return Ok(None);
        }
        let v = &mut self.0;
        let id = mac(
            &v.key,
            &[batch.origin.as_slice(), &batch.start.to_be_bytes()].concat(),
        );
        let head = mac(&v.key, &batch.origin);
        let tx =
            v.db.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
        let raw = serde_json::to_vec(&batch.spans).map_err(|_| "invalid")?;
        if let Some(prior) = load(&tx, &v.cipher, &id)? {
            return if prior == raw {
                Ok(Some(id))
            } else {
                Err("stale")
            };
        }
        if let Some(payload) = tx
            .query_row("SELECT payload FROM checkpoints WHERE id=?", [head], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .optional()
            .map_err(storage)?
        {
            let last = u64::from_be_bytes(
                open(&v.cipher, &head, &payload)?
                    .try_into()
                    .map_err(|_| "decrypt")?,
            );
            if last > batch.start {
                return Err("stale");
            }
        }
        save(&tx, &v.cipher, &id, &raw)?;
        tx.execute("INSERT INTO checkpoints VALUES(?,?) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",params![head,seal(&v.cipher,&head,&batch.end.to_be_bytes())?]).map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(Some(id))
    }
    /// A sealed empty list is a deletion marker. Replay propagates it only
    /// where that interval had already been projected.
    pub fn erase(&mut self, id: Id) -> Result<()> {
        let v = &mut self.0;
        let tx =
            v.db.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
        if load(&tx, &v.cipher, &id)?.is_none() {
            return Err("unknown");
        }
        save(&tx, &v.cipher, &id, b"[]")?;
        tx.commit().map_err(storage)
    }
    /// Always acquire the journal before the destination. A failed projection
    /// is rolled back in full and can be repeated from the durable journal.
    pub fn replay(&mut self, project: &mut Project) -> Result<()> {
        let source = self
            .0
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let dst = &mut project.0;
        let tx = dst
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        visit(&source, &self.0.cipher, |key, mut spans| {
            let erased = spans.is_empty();
            spans.retain(|s| s.target.project == project.1);
            if !erased && spans.is_empty() {
                return Ok(());
            }
            let id = mac(&dst.key, &key);
            let raw = serde_json::to_vec(&spans).map_err(|_| "invalid")?;
            if let Some(old) = load(&tx, &dst.cipher, &id)? {
                if old == raw {
                    return Ok(());
                }
                if !erased {
                    return Err("stale");
                }
            } else if erased {
                return Ok(());
            }
            save(&tx, &dst.cipher, &id, &raw)
        })?;
        tx.commit().map_err(storage)?;
        source.commit().map_err(storage)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct WorkSession {
    pub target: Target,
    pub members: Vec<Span>,
    pub daily_ms: BTreeMap<i64, u64>,
}
impl Project {
    pub fn open(path: &Path, key: Id, project: [u8; 16]) -> Result<Self> {
        if project == [0; 16] {
            return Err("scope");
        }
        Ok(Self(Vault::open(path, key, &project)?, project))
    }
    /// Derive membership on read so no stale duration or link survives deletion.
    pub fn sessions(&self) -> Result<Vec<WorkSession>> {
        let mut groups = BTreeMap::<[u8; 16], Vec<Span>>::new();
        visit(&self.0.db, &self.0.cipher, |_, spans| {
            for s in spans {
                if s.target.project != self.1 {
                    return Err("scope");
                }
                groups.entry(s.session).or_default().push(s);
            }
            Ok(())
        })?;
        let mut out = Vec::<WorkSession>::new();
        for mut members in groups.into_values() {
            members.sort_by_key(|s| s.start_ms);
            let mut last = None;
            for s in members {
                if last != Some(s.start_ms) {
                    out.push(WorkSession {
                        target: s.target,
                        members: vec![],
                        daily_ms: BTreeMap::new(),
                    });
                }
                let session = out.last_mut().unwrap();
                *session.daily_ms.entry(s.day).or_default() += s.end_ms - s.start_ms;
                session.members.push(s);
                last = Some(s.end_ms);
            }
        }
        out.sort_by_key(|s| (s.members[0].origin, s.members[0].start_ms));
        Ok(out)
    }
}
