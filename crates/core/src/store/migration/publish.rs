//! Publish one fully closed SQLite database. Each attempt has its own private
//! staging directory. Never adopt or delete another attempt after a crash.
use super::{Connection, Path, PathBuf, Result, database_path, storage};
use std::{fs, io};

const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

fn failure(err: io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::AlreadyExists => "exists",
        io::ErrorKind::StorageFull => "full",
        _ => "storage",
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn vacant(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err("exists"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(failure(e)),
    }
}

fn no_sidecars(path: &Path) -> Result<()> {
    for suffix in SIDECARS {
        vacant(&sibling(path, suffix))?;
    }
    Ok(())
}

struct Stage(PathBuf);
impl Stage {
    fn create(parent: &Path) -> Result<Self> {
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).map_err(|_| "random")?;
        let dir = parent.join(format!(".hhh-stage-{:032x}", u128::from_be_bytes(salt)));
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            let mut builder = builder;
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
            builder
        };
        builder.create(&dir).map_err(failure)?;
        Ok(Self(dir))
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let db = self.0.join("copy.sqlite");
        for suffix in SIDECARS {
            let _ = fs::remove_file(sibling(&db, suffix));
        }
        let _ = fs::remove_file(db);
        let _ = fs::remove_dir(&self.0);
    }
}

#[cfg(target_os = "macos")]
fn install_once(src: &Path, dest: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let raw = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| "path");
    let (src, dest) = (raw(src)?, raw(dest)?);
    // SAFETY: both C strings live through this call. RENAME_EXCL prevents
    // replacement even when a concurrent writer wins the last name race.
    if unsafe { libc::renamex_np(src.as_ptr(), dest.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(failure(io::Error::last_os_error()));
    }
    Ok(())
}
#[cfg(not(target_os = "macos"))]
fn install_once(src: &Path, dest: &Path) -> Result<()> {
    // Linking fails closed on volumes without hard links. Drop unlinks only
    // the private staging name, never the installed name.
    fs::hard_link(src, dest).map_err(failure)
}

pub(super) fn verified(
    destination: &Path,
    build: impl FnOnce(&Path) -> Result<Connection>,
) -> Result<()> {
    publish(destination, build, || {})
}

fn publish(
    destination: &Path,
    build: impl FnOnce(&Path) -> Result<Connection>,
    before_install: impl FnOnce(),
) -> Result<()> {
    let destination = database_path(destination)?;
    let parent = destination.parent().ok_or("path")?;
    vacant(&destination)?;
    no_sidecars(&destination)?;
    let stage = Stage::create(parent)?;
    let path = stage.0.join("copy.sqlite");
    let db = build(&path)?;
    let (busy, frames): (i64, i64) = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(storage)?;
    if busy != 0 || frames > 0 {
        return Err("busy");
    }
    db.close().map_err(|(_, e)| storage(e))?;
    vacant(&sibling(&path, "-wal"))?;
    vacant(&sibling(&path, "-shm"))?;
    // SQLite Backup can leave an invalidated rollback journal in the
    // private stage after a successful close. Never publish a hot journal.
    let journal = sibling(&path, "-journal");
    match fs::symlink_metadata(&journal) {
        Ok(meta) if meta.is_file() && meta.len() == 0 => {}
        Ok(meta) if meta.is_file() => {
            use std::io::Read;
            let mut header = [0; 28];
            fs::File::open(journal)
                .and_then(|mut file| file.read_exact(&mut header))
                .map_err(failure)?;
            if header != [0; 28] {
                return Err("integrity");
            }
        }
        Ok(_) => return Err("integrity"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(failure(e)),
    }
    if !fs::symlink_metadata(&path).map_err(failure)?.is_file() {
        return Err("integrity");
    }
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .and_then(|file| file.sync_all())
        .map_err(failure)?;
    before_install();
    no_sidecars(&destination)?;
    install_once(&path, &destination)?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(failure)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(path: &Path) -> Result<Connection> {
        let db = Connection::open(path).map_err(storage)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE; CREATE TABLE example(v INTEGER); INSERT INTO example VALUES(42)").map_err(storage)?;
        Ok(db)
    }
    #[test]
    fn cleanup_failures_and_preserve_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("finished");
        assert_eq!(
            verified(&path, |p| {
                let _db = fixture(p)?;
                Err("full")
            }),
            Err("full")
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let other = sibling(&path, suffix);
            assert_eq!(
                publish(&path, fixture, || fs::write(&other, b"prior").unwrap()),
                Err("exists")
            );
            assert_eq!(fs::read(&other).unwrap(), b"prior");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
            fs::remove_file(other).unwrap();
        }
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn killed_before_install_can_retry() {
        use std::{os::unix::process::ExitStatusExt, process::Command};
        const CHILD: &str = "HHH_STAGE_KILL_TEST";
        if std::env::var_os(CHILD).is_some() {
            assert!(Path::new("synthetic").exists());
            publish(Path::new("finished"), fixture, || {
                // SAFETY: raise targets only this isolated child process.
                unsafe {
                    libc::raise(libc::SIGKILL);
                }
            })
            .unwrap();
            panic!("child survived");
        }
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("synthetic"), []).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .current_dir(dir.path())
            .env(CHILD, "1")
            .arg("killed_before_install_can_retry")
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        let path = dir.path().join("finished");
        assert!(!path.exists());
        verified(&path, fixture).unwrap();
        no_sidecars(&path).unwrap();
        let db = Connection::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT v FROM example", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            42
        );
    }
}
