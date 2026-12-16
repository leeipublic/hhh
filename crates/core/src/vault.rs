//! One local database per project. Acquire its key before SQLite creates the file.
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Mutex};

/// The desktop host owns the single writer. Serialize concurrent opens inside it.
/// The DB directory must exist and the database path must remain stable.
pub fn project_key(db: &Path) -> Result<[u8; 32], &'static str> {
    static OPEN: Mutex<()> = Mutex::new(());
    let _guard = OPEN.lock().map_err(|_| "key_unavailable")?;
    load(db, &mut Native)
}

/// For diagnostics only. This path can never create a credential, even if
/// the database disappears between the host's metadata check and this call.
pub fn existing_project_key(db: &Path) -> Result<[u8; 32], &'static str> {
    existing(db, &Native)
}
fn existing(db: &Path, store: &impl Credentials) -> Result<[u8; 32], &'static str> {
    store
        .read(&project_id(db)?)?
        .ok_or("key_missing")?
        .try_into()
        .map_err(|_| "key_invalid")
}

// Only a digest goes into OS credential metadata. Resolve the directory even on
// first use so the lookup stays the same after SQLite creates the database.
fn project_id(db: &Path) -> Result<String, &'static str> {
    let name = db.file_name().ok_or("database_path")?;
    let parent = db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let path = parent
        .canonicalize()
        .map_err(|_| "database_path")?
        .join(name);
    #[cfg(windows)]
    let hash = {
        use std::os::windows::ffi::OsStrExt;
        let bytes: Vec<_> = path
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect();
        Sha256::digest(bytes)
    };
    #[cfg(not(windows))]
    let hash = Sha256::digest(path.as_os_str().as_encoded_bytes());
    use std::fmt::Write;
    let mut id = String::from("hhh.offline.project.v1.");
    for byte in hash {
        write!(&mut id, "{byte:02x}").unwrap();
    }
    Ok(id)
}

trait Credentials {
    fn read(&self, id: &str) -> Result<Option<Vec<u8>>, &'static str>;
    fn write(&mut self, id: &str, key: &[u8; 32]) -> Result<(), &'static str>;
}

fn load(db: &Path, store: &mut impl Credentials) -> Result<[u8; 32], &'static str> {
    let id = project_id(db)?;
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

struct Native;

#[cfg(any(windows, target_os = "macos"))]
fn entry(id: &str) -> Result<keyring::Entry, &'static str> {
    const SERVICE: &str = "hhh.offline.project.v1";
    #[cfg(windows)]
    let credential = keyring::windows::WinCredential::new_with_target(Some(id), SERVICE, "hhh");
    #[cfg(target_os = "macos")]
    let credential = keyring::macos::MacCredential::new_with_target(Some("User"), SERVICE, id);
    let credential = credential.map_err(|_| "key_unavailable")?;
    Ok(keyring::Entry::new_with_credential(Box::new(credential)))
}

#[cfg(any(windows, target_os = "macos"))]
impl Credentials for Native {
    fn read(&self, id: &str) -> Result<Option<Vec<u8>>, &'static str> {
        match entry(id)?.get_secret() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err("key_unavailable"),
        }
    }

    #[cfg(target_os = "macos")]
    fn write(&mut self, id: &str, key: &[u8; 32]) -> Result<(), &'static str> {
        entry(id)?.set_secret(key).map_err(|_| "key_unavailable")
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
        assert_eq!(existing(&db, &store), Err("key_missing"));
        assert_eq!(store.writes, 0);
        let key = load(&db, &mut store).unwrap();
        assert!(existing(&db, &store).unwrap() == key);
        assert_eq!(store.writes, 1);
    }
    #[test]
    fn new_projects_are_distinct_and_reopening_reuses_the_saved_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Fake::default();
        let db = dir.path().join("private.sqlite");
        let key = load(&db, &mut store).unwrap();
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        std::fs::File::create(&db).unwrap();
        assert!(load(&dir.path().join("./private.sqlite"), &mut store).unwrap() == key);
        assert!(load(&dir.path().join("other.sqlite"), &mut store).unwrap() != key);
        assert_eq!(store.writes, 2);
        assert!(store.entries.keys().all(|id| !id.contains("private")));
    }

    #[test]
    fn existing_database_with_missing_or_invalid_key_is_never_rekeyed() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("existing.sqlite");
        std::fs::File::create(&db).unwrap();
        let mut store = Fake::default();
        assert!(matches!(load(&db, &mut store), Err("key_missing")));
        store.entries.insert(project_id(&db).unwrap(), vec![1; 31]);
        assert!(matches!(load(&db, &mut store), Err("key_invalid")));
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
        assert!(matches!(load(&db, &mut store), Err("key_unavailable")));
        assert_eq!(store.writes, 0);
        store.locked = false;
        store.reject_write = true;
        assert!(matches!(load(&db, &mut store), Err("key_unavailable")));
        assert_eq!(store.writes, 1);
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    #[ignore = "opt-in: writes and deletes one disposable hhh credential"]
    fn disposable_native_credential_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let db = dir.path().join(format!("hhh-test-{nonce:02x?}.sqlite"));
        let id = project_id(&db).unwrap();
        assert!(matches!(Native.read(&id), Ok(None)));
        let first = project_key(&db);
        let second = project_key(&db);
        let cleanup = entry(&id).unwrap().delete_credential();
        assert!(cleanup.is_ok());
        assert!(matches!(Native.read(&id), Ok(None)));
        assert!(first.is_ok() && first == second);
    }
}
