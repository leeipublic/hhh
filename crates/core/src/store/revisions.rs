//! Append-only, device-local logical heads for the compatible v1 writer.
//! A physical rebind advances the revision even when the immutable version
//! does not change. A move changes the path key, never the old version.
use super::*;

pub(super) const DDL: &str = "
CREATE TABLE IF NOT EXISTS live_file_revisions (
 file_id BLOB NOT NULL CHECK(length(file_id)=16),
 revision INTEGER NOT NULL CHECK(revision>0),
 version INTEGER NOT NULL REFERENCES versions(id),
 path_key BLOB NOT NULL CHECK(length(path_key)=32),
 payload BLOB NOT NULL,
 PRIMARY KEY(file_id,revision)
) STRICT;
CREATE INDEX IF NOT EXISTS live_revision_version ON live_file_revisions(version,revision DESC);
CREATE INDEX IF NOT EXISTS live_revision_path ON live_file_revisions(path_key,version DESC);
";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Revision {
    pub file_id: [u8; 16],
    pub number: i64,
}
impl Revision {
    fn aad(self, id: i64, tag: &[u8; 32]) -> Vec<u8> {
        [
            b"live-logical:1".as_slice(),
            &self.file_id,
            &self.number.to_be_bytes(),
            &id.to_be_bytes(),
            tag,
        ]
        .concat()
    }
    pub(super) fn append(
        self,
        db: &Connection,
        cipher: &Aes256Gcm,
        id: i64,
        tag: &[u8; 32],
        identity: &str,
    ) -> Result<()> {
        let proof = seal(cipher, &self.aad(id, tag), identity.as_bytes())?;
        db.execute(
            "INSERT INTO live_file_revisions(file_id,revision,version,path_key,payload)
            VALUES(?,?,?,?,?)",
            params![self.file_id, self.number, id, tag, proof],
        )
        .map_err(storage)?;
        Ok(())
    }
}

// New encrypted snapshots carry their first logical revision. A removed
// index entry is corruption, never a reason to manufacture a new legacy head.
pub(super) fn verify_origin(db: &Connection, id: i64, origin: Option<Revision>) -> Result<()> {
    if let Some(r)=origin && !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM live_file_revisions WHERE file_id=? AND revision=? AND version=?)",
        params![r.file_id,r.number,id],|r|r.get::<_,bool>(0)).map_err(storage)?{
        return Err("integrity");
    }
    Ok(())
}
pub(super) fn lookup(
    db: &Connection,
    cipher: &Aes256Gcm,
    id: i64,
    tag: &[u8; 32],
    identity: &str,
) -> Result<Option<Revision>> {
    let mut stmt = db
        .prepare_cached(
            "SELECT file_id,revision,path_key,payload,
        (SELECT max(revision) FROM live_file_revisions WHERE file_id=r.file_id)
        FROM live_file_revisions r WHERE version=? ORDER BY revision DESC LIMIT 1",
        )
        .map_err(storage)?;
    let mut rows = stmt.query([id]).map_err(storage)?;
    let Some(row) = rows.next().map_err(storage)? else {
        return Ok(None);
    };
    let r = Revision {
        file_id: row.get(0).map_err(storage)?,
        number: row.get(1).map_err(storage)?,
    };
    let key: [u8; 32] = row.get(2).map_err(storage)?;
    let data: Vec<u8> = row.get(3).map_err(storage)?;
    let current: i64 = row.get(4).map_err(storage)?;
    let bound = unseal(cipher, &r.aad(id, &key), &data)?;
    if r.number != current || key != *tag || bound != identity.as_bytes() {
        return Err("integrity");
    }
    Ok(Some(r))
}

pub(super) fn binding(
    db: &Connection,
    cipher: &Aes256Gcm,
    id: i64,
    original: &str,
) -> Result<String> {
    let blob: Option<Vec<u8>> = db
        .query_row("SELECT identity FROM bindings WHERE version=?", [id], |r| {
            r.get(0)
        })
        .optional()
        .map_err(storage)?;
    match blob {
        None => Ok(original.to_owned()),
        Some(data) => String::from_utf8(unseal(cipher, format!("binding:{id}").as_bytes(), &data)?)
            .map_err(|_| "decrypt"),
    }
}

fn new_file() -> Result<Revision> {
    let mut file_id = [0; 16];
    getrandom::fill(&mut file_id).map_err(|_| "random")?;
    Ok(Revision { file_id, number: 1 })
}

// Only called under the same IMMEDIATE transaction as the ticket and version.
// A legacy head is seeded lazily. The earlier encrypted chain is left intact.
pub(super) fn next(
    db: &Connection,
    cipher: &Aes256Gcm,
    tag: &[u8; 32],
    prior: Option<&(i64, Version)>,
    expected: Option<Revision>,
    linked: bool,
) -> Result<Revision> {
    let Some((id, v)) = prior else {
        if expected.is_some() || linked {
            return Err("stale");
        }
        return new_file();
    };
    let identity = binding(db, cipher, *id, &v.identity)?;
    verify_origin(db, *id, v.origin)?;
    let revision = lookup(db, cipher, *id, tag, &identity)?;
    if revision != expected {
        return Err("stale");
    }
    if !linked {
        return new_file();
    }
    let mut revision = match revision {
        Some(r) => r,
        None => {
            let r = new_file()?;
            r.append(db, cipher, *id, tag, &identity)?;
            r
        }
    };
    revision.number = revision.number.checked_add(1).ok_or("storage")?;
    Ok(revision)
}

pub(super) fn validate(db: &Connection, cipher: &Aes256Gcm) -> Result<()> {
    if !db
        .table_exists(None, "live_file_revisions")
        .map_err(storage)?
    {
        return Ok(());
    }
    let mut stmt = db
        .prepare(
            "SELECT file_id,revision,version,r.path_key,r.payload,v.previous
        FROM live_file_revisions r JOIN versions v ON v.id=r.version ORDER BY file_id,revision",
        )
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    let mut last = None;
    while let Some(row) = rows.next().map_err(storage)? {
        let r = Revision {
            file_id: row.get(0).map_err(storage)?,
            number: row.get(1).map_err(storage)?,
        };
        let id: i64 = row.get(2).map_err(storage)?;
        let tag: [u8; 32] = row.get(3).map_err(storage)?;
        let data: Vec<u8> = row.get(4).map_err(storage)?;
        let previous: Option<i64> = row.get(5).map_err(storage)?;
        let bound = unseal(cipher, &r.aad(id, &tag), &data)?;
        let last_for_path:bool=db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM live_file_revisions WHERE file_id=? AND revision>?)",
            params![r.file_id,r.number], |row|row.get(0)).map_err(storage)?;
        if last_for_path
            && let Some((head, v)) = current(db, cipher, &tag)?
            && head == id
            && bound != binding(db, cipher, id, &v.identity)?.as_bytes()
        {
            return Err("integrity");
        }
        match last {
            Some((file, n, prior)) if file == r.file_id => {
                if r.number != n + 1 || (prior != id && previous != Some(prior)) {
                    return Err("integrity");
                }
            }
            _ if r.number != 1 => return Err("integrity"),
            _ => (),
        }
        last = Some((r.file_id, r.number, id));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: [u8; 32] = [12; 32];
    static LIVE: std::sync::LazyLock<Value> = std::sync::LazyLock::new(
        || json!({"observation":{"format":"tscn","source":"local_snapshot"}}),
    );
    const NAME: &str = "private.tscn";
    fn write(
        epoch: u64,
        previous: Option<i64>,
        identity: &'static str,
        hash: &'static str,
    ) -> Commit<'static> {
        Commit {
            epoch,
            previous,
            relative: NAME,
            identity,
            hash,
            record: &LIVE,
            tokens: None,
        }
    }
    #[test]
    fn revocation_during_analysis_keeps_the_save_without_measurements() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::open(&tmp.path().join("db"), tmp.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let record = json!({"observation":{"format":"clip","source":"local_snapshot"}});
        let mut extra = detail::Extras::default();
        extra.policy = store.detail_policy();
        extra.optional = Some(Ok(Default::default()));
        store.forget_optional(&["clip"], true).unwrap();
        let save = Commit {
            relative: "private.clip",
            record: &record,
            ..write(epoch, None, "clip", "A")
        };
        store
            .commit_observed(save, None, None, None, Some(&extra))
            .unwrap()
            .unwrap();
        let rows = store.rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].get("detail_v2").is_none());
        let bases: i64 = store
            .db
            .query_row("SELECT count(*) FROM recording_basis", [], |r| r.get(0))
            .unwrap();
        assert_eq!(bases, 0);
    }

    #[test]
    fn optional_write_failure_never_blocks_or_partially_advances_a_save() {
        for failure in [
            "DROP TABLE recording_basis",
            "ALTER TABLE recording_basis RENAME COLUMN version TO broken",
            "CREATE TRIGGER reject_retirement BEFORE DELETE ON recording_basis BEGIN SELECT RAISE(ABORT, 'retirement failed'); END;",
            "CREATE TRIGGER reject_optional BEFORE INSERT ON recording_detail BEGIN SELECT RAISE(ABORT, 'optional write failed'); END;",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("db");
            let mut store = Store::open(&path, tmp.path(), KEY).unwrap();
            let epoch = store.begin_epoch().unwrap();
            let mut extra = detail::Extras::default();
            extra.policy = store.detail_policy();
            let first = store
                .commit_observed(
                    write(epoch, None, "file", "A"),
                    None,
                    None,
                    None,
                    Some(&extra),
                )
                .unwrap()
                .unwrap();
            let expected = store.head(NAME).unwrap().unwrap().revision;
            store.db.execute_batch(failure).unwrap();
            extra.facts.insert("paragraph_moves".into(), 1);
            let next = store
                .commit_observed(
                    write(epoch, Some(first), "file", "B"),
                    None,
                    None,
                    expected,
                    Some(&extra),
                )
                .unwrap()
                .unwrap();
            assert_eq!(store.head(NAME).unwrap().unwrap().id, next);
            drop(store);
            let store = Store::open(&path, tmp.path(), KEY).unwrap();
            let rows = store.rows().unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1]["previous"], first);
            assert!(rows[1].get("detail_v2").is_none());
            let bases: i64 = store
                .db
                .query_row("SELECT count(*) FROM recording_basis", [], |r| r.get(0))
                .unwrap();
            // If cleanup itself is unavailable, only the unreachable old basis remains.
            let blocked = failure.starts_with("ALTER") || failure.contains("BEFORE DELETE");
            assert_eq!(bases, i64::from(blocked), "{failure}");
            if blocked {
                let old: i64 = store
                    .db
                    .query_row("SELECT * FROM recording_basis", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(old, first);
            }
        }
    }
    #[test]
    fn full_database_leaves_the_last_confirmed_head_and_can_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db");
        let mut store = Store::open(&path, tmp.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let first = store
            .commit(write(epoch, None, "file", "A"))
            .unwrap()
            .unwrap();
        let expected = store.head(NAME).unwrap().unwrap().revision;
        let mut extra = detail::Extras::default();
        extra.policy = store.detail_policy();
        // Restrict only this connection's temporary database, never the volume.
        let pages: i64 = store
            .db
            .query_row("PRAGMA page_count", [], |r| r.get(0))
            .unwrap();
        let limit: i64 = store
            .db
            .query_row(&format!("PRAGMA max_page_count={pages}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(limit, pages);
        let payload = vec![[7; 32]; 16384];
        let submit = |s: &mut Store| {
            let mut value = write(epoch, Some(first), "file", "B");
            value.tokens = Some(&payload);
            s.commit_observed(value, None, None, expected, Some(&extra))
        };
        assert!(submit(&mut store).is_err());
        assert_eq!(store.rows().unwrap().len(), 1);
        assert_eq!(store.head(NAME).unwrap().unwrap().id, first);
        drop(store);
        let mut store = Store::open(&path, tmp.path(), KEY).unwrap();
        let next = submit(&mut store).unwrap().unwrap();
        assert_eq!(store.head(NAME).unwrap().unwrap().id, next);
        assert_eq!(store.rows().unwrap().len(), 2);
    }
    #[test]
    fn replacement_and_changed_consent_retire_the_old_comparison_head() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db");
        let mut store = Store::open(&path, tmp.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let mut extra = detail::Extras::default();
        extra.policy = store.detail_policy();
        for (identity, hash) in [("a", "A"), ("b", "B"), ("c", "C")] {
            let expected = store.head(NAME).unwrap().and_then(|h| h.revision);
            if hash == "C" {
                store.set_region_retention(false, true).unwrap();
            }
            store
                .commit_observed(
                    write(epoch, None, identity, hash),
                    None,
                    None,
                    expected,
                    Some(&extra),
                )
                .unwrap();
            let n: i64 = store
                .db
                .query_row("SELECT count(*) FROM recording_basis", [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1);
            assert_eq!(
                store
                    .db
                    .query_row("SELECT version FROM recording_basis", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                store.head(NAME).unwrap().unwrap().id
            );
        }
    }
    #[test]
    fn late_content_after_an_equal_byte_rebind_cannot_advance_the_same_head() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db");
        let mut store = Store::open(&path, tmp.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let first = store
            .commit(write(epoch, None, "file-a", "A"))
            .unwrap()
            .unwrap();
        let old = store.head(NAME).unwrap().unwrap().revision.unwrap();
        assert_eq!(
            store.commit(write(epoch, Some(first), "file-b", "A")),
            Ok(None)
        );
        let new = store.head(NAME).unwrap().unwrap().revision.unwrap();
        assert_eq!(new.file_id, old.file_id);
        assert_eq!(new.number, old.number + 1);
        assert_eq!(
            store.commit_observed(
                write(epoch, Some(first), "file-a", "late"),
                None,
                None,
                Some(old),
                None
            ),
            Err("stale")
        );
        assert_eq!(store.rows().unwrap().len(), 1);
        let second = store
            .commit(write(epoch, Some(first), "file-b", "B"))
            .unwrap()
            .unwrap();
        store
            .db
            .execute("DELETE FROM live_file_revisions WHERE version=?", [second])
            .unwrap();
        assert!(matches!(store.head(NAME), Err("integrity")));
        drop(store);
        assert_eq!(
            migration::prepare_copy(&path, &tmp.path().join("broken"), KEY),
            Err("integrity")
        );
    }

    #[test]
    fn old_v1_is_seeded_only_on_first_link_and_the_original_bytes_do_not_change() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db");
        let mut store = Store::open(&path, tmp.path(), KEY).unwrap();
        let epoch = store.begin_epoch().unwrap();
        let tag = store.path_key(NAME);
        let first = insert_version(
            &store.db,
            &store.cipher,
            &tag,
            &write(epoch, None, "legacy", "A"),
            None,
            None,
            None,
        )
        .unwrap();
        let bytes = |s: &Store| {
            s.db.query_row("SELECT payload FROM versions WHERE id=?", [first], |r| {
                r.get::<_, Vec<u8>>(0)
            })
            .unwrap()
        };
        let before = bytes(&store);
        assert!(store.head(NAME).unwrap().unwrap().revision.is_none());
        store.db.execute_batch("CREATE TRIGGER stop_second BEFORE INSERT ON live_file_revisions WHEN NEW.revision=2 BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
        assert_eq!(
            store.commit(write(epoch, Some(first), "second", "B")),
            Err("storage")
        );
        assert_eq!(store.rows().unwrap().len(), 1);
        assert!(store.head(NAME).unwrap().unwrap().revision.is_none());
        store.db.execute_batch("DROP TRIGGER stop_second").unwrap();
        let second = store
            .commit(write(epoch, Some(first), "second", "B"))
            .unwrap()
            .unwrap();
        store
            .commit(write(epoch, Some(second), "third", "A"))
            .unwrap();
        assert_eq!(
            store.head(NAME).unwrap().unwrap().revision.unwrap().number,
            3
        );
        assert_eq!(before, bytes(&store));
        let rows = store.rows().unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.get("origin").is_none()));
        assert_eq!(rows[2]["previous"], second);
        drop(store);
        let copy = tmp.path().join("copy");
        assert!(
            migration::stage_upgrade(&path, &copy, KEY, 4)
                .unwrap()
                .complete
        );
        assert_eq!(migration::read_rows(&copy, KEY).unwrap(), rows);
    }
}
