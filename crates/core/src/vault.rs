//! One local database per project. Acquire its key before SQLite creates the file.
#[cfg(target_os = "macos")]
pub mod macos;
use crate::edition::{self, Edition};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Mutex};

/// The desktop host owns the single writer. Serialize concurrent opens inside it.
/// The DB directory must exist and the database path must remain stable.
pub fn project_key(db: &Path) -> Result<[u8; 32], &'static str> {
    project_key_in(edition::current()?, db)
}

/// [`project_key`] for an explicit edition instead of the installed one.
pub fn project_key_in(edition: &Edition, db: &Path) -> Result<[u8; 32], &'static str> {
    static OPEN: Mutex<()> = Mutex::new(());
    let _guard = OPEN.lock().map_err(|_| "key_unavailable")?;
    load(edition, db, &mut Native::for_db(edition, db))
}

/// For diagnostics only. This path can never create a credential, even if
/// the database disappears between the host's metadata check and this call.
pub fn existing_project_key(db: &Path) -> Result<[u8; 32], &'static str> {
    let edition = edition::current()?;
    existing(edition, db, &Native::for_db(edition, db))
}
fn existing(
    edition: &Edition,
    db: &Path,
    store: &impl Credentials,
) -> Result<[u8; 32], &'static str> {
    store
        .read(&credential_name(edition, db)?)?
        .ok_or("key_missing")?
        .try_into()
        .map_err(|_| "key_invalid")
}

/// The credential name of a project database. Only a digest goes into OS
/// credential metadata. Resolve the directory even on first use so the lookup
/// stays the same after SQLite creates the database.
pub fn credential_name(edition: &Edition, db: &Path) -> Result<String, &'static str> {
    let name = db.file_name().ok_or("database_path")?;
    let parent = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let path = parent
        .canonicalize()
        .map_err(|_| "database_path")?
        .join(name);
    Ok(credential_name_for(edition.keychain_service, &path))
}

/// `<service>.<hex sha256 of the canonical path>`. The path is hashed as given,
/// as UTF-16LE on Windows and as its raw bytes elsewhere.
pub fn credential_name_for(service: &str, canonical: &Path) -> String {
    #[cfg(windows)]
    let hash = {
        use std::os::windows::ffi::OsStrExt;
        let bytes: Vec<_> = canonical
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect();
        Sha256::digest(bytes)
    };
    #[cfg(not(windows))]
    let hash = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    use std::fmt::Write;
    let mut id = format!("{service}.");
    for byte in hash {
        write!(&mut id, "{byte:02x}").unwrap();
    }
    id
}

trait Credentials {
    fn read(&self, id: &str) -> Result<Option<Vec<u8>>, &'static str>;
    fn write(&mut self, id: &str, key: &[u8; 32]) -> Result<(), &'static str>;
}

fn load(
    edition: &Edition,
    db: &Path,
    store: &mut impl Credentials,
) -> Result<[u8; 32], &'static str> {
    let id = credential_name(edition, db)?;
    if let Some(bytes) = store.read(&id)? {
        return bytes.try_into().map_err(|_| "key_invalid");
    }
    // Only an unambiguous absence allows initialization, even for an empty DB.
    match db.symlink_metadata() {
        Ok(_) => return Err("key_missing"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("database_path"),
    }
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| "key_unavailable")?;
    store.write(&id, &key)?;
    if store.read(&id)?.as_deref() != Some(key.as_slice()) {
        return Err("key_unavailable");
    }
    Ok(key)
}

/// The OS credential store under one keychain service.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
struct Native(&'static str, #[cfg(target_os = "macos")] bool);

impl Native {
    fn for_db(edition: &Edition, _db: &Path) -> Self {
        #[cfg(target_os = "macos")]
        {
            let mut native = Self::of(edition);
            native.1 = _db
                .file_stem()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()));
            native
        }
        #[cfg(not(target_os = "macos"))]
        Self::of(edition)
    }

    /// The only way to name the service, so it always comes from the edition.
    fn of(edition: &Edition) -> Self {
        Self(
            edition.keychain_service,
            #[cfg(target_os = "macos")]
            false,
        )
    }
}

#[cfg(any(windows, target_os = "macos"))]
impl Native {
    /// Describes one credential without opening the store.
    #[cfg(windows)]
    fn credential(&self, id: &str) -> Result<keyring::windows::WinCredential, &'static str> {
        keyring::windows::WinCredential::new_with_target(Some(id), self.0, "hhh")
            .map_err(|_| "key_unavailable")
    }

    /// Describes one credential without opening the store.
    #[cfg(target_os = "macos")]
    fn credential(&self, id: &str) -> Result<keyring::macos::MacCredential, &'static str> {
        keyring::macos::MacCredential::new_with_target(Some("User"), self.0, id)
            .map_err(|_| "key_unavailable")
    }

    fn entry(&self, id: &str) -> Result<keyring::Entry, &'static str> {
        Ok(keyring::Entry::new_with_credential(Box::new(
            self.credential(id)?,
        )))
    }
}

#[cfg(any(windows, target_os = "macos"))]
impl Credentials for Native {
    fn read(&self, id: &str) -> Result<Option<Vec<u8>>, &'static str> {
        let read = || match self.entry(id)?.get_secret() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(keyring::Error::NoEntry) => Ok(None),
            #[cfg(target_os = "macos")]
            Err(error) => Err(macos::error(error)),
            #[cfg(windows)]
            Err(_) => Err("key_unavailable"),
        };
        #[cfg(target_os = "macos")]
        return macos::access(self, id, read);
        #[cfg(windows)]
        read()
    }

    #[cfg(target_os = "macos")]
    fn write(&mut self, id: &str, key: &[u8; 32]) -> Result<(), &'static str> {
        macos::access(self, id, || {
            self.entry(id)?.set_secret(key).map_err(macos::error)
        })
    }

    #[cfg(windows)]
    fn write(&mut self, id: &str, key: &[u8; 32]) -> Result<(), &'static str> {
        use windows_sys::Win32::Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
        };

        // keyring 3.6 writes with enterprise persistence (roaming). Restrict
        // persistence to this user's logons on this machine.
        let mut target: Vec<_> = id.encode_utf16().chain([0]).collect();
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: key.len() as u32,
            CredentialBlob: key.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: CredWriteW only reads the input. The NUL-terminated target
        // and 32-byte blob both live until the synchronous call returns.
        if unsafe { CredWriteW(&credential, 0) } == 0 {
            return Err("key_unavailable");
        }
        Ok(())
    }
}

// keyring's mock backend must never be used as a production fallback.
#[cfg(not(any(windows, target_os = "macos")))]
impl Credentials for Native {
    fn read(&self, _: &str) -> Result<Option<Vec<u8>>, &'static str> {
        Err("key_unavailable")
    }

    fn write(&mut self, _: &str, _: &[u8; 32]) -> Result<(), &'static str> {
        Err("key_unavailable")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edition::TEST;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        entries: HashMap<String, Vec<u8>>,
        locked: bool,
        reject_write: bool,
        writes: usize,
    }

    impl Credentials for Fake {
        fn read(&self, id: &str) -> Result<Option<Vec<u8>>, &'static str> {
            if self.locked {
                return Err("key_unavailable");
            }
            Ok(self.entries.get(id).cloned())
        }

        fn write(&mut self, id: &str, key: &[u8; 32]) -> Result<(), &'static str> {
            self.writes += 1;
            if self.reject_write {
                return Err("key_unavailable");
            }
            self.entries.insert(id.into(), key.to_vec());
            Ok(())
        }
    }

    #[test]
    fn status_lookup_never_allocates_keys_for_missing_projects() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("missing");
        let mut store = Fake::default();
        assert_eq!(existing(&TEST, &db, &store), Err("key_missing"));
        assert_eq!(store.writes, 0);
        let key = load(&TEST, &db, &mut store).unwrap();
        assert!(existing(&TEST, &db, &store).unwrap() == key);
        assert_eq!(store.writes, 1);
    }
    #[test]
    fn new_projects_are_distinct_and_reopening_reuses_the_saved_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Fake::default();
        let db = dir.path().join("private.sqlite");
        let key = load(&TEST, &db, &mut store).unwrap();
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        std::fs::File::create(&db).unwrap();
        assert!(load(&TEST, &dir.path().join("./private.sqlite"), &mut store).unwrap() == key);
        assert!(load(&TEST, &dir.path().join("other.sqlite"), &mut store).unwrap() != key);
        assert_eq!(store.writes, 2);
        assert!(store.entries.keys().all(|id| !id.contains("private")));
    }

    #[test]
    fn credential_names_follow_the_edition_service_and_canonical_path() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = dir.path().canonicalize().unwrap().join("a.sqlite");
        let name = credential_name(&TEST, &dir.path().join("./a.sqlite")).unwrap();
        assert_eq!(name, credential_name_for(TEST.keychain_service, &canonical));
        let prefix = format!("{}.", TEST.keychain_service);
        let digest = name.strip_prefix(&prefix).unwrap();
        assert!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()));
        let other = credential_name_for("other", &canonical);
        assert_eq!(other.strip_prefix("other."), Some(digest));
        // Neither the file name nor the folder appears in OS metadata.
        assert!(!name.contains("a.sqlite"));
    }

    /// Without this, a link anywhere in the folder would give one database two
    /// credential names, and the second would look like a missing key.
    #[cfg(unix)]
    #[test]
    fn credential_names_resolve_links_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let canonical = real.canonicalize().unwrap().join("a.sqlite");
        let via_link = credential_name(&TEST, &link.join("a.sqlite")).unwrap();
        assert_eq!(
            via_link,
            credential_name(&TEST, &real.join("a.sqlite")).unwrap()
        );
        assert_eq!(
            via_link,
            credential_name_for(TEST.keychain_service, &canonical)
        );
        assert_ne!(
            via_link,
            credential_name_for(TEST.keychain_service, &link.join("a.sqlite"))
        );
    }

    /// Only the ignored round trip opens the store, so check the service and
    /// account it would be given here.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn the_native_store_uses_the_edition_service_and_the_credential_name() {
        let dir = tempfile::tempdir().unwrap();
        let id = credential_name(&TEST, &dir.path().join("a.sqlite")).unwrap();
        let credential = Native::of(&TEST).credential(&id).unwrap();
        #[cfg(target_os = "macos")]
        {
            assert_eq!(credential.service, TEST.keychain_service);
            assert_eq!(credential.account, id);
        }
        #[cfg(windows)]
        {
            assert_eq!(credential.target_name, id);
            assert_eq!(credential.username, "hhh");
        }
    }

    #[test]
    fn existing_database_with_missing_or_invalid_key_is_never_rekeyed() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("existing.sqlite");
        std::fs::File::create(&db).unwrap();
        let mut store = Fake::default();
        assert!(matches!(load(&TEST, &db, &mut store), Err("key_missing")));
        store
            .entries
            .insert(credential_name(&TEST, &db).unwrap(), vec![1; 31]);
        assert!(matches!(load(&TEST, &db, &mut store), Err("key_invalid")));
        assert_eq!(store.writes, 0);
    }

    #[test]
    fn inaccessible_store_never_falls_back_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("new.sqlite");
        let mut store = Fake {
            locked: true,
            ..Fake::default()
        };
        assert!(matches!(
            load(&TEST, &db, &mut store),
            Err("key_unavailable")
        ));
        assert_eq!(store.writes, 0);
        store.locked = false;
        store.reject_write = true;
        assert!(matches!(
            load(&TEST, &db, &mut store),
            Err("key_unavailable")
        ));
        assert_eq!(store.writes, 1);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    #[ignore = "opt-in: writes and deletes one disposable hhh credential"]
    fn disposable_native_credential_round_trip() {
        #[cfg(target_os = "macos")]
        macos::defer_prompts();
        let dir = tempfile::tempdir().unwrap();
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let db = dir.path().join(format!("disposable-{nonce:02x?}.sqlite"));
        let id = credential_name(&TEST, &db).unwrap();
        let native = Native::of(&TEST);
        assert!(matches!(native.read(&id), Ok(None)));
        let first = project_key_in(&TEST, &db);
        let second = project_key_in(&TEST, &db);
        let cleanup = native.entry(&id).unwrap().delete_credential();
        assert!(cleanup.is_ok());
        assert!(matches!(native.read(&id), Ok(None)));
        assert!(first.is_ok() && first == second);
    }
}
