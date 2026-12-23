//! Opt-in local detail for "other" files in the experimental formats. The
//! choice is per project and off by default, also for existing projects.
//! Each path keeps only the basis of its newest version, sealed in the
//! disposable inventory beside the catalog. The detail is added to the
//! other-file ledger event of that save, so it is never counted twice and
//! never reaches a record, an export or a publication.
use super::{Result, cipher, mac, seal, storage, unseal};
use crate::local::Basis;
use crate::registry::{local_format, local_formats};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct LocalPolicy {
    /// Enabled local formats, e.g. `["md","png"]`. Unknown names are ignored.
    pub formats: Vec<String>,
}
impl LocalPolicy {
    pub(crate) fn known(&self) -> Vec<&'static str> {
        local_formats()
            .iter()
            .copied()
            .chain(
                crate::registry::supported_formats()
                    .iter()
                    .filter(|r| r.version_only)
                    .map(|r| r.extension),
            )
            .filter(|f| self.formats.iter().any(|g| g == f))
            .collect()
    }
}

/// The enabled formats and the key their digests are made with.
pub(crate) struct Local {
    pub formats: Vec<&'static str>,
    pub key: [u8; 32],
}
fn key(project: &[u8; 32]) -> [u8; 32] {
    mac(project, b"hhh:local:formats:1")
}
impl Local {
    pub(crate) fn new(policy: &LocalPolicy, project: &[u8; 32]) -> Option<Self> {
        let formats = policy.known();
        (!formats.is_empty()).then(|| Self {
            formats,
            key: key(project),
        })
    }
    pub(crate) fn wants(&self, path: &Path) -> Option<&'static str> {
        local_format(path).filter(|f| self.formats.contains(f))
    }
}

/// `k` is the keyed path token of `idx.files`. `f` and `v` are sealed: what
/// the basis was made from (a fixed-length [`Made`], to prune and pair by
/// without unsealing the basis), and the basis. Nothing here is readable
/// without the key.
pub(crate) const TABLE: &str =
    "CREATE TABLE IF NOT EXISTS idx.local(k BLOB PRIMARY KEY,f BLOB NOT NULL,v BLOB NOT NULL)";
const FORMAT: usize = 8;

/// The format, catalog version and content a stored basis was made from.
/// `version` digests the file identity, size and modification time.
pub(crate) struct Made {
    pub format: String,
    pub version: [u8; 32],
    pub content: [u8; 32],
}

fn tag(k: &[u8]) -> Vec<u8> {
    [b"local:".as_slice(), k].concat()
}
fn made_tag(k: &[u8]) -> Vec<u8> {
    [b"local-made:".as_slice(), k].concat()
}
impl Made {
    fn seal(&self, key: &[u8; 32], k: &[u8]) -> Result<Vec<u8>> {
        let mut plain = [0u8; FORMAT + 64];
        plain
            .get_mut(..self.format.len())
            .filter(|_| self.format.len() <= FORMAT)
            .ok_or("encode")?
            .copy_from_slice(self.format.as_bytes());
        plain[FORMAT..FORMAT + 32].copy_from_slice(&self.version);
        plain[FORMAT + 32..].copy_from_slice(&self.content);
        seal(&cipher(key), &made_tag(k), &plain)
    }
    fn unseal(key: &[u8; 32], k: &[u8], blob: &[u8]) -> Option<Self> {
        let plain = unseal(&cipher(key), &made_tag(k), blob).ok()?;
        let (format, rest) = plain.split_first_chunk::<FORMAT>()?;
        let (version, content) = rest.split_first_chunk::<32>()?;
        Some(Self {
            format: String::from_utf8(format.iter().copied().filter(|b| *b != 0).collect()).ok()?,
            version: *version,
            content: content.try_into().ok()?,
        })
    }
}
pub(crate) fn made(db: &Connection, key: &[u8; 32], k: &[u8]) -> Result<Option<Made>> {
    Ok(db
        .prepare_cached("SELECT f FROM idx.local WHERE k=?")
        .map_err(storage)?
        .query_row([k], |r| r.get::<_, Vec<u8>>(0))
        .optional()
        .map_err(storage)?
        .and_then(|f| Made::unseal(key, k, &f)))
}
/// The stored basis, only if it was made from the version a save replaces:
/// the same content when that version has a fingerprint, otherwise (a pass
/// that could not read it) the same identity, size and time. A missed save
/// therefore starts a new baseline.
pub(crate) fn previous(
    db: &Connection,
    key: &[u8; 32],
    k: &[u8],
    hash: Option<[u8; 32]>,
    version: [u8; 32],
) -> Result<Option<Basis>> {
    let Some(m) = made(db, key, k)? else {
        return Ok(None);
    };
    if hash.map_or(m.version != version, |h| h != m.content) {
        return Ok(None);
    }
    Ok(load(db, key, k)?.filter(|b| b.content == m.content && b.format == m.format))
}
pub(crate) fn load(db: &Connection, key: &[u8; 32], k: &[u8]) -> Result<Option<Basis>> {
    let Some(blob) = db
        .prepare_cached("SELECT v FROM idx.local WHERE k=?")
        .map_err(storage)?
        .query_row([k], |r| r.get::<_, Vec<u8>>(0))
        .optional()
        .map_err(storage)?
    else {
        return Ok(None);
    };
    // An unreadable basis only means there is nothing to compare with.
    Ok(unseal(&cipher(key), &tag(k), &blob)
        .ok()
        .and_then(|b| Basis::decode(&b)))
}
pub(crate) fn store(
    db: &Connection,
    key: &[u8; 32],
    k: &[u8],
    basis: &Basis,
    version: [u8; 32],
) -> Result<()> {
    let blob = seal(&cipher(key), &tag(k), &basis.encode()?)?;
    let made = Made {
        format: basis.format.clone(),
        version,
        content: basis.content,
    }
    .seal(key, k)?;
    db.prepare_cached("INSERT OR REPLACE INTO idx.local VALUES(?,?,?)")
        .map_err(storage)?
        .execute(params![k, made, blob])
        .map_err(storage)?;
    Ok(())
}
pub(crate) fn forget(db: &Connection, k: &[u8]) -> Result<()> {
    db.prepare_cached("DELETE FROM idx.local WHERE k=?")
        .map_err(storage)?
        .execute([k])
        .map_err(storage)?;
    Ok(())
}
/// Drop every basis of a format that is no longer enabled, and any row that
/// cannot be read with this project's key.
pub(crate) fn prune(db: &Connection, project: &[u8; 32], enabled: &[&str]) -> Result<()> {
    if enabled.is_empty() {
        db.execute("DELETE FROM idx.local", []).map_err(storage)?;
        return Ok(());
    }
    let key = key(project);
    let mut stale = vec![];
    {
        let mut stmt = db.prepare("SELECT k,f FROM idx.local").map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let k: Vec<u8> = row.get(0).map_err(storage)?;
            let keep = row
                .get::<_, Vec<u8>>(1)
                .ok()
                .and_then(|f| Made::unseal(&key, &k, &f))
                .is_some_and(|m| enabled.contains(&m.format.as_str()));
            if !keep {
                stale.push(k);
            }
        }
    }
    for k in stale {
        forget(db, &k)?;
    }
    Ok(())
}

pub(super) fn erase(db: &Connection, key: &[u8; 32], ext: &str) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(storage)?;
    {
        let mut select = tx
            .prepare("SELECT id,v FROM changes ORDER BY id")
            .map_err(storage)?;
        let mut update = tx
            .prepare("UPDATE changes SET v=? WHERE id=?")
            .map_err(storage)?;
        let mut rows = select.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let id: i64 = row.get(0).map_err(storage)?;
            let tag = id.to_le_bytes();
            let mut data: Value =
                super::decode(key, &tag, &row.get::<_, Vec<u8>>(1).map_err(storage)?)?;
            if data["local"]["format"] == ext {
                data.as_object_mut().ok_or("invalid")?.remove("local");
                update
                    .execute(params![super::encode(key, &tag, &data)?, id])
                    .map_err(storage)?;
            }
        }
    }
    tx.commit().map_err(storage)
}

/// Detail for one ledger event. `previous` must come from [`previous`] for
/// the version this event replaces.
pub(crate) fn detail(format: &str, result: &Result<Basis>, previous: Option<Basis>) -> Value {
    let basis = match result {
        Ok(b) => b,
        Err(reason) => return json!({"format":format,"state":"unavailable","reason":reason}),
    };
    match previous.filter(|p| p.format == basis.format) {
        Some(p) => json!({"format":format,"state":"compared","metrics":basis.metrics(),
            "changes":crate::local::compare(&p, basis)}),
        None => json!({"format":format,"state":"baseline","metrics":basis.metrics()}),
    }
}

/// Per top-level folder: candidate counts by format and up to three example
/// paths, from the existing inventory only. Never opens a file.
pub(crate) fn candidates(inventory: &Path, key: &[u8; 32], skip: bool) -> Result<Value> {
    if !inventory.try_exists().map_err(|_| "index")? {
        return Ok(json!([]));
    }
    let db = Connection::open_with_flags(
        inventory,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    db.busy_timeout(std::time::Duration::from_secs(2))
        .map_err(storage)?;
    let mut stmt = db
        .prepare("SELECT k,v FROM files LIMIT 300000")
        .map_err(storage)?;
    let mut rows = stmt.query([]).map_err(storage)?;
    let mut folders = BTreeMap::<String, (BTreeMap<&str, u64>, Vec<String>)>::new();
    while let Some(row) = rows.next().map_err(storage)? {
        let k: Vec<u8> = row.get(0).map_err(storage)?;
        let Ok(e) =
            super::decode::<super::Entry>(key, &k, &row.get::<_, Vec<u8>>(1).map_err(storage)?)
        else {
            continue;
        };
        let path = Path::new(&e.path);
        let Some(format) = local_format(path)
            .or_else(|| crate::registry::format(path).filter(|f| crate::registry::version_only(f)))
        else {
            continue;
        };
        if !crate::registry::version_only(format)
            && (skip && super::suggested(path) || !crate::scope::other(path))
        {
            continue;
        }
        let folder = match path.parent().and_then(|p| p.components().next()) {
            Some(c) => c.as_os_str().to_string_lossy().into_owned(),
            None => String::new(),
        };
        if !folders.contains_key(&folder) && folders.len() >= 64 {
            continue;
        }
        let (counts, examples) = folders.entry(folder).or_default();
        *counts.entry(format).or_default() += 1;
        if examples.len() < 3 {
            examples.push(e.path.clone());
        }
    }
    Ok(json!(folders
        .into_iter()
        .map(|(folder, (counts, examples))| json!({"folder":folder,"counts":counts,"examples":examples}))
        .collect::<Vec<_>>()))
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::super::{Catalog, Creation, Policy, Query, now, report};
    use super::*;
    use crate::scope::Scope;

    const KEY: [u8; 32] = [41; 32];

    struct Project {
        _temp: tempfile::TempDir,
        scope: Scope,
        db: std::path::PathBuf,
    }
    impl Project {
        fn new(formats: &[&str]) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path().canonicalize().unwrap();
            let root = base.join("novel");
            std::fs::create_dir_all(root.join("drafts")).unwrap();
            let scope = Scope::new(&root, &[]).unwrap();
            let db = base.join("records.sqlite");
            let p = Self {
                _temp: temp,
                scope,
                db,
            };
            p.query(Query {
                policy: Some(Policy {
                    enabled: true,
                    skip: true,
                }),
                ..Default::default()
            });
            p.choose(formats);
            p
        }
        /// A new tracking run: reopen and verify every file, as the inventory pass does.
        fn open(&self) -> Catalog {
            self.pass(None)
        }
        /// The same with its own hashing budget; with none left, the pass
        /// keeps metadata only, as for a file over the pass size limit.
        fn pass(&self, budget: Option<u64>) -> Catalog {
            let mut cat = Catalog::open(&self.db, &self.scope, KEY).unwrap();
            if let Some(b) = budget {
                cat.budget = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(b));
            }
            let mut files = vec![];
            for dir in [
                self.scope.root().to_owned(),
                self.scope.root().join("drafts"),
            ] {
                for e in std::fs::read_dir(dir).unwrap() {
                    let path = e.unwrap().path();
                    if path.is_file() {
                        files.push(path);
                    }
                }
            }
            for path in files {
                let e = cat.sample(&self.scope, &path, false).unwrap();
                cat.transaction(|c| c.save_sample(&self.scope, &path, e))
                    .unwrap();
            }
            cat
        }
        fn query(&self, q: Query) -> Value {
            report(&self.db, &self.scope, KEY, q).unwrap()
        }
        fn choose(&self, formats: &[&str]) -> Value {
            self.query(Query {
                local: Some(LocalPolicy {
                    formats: formats.iter().map(|f| f.to_string()).collect(),
                }),
                ..Default::default()
            })
        }
        /// One live save, as the inventory worker records it.
        fn save(&self, cat: &mut Catalog, name: &str, bytes: &[u8]) {
            let path = self.scope.root().join(name);
            let create = !path.exists();
            std::fs::write(&path, bytes).unwrap();
            let sample = cat.sample(&self.scope, &path, true);
            let creation = if create {
                Creation::Hint
            } else {
                Creation::None
            };
            cat.transaction(|c| {
                c.observe(
                    &self.scope,
                    &path,
                    Some("s"),
                    creation,
                    now(),
                    (true, sample),
                )
            })
            .unwrap();
        }
        fn rows(&self) -> Vec<Value> {
            let mut rows = self.query(Query::default())["rows"]
                .as_array()
                .unwrap()
                .clone();
            rows.reverse();
            rows
        }
        fn stored(&self) -> i64 {
            Connection::open(self.db.with_extension("inventory"))
                .unwrap()
                .query_row("SELECT count(*) FROM local", [], |r| r.get(0))
                .unwrap()
        }
    }

    #[test]
    fn recheck_cannot_restore_revoked_measurements() {
        let p = Project::new(&["txt"]);
        let path = p.scope.root().join("a.txt");
        std::fs::write(&path, b"a").unwrap();
        let mut cat = p.open();
        std::fs::write(&path, b"abc").unwrap();
        let stop = cat.cancel.clone();
        stop.store(true, std::sync::atomic::Ordering::Release);
        assert_eq!(cat.recheck(&p.scope, &path), Err("cancelled"));
        assert_eq!(p.stored(), 1);
        stop.store(false, std::sync::atomic::Ordering::Release);
        p.choose(&[]);
        assert_eq!(cat.recheck(&p.scope, &path), Err("cancelled"));
        assert_eq!(p.stored(), 0);
        assert!(p.rows().is_empty());
    }
    #[test]
    fn opt_in_baseline_compare_switch_off_and_back_without_double_counting() {
        let p = Project::new(&[]);
        // Never on by default, for new or existing projects.
        assert_eq!(p.query(Query::default())["local"]["formats"], json!([]));
        let mut cat = p.open();
        p.save(&mut cat, "drafts/a.txt", b"one\n\ntwo\n\nthree\n");
        drop(cat);
        assert!(p.rows()[0].get("local").is_none());
        assert_eq!(
            p.choose(&["txt", "bogus"])["local"]["formats"],
            json!(["txt"])
        );
        // The next run's pass already gives the unchanged file a baseline.
        let mut cat = p.open();
        assert_eq!(p.stored(), 1);
        p.save(&mut cat, "drafts/a.txt", b"one\n\ntwo!\n\nthree\n");
        p.save(&mut cat, "drafts/a.txt", b"three\n\none\n\ntwo!\n");
        drop(cat);
        let rows = p.rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1]["local"]["state"], "compared", "{}", rows[1]);
        assert_eq!(rows[1]["local"]["changes"]["paragraph_edits"], 1);
        let compared = &rows[2]["local"];
        assert_eq!(compared["state"], "compared");
        assert_eq!(compared["changes"]["paragraph_moves"], 1);
        assert_eq!(compared["changes"]["edit_characters_added"], 0);
        assert!(!rows[2].to_string().contains("three"));
        assert_eq!(p.stored(), 1);
        // Off: bases go at once, history stays, events continue without detail.
        p.choose(&[]);
        assert_eq!(p.stored(), 0);
        let mut cat = p.open();
        p.save(&mut cat, "drafts/a.txt", b"four\n");
        drop(cat);
        // Back on: a new baseline from the pass, never the old basis.
        p.choose(&["txt"]);
        let mut cat = p.open();
        p.save(&mut cat, "drafts/a.txt", b"four\n\nfive\n");
        drop(cat);
        let rows = p.rows();
        assert_eq!(rows.len(), 5);
        assert!(rows[3].get("local").is_none());
        let back = &rows[4]["local"];
        assert_eq!(back["state"], "compared");
        assert_eq!(
            (
                &back["changes"]["paragraphs_added"],
                &back["changes"]["paragraphs_removed"]
            ),
            (&json!(1), &json!(0))
        );
        let r = p.query(Query::default());
        assert_eq!(r["totals"], json!({"added":1,"changed":4}), "{r}");
    }

    #[test]
    fn the_inventory_shows_no_format_and_still_prunes_by_it() {
        let p = Project::new(&["txt", "md"]);
        let mut cat = p.open();
        p.save(&mut cat, "a.txt", b"one\n");
        p.save(&mut cat, "b.md", b"# B\n\nx\n");
        drop(cat);
        assert_eq!(p.stored(), 2);
        let rows: Vec<(String, i64)> = Connection::open(p.db.with_extension("inventory"))
            .unwrap()
            .prepare("SELECT typeof(f),length(f) FROM local")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        // Sealed, and the same length for every format.
        assert_eq!(rows[0].0, "blob", "{rows:?}");
        assert_eq!(rows[0], rows[1], "{rows:?}");
        // Turning one format off drops only its basis.
        p.choose(&["md"]);
        assert_eq!(p.stored(), 1);
        let mut cat = p.open();
        p.save(&mut cat, "b.md", b"# B\n\ny\n");
        drop(cat);
        assert_eq!(p.rows().last().unwrap()["local"]["state"], "compared");
    }

    #[test]
    fn a_failing_file_does_not_block_the_next_and_candidates_are_counted() {
        let p = Project::new(&["txt", "md", "png", "svg"]);
        let mut cat = p.open();
        p.save(&mut cat, "drafts/bad.txt", b"PRIVATE\0binary");
        p.save(
            &mut cat,
            "drafts/evil.svg",
            b"<svg><script>fetch('x')</script></svg>",
        );
        p.save(&mut cat, "notes.md", b"# Title\n\nPRIVATE body\n");
        drop(cat);
        let rows = p.rows();
        assert_eq!(
            rows[0]["local"],
            json!({"format":"txt","state":"unavailable","reason":"binary"})
        );
        assert_eq!(rows[1]["local"]["reason"], "script");
        assert_eq!(rows[2]["local"]["state"], "baseline");
        assert!(!serde_json::to_string(&rows).unwrap().contains("PRIVATE"));
        // Candidates come from the inventory, so they need a scan first.
        let mut cat = Catalog::open(&p.db, &p.scope, KEY).unwrap();
        for name in ["drafts/bad.txt", "drafts/evil.svg", "notes.md"] {
            let path = p.scope.root().join(name);
            let f = p.scope.open_other(&path).unwrap();
            cat.transaction(|c| c.baseline(&p.scope, &path, f, false, true))
                .unwrap();
        }
        drop(cat);
        let r = p.query(Query {
            local_candidates: Some(true),
            ..Default::default()
        });
        let drafts = Path::new("drafts");
        assert_eq!(
            r["local"]["candidates"],
            json!([
                {"folder":"","counts":{"md":1},"examples":["notes.md"]},
                {"folder":"drafts","counts":{"svg":1,"txt":1},
                 "examples":[drafts.join("bad.txt"), drafts.join("evil.svg")]}
            ]),
            "{r}"
        );
    }

    #[test]
    fn a_pass_that_cannot_read_a_file_keeps_its_basis() {
        let p = Project::new(&["md"]);
        let mut cat = p.open();
        p.save(&mut cat, "a.md", b"# A\n\na longer paragraph\n");
        drop(cat);
        // Unchanged, but not read: identity, size and time pair the basis.
        let mut cat = p.pass(Some(0));
        assert_eq!(p.stored(), 1);
        p.save(&mut cat, "a.md", b"# A\n\na longer paragraph!\n");
        drop(cat);
        let rows = p.rows();
        assert_eq!(rows[1]["local"]["state"], "compared", "{}", rows[1]);
        assert_eq!(rows[1]["local"]["changes"]["characters_added"], 1);
        // Changed while nothing could read it: no basis, a new baseline.
        std::fs::write(p.scope.root().join("a.md"), b"# A\n\nzz\n").unwrap();
        let mut cat = p.pass(Some(0));
        assert_eq!(p.stored(), 0);
        p.save(&mut cat, "a.md", b"# A\n\nzzz\n");
        drop(cat);
        assert_eq!(p.rows().last().unwrap()["local"]["state"], "baseline");
    }

    #[test]
    fn a_missed_save_starts_a_new_baseline() {
        let p = Project::new(&["md"]);
        let mut cat = p.open();
        p.save(&mut cat, "a.md", b"# A\n\nx\n");
        p.save(&mut cat, "a.md", b"# A\n\ny\n");
        // A change the catalog never saw: the stored basis no longer matches.
        let path = p.scope.root().join("a.md");
        let k = cat.token(Path::new("a.md")).unwrap();
        let key = cat.local.as_ref().unwrap().key;
        let mut stale = load(&cat.db, &key, &k).unwrap().unwrap();
        stale.content = [0; 32];
        let version = made(&cat.db, &key, &k).unwrap().unwrap().version;
        store(&cat.db, &key, &k, &stale, version).unwrap();
        std::fs::write(&path, b"# A\n\nz\n").unwrap();
        let sample = cat.sample(&p.scope, &path, true);
        cat.transaction(|c| {
            c.observe(
                &p.scope,
                &path,
                Some("s"),
                Creation::None,
                now(),
                (true, sample),
            )
        })
        .unwrap();
        let rows = p.rows();
        assert_eq!(rows[1]["local"]["state"], "compared");
        assert_eq!(rows[2]["local"]["state"], "baseline");
    }
}
