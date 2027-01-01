use super::store::Store;
use crate::Result;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::PathBuf};
#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub enabled: bool,
    pub remember: bool,
}
/// Why app session recording cannot run. Only build identifiers are exposed.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum Unavailable {
    /// Compiled without the platform's session recording feature.
    BuildDisabled,
    /// Intel Macs are not validated.
    UnsupportedArch,
    /// The system build could not be read or was not recorded at build time.
    OsUnknown,
    /// The system changed after the checked build was compiled.
    OsChanged { built: String, current: String },
    /// No session recording on this operating system.
    UnsupportedPlatform,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    live: std::collections::BTreeMap<String, serde_json::Value>,
    local_trial: bool,
    mode: String,
    available: bool,
    unavailable: Option<Unavailable>,
    active: Vec<String>,
    blocked: Vec<String>,
    error: bool,
}
#[derive(Default)]
pub struct Consent {
    path: PathBuf,
    pub(super) store: Option<Store>,
    mode: String,
    available: bool,
    unavailable: Option<Unavailable>,
    active: BTreeSet<String>,
    blocked: BTreeSet<String>,
    error: bool,
    pub(super) captures: super::observer::Sessions,
    /// The store opened and its saved journal has not been read yet.
    opened: bool,
    /// "never" was chosen while the store could not be opened. It wins over
    /// the saved mode and is saved when the store opens.
    unsaved_never: bool,
    /// Replaces the keychain lookup so tests never touch real credentials.
    #[cfg(test)]
    keys: Option<Keys>,
}
#[cfg(test)]
pub(crate) type Keys = fn(&std::path::Path) -> Result<[u8; 32]>;
impl Consent {
    pub(crate) fn capture(&self, id: &str) -> Option<String> {
        self.captures.capture(id)
    }
    pub(crate) fn existing(&self) -> Option<&Store> {
        self.store.as_ref()
    }
    pub fn link(&mut self, id: &str, row: i64) {
        self.captures.link(id, row)
    }
    pub fn init(&mut self, path: PathBuf) {
        self.path = path;
        let unavailable: Option<Unavailable>;
        #[cfg(target_os = "macos")]
        {
            unavailable = crate::macos::recording_unavailable();
        }
        #[cfg(windows)]
        {
            // Advertise build support, not a transient startup foreground window.
            // Validate the live console for each consented start after indexing.
            unavailable = (!cfg!(feature = "windows-session-recording"))
                .then_some(Unavailable::BuildDisabled);
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            unavailable = Some(Unavailable::UnsupportedPlatform);
        }
        self.available = unavailable.is_none();
        self.unavailable = unavailable;
        self.mode = "ask".into();
        if self.path.exists() && self.storage().is_err() {
            self.error = true;
        }
    }
    /// Opens the store on first use. A store that could not be opened at
    /// launch, for example because the keychain prompt was declined, loads the
    /// saved mode and recovers interrupted sessions when it opens later.
    pub(crate) fn storage(&mut self) -> Result<&mut Store> {
        if self.store.is_none() {
            #[cfg(test)]
            let key = self.keys.ok_or("key_unavailable")?(&self.path)?;
            #[cfg(not(test))]
            let key = crate::service_key(&self.path)?;
            let mut store = Store::open(&self.path, key)?;
            // Read the mode first so a damaged session record cannot hide it.
            let mode = store.preference();
            let recovered = store.recover();
            let mode = if std::mem::take(&mut self.unsaved_never) {
                store.set_preference("never")
            } else {
                mode.map(|mode| self.mode = mode)
            };
            self.error = mode.is_err() || recovered.is_err();
            self.store = Some(store);
            self.opened = true;
        }
        self.store.as_mut().ok_or("storage")
    }
    /// Reports once that the store has opened, so its saved journal can be
    /// read before anything new is written to it.
    pub(crate) fn take_opened(&mut self) -> bool {
        std::mem::take(&mut self.opened)
    }
    #[cfg(test)]
    pub(crate) fn test_keys(&mut self, keys: Option<Keys>) {
        self.keys = keys;
    }
    /// Lets runtime tests exercise a recorder this build may lack, through
    /// the real start path with a scripted observer.
    #[cfg(test)]
    pub(crate) fn test_available(&mut self) {
        self.test_observer(super::observer::scripted::STEADY);
    }
    #[cfg(test)]
    pub(crate) fn test_observer(&mut self, opener: super::observer::Opener) {
        self.available = true;
        self.captures.inject(opener);
    }
    #[cfg(test)]
    pub(crate) fn test_storage(&mut self) {
        self.test_storage_at(std::path::Path::new(":memory:"));
    }
    /// A store in a file, so a test can make its writes fail.
    #[cfg(test)]
    pub(crate) fn test_storage_at(&mut self, path: &std::path::Path) {
        self.store = Some(Store::open(path, [77; 32]).unwrap());
    }
    /// Makes every later save of the mode in this file fail, as a full disk
    /// would, while other records can still be written.
    #[cfg(test)]
    pub(crate) fn test_block_mode_writes(path: &std::path::Path) {
        rusqlite::Connection::open(path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER block BEFORE INSERT ON preferences WHEN NEW.key='mode' BEGIN SELECT RAISE(ABORT,'x'); END;",
            )
            .unwrap();
    }
    #[cfg(test)]
    pub fn status(&self) -> Status {
        self.snapshot(None)
    }
    pub fn snapshot(&self, detail: Option<&str>) -> Status {
        Status {
            live: self.captures.summaries(detail),
            local_trial: self.available
                && cfg!(any(
                    all(target_os = "macos", feature = "mac-session-recording"),
                    all(windows, feature = "windows-session-recording")
                )),
            mode: self.mode.clone(),
            available: self.available,
            unavailable: self.unavailable.clone(),
            blocked: self.blocked.iter().cloned().collect(),
            active: self.active.iter().cloned().collect(),
            error: self.error,
        }
    }
    pub(crate) fn available(&self) -> bool {
        self.available && !self.error
    }
    pub(crate) fn mode(&self) -> &str {
        &self.mode
    }
    /// Saves the mode. A storage failure is also reported in the status.
    /// "never" applies even when it cannot be saved, so apps are not recorded
    /// against the person's latest choice.
    pub fn set(&mut self, mode: &str) -> Result<()> {
        if !matches!(mode, "ask" | "always" | "never") {
            return Err("invalid");
        }
        if let Err(e) = self.storage().and_then(|s| s.set_preference(mode)) {
            self.error = true;
            if mode == "never" {
                self.mode = mode.into();
                self.unsaved_never = self.store.is_none();
            }
            return Err(e);
        }
        self.mode = mode.into();
        self.error = false;
        self.unsaved_never = false;
        Ok(())
    }
    /// Starts app recording for a running session when the person agreed to
    /// it (`enabled`). The answer was saved when the start was requested, if
    /// it was remembered. A relaunch never resumes app recording on its own:
    /// sessions left by a quit load as recovered history, and their app
    /// captures are sealed as interrupted.
    pub fn start(&mut self, id: &str, enabled: bool) {
        self.blocked.remove(id);
        if !self.available || !enabled {
            return;
        }
        if !self.captures.ready() {
            self.blocked.insert(id.into());
            return;
        }
        if self.storage().is_err() {
            self.error = true;
            return;
        }
        let Some(store) = self.store.as_mut() else {
            return;
        };
        let catalog = super::catalog::current(store);
        match self.captures.start(id, catalog, store) {
            Ok(()) => {}
            // The part before a quick pause could not be saved.
            Err("storage") => {
                self.error = true;
                return;
            }
            Err(_) => {
                self.blocked.insert(id.into());
                return;
            }
        }
        self.active.insert(id.into());
        // The store accepted this session.
        self.error = false;
    }
    pub fn stop(&mut self, id: &str) {
        self.blocked.remove(id);
        self.active.remove(id);
        self.captures.stop(id);
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.blocked.clear();
        self.active.clear();
        if let Some(store) = self.store.as_mut() {
            self.captures.shutdown(store)?;
        }
        Ok(())
    }
    pub fn retain(&mut self, tracking: impl Fn(&str) -> bool) {
        self.blocked.retain(|id| tracking(id));
        self.active.retain(|id| tracking(id));
        if let Some(store) = self.store.as_mut()
            && self.captures.service(store, tracking).is_err()
        {
            self.error = true;
            self.active.clear();
            self.captures = Default::default();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_preferences_survive_reopen_without_enabling_an_unavailable_recorder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.sqlite");
        let mut c = Consent::default();
        for mode in ["always", "never", "ask"] {
            c.store = Some(Store::open(&path, [7; 32]).unwrap());
            c.set(mode).unwrap();
            c.store = None;
            assert_eq!(
                Store::open(&path, [7; 32]).unwrap().preference().unwrap(),
                mode
            );
            // An unavailable recorder is never checked or opened.
            c.start("p", true);
            assert!(c.active.is_empty() && c.blocked.is_empty());
        }
    }
    const KEY: [u8; 32] = [9; 32];
    fn unlocked(_: &std::path::Path) -> Result<[u8; 32]> {
        Ok(KEY)
    }
    fn locked(_: &std::path::Path) -> Result<[u8; 32]> {
        Err("key_unavailable")
    }
    fn saved(path: &std::path::Path, mode: &str) -> Store {
        let store = Store::open(path, KEY).unwrap();
        store.set_preference(mode).unwrap();
        store
    }
    fn record(project: &str) -> super::super::store::Record {
        super::super::store::Record {
            project: project.into(),
            ..Default::default()
        }
    }
    #[test]
    fn a_damaged_unfinished_session_keeps_the_saved_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-sessions.sqlite");
        let mut store = saved(&path, "always");
        store.append("bad", 1, &record("p")).unwrap();
        store.append("good", 1, &record("p")).unwrap();
        drop(store);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM batches WHERE id='bad'", [])
            .unwrap();
        let mut c = Consent {
            keys: Some(unlocked),
            ..Default::default()
        };
        c.init(path);
        assert_eq!((c.mode(), c.status().error), ("always", false));
        let store = c.existing().unwrap();
        assert_eq!(store.ids("damaged").unwrap(), ["bad"]);
        assert!(store.ids("recording").unwrap().is_empty());
        assert!(store.verified("good").unwrap().interrupted);
    }
    #[test]
    fn a_store_locked_at_launch_loads_the_saved_mode_when_it_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-sessions.sqlite");
        drop(saved(&path, "always"));
        let mut c = Consent {
            keys: Some(locked),
            ..Default::default()
        };
        c.init(path);
        assert_eq!((c.mode(), c.status().error), ("ask", true));
        assert!(c.existing().is_none());
        assert!(c.storage().is_err() && c.status().error);
        assert!(!c.take_opened());
        c.keys = Some(unlocked);
        c.storage().unwrap();
        assert_eq!((c.mode(), c.status().error), ("always", false));
        assert!(c.take_opened() && !c.take_opened());
    }
    #[test]
    fn a_later_save_or_start_clears_the_storage_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-sessions.sqlite");
        // A mode written under another key cannot be read with this one.
        Store::open(&path, [1; 32])
            .unwrap()
            .set_preference("always")
            .unwrap();
        let open = |path: &std::path::Path| {
            let mut c = Consent {
                keys: Some(unlocked),
                ..Default::default()
            };
            c.init(path.into());
            // Exercise a recorder this build may lack.
            c.test_available();
            assert!(c.existing().is_some());
            assert_eq!((c.mode(), c.status().error), ("ask", true));
            c
        };
        let mut c = open(&path);
        c.set("always").unwrap();
        assert_eq!((c.mode(), c.status().error), ("always", false));
        Store::open(&path, [1; 32])
            .unwrap()
            .set_preference("never")
            .unwrap();
        let mut c = open(&path);
        c.start("p", true);
        assert_eq!(c.status().active, ["p"]);
        assert!(!c.status().error);
    }
    #[test]
    fn a_failed_recovery_keeps_the_saved_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-sessions.sqlite");
        let mut store = saved(&path, "always");
        store.append("s", 1, &record("p")).unwrap();
        drop(store);
        // Sealing needs an update, so recovery fails with a storage error
        // rather than moving the record aside.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER block BEFORE UPDATE ON sessions BEGIN SELECT RAISE(ABORT,'x'); END;",
            )
            .unwrap();
        let mut c = Consent {
            keys: Some(unlocked),
            ..Default::default()
        };
        c.init(path);
        assert_eq!((c.mode(), c.status().error), ("always", true));
        assert_eq!(c.existing().unwrap().ids("recording").unwrap(), ["s"]);
    }
    #[test]
    fn never_applies_even_when_it_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-sessions.sqlite");
        drop(saved(&path, "always"));
        // The store cannot be opened yet, for example after a declined
        // keychain prompt.
        let mut c = Consent {
            keys: Some(locked),
            ..Default::default()
        };
        c.init(path.clone());
        assert_eq!(c.set("always"), Err("key_unavailable"));
        assert_eq!((c.mode(), c.status().error), ("ask", true));
        assert_eq!(c.set("never"), Err("key_unavailable"));
        assert_eq!((c.mode(), c.status().error), ("never", true));
        // The unsaved "never" wins over the saved mode once the store opens.
        c.keys = Some(unlocked);
        c.storage().unwrap();
        assert_eq!((c.mode(), c.status().error), ("never", false));
        assert_eq!(c.existing().unwrap().preference().unwrap(), "never");
        // A write that fails keeps every mode but "never".
        c.set("always").unwrap();
        Consent::test_block_mode_writes(&path);
        assert_eq!(c.set("ask"), Err("storage"));
        assert_eq!((c.mode(), c.status().error), ("always", true));
        assert_eq!(c.set("never"), Err("storage"));
        assert_eq!((c.mode(), c.status().error), ("never", true));
        assert_eq!(c.set("sometimes"), Err("invalid"));
        assert_eq!(c.mode(), "never");
    }
    #[test]
    fn status_explains_why_apps_cannot_be_recorded() {
        let mut c = Consent::default();
        let dir = tempfile::tempdir().unwrap();
        c.init(dir.path().join("absent.sqlite"));
        let status = c.status();
        assert_eq!(status.available, status.unavailable.is_none());
        let built = cfg!(any(
            all(target_os = "macos", feature = "mac-session-recording"),
            all(windows, feature = "windows-session-recording")
        ));
        if !built {
            let expected = if cfg!(all(target_os = "macos", not(target_arch = "aarch64"))) {
                Unavailable::UnsupportedArch
            } else if cfg!(any(target_os = "macos", windows)) {
                Unavailable::BuildDisabled
            } else {
                Unavailable::UnsupportedPlatform
            };
            assert_eq!(status.unavailable, Some(expected));
        }
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["available"], status.available);
        assert_eq!(
            serde_json::to_value(Unavailable::OsChanged {
                built: "26B123".into(),
                current: "26C5".into()
            })
            .unwrap(),
            serde_json::json!({"code": "os_changed", "built": "26B123", "current": "26C5"})
        );
        assert_eq!(
            serde_json::to_value(Unavailable::BuildDisabled).unwrap(),
            serde_json::json!({"code": "build_disabled"})
        );
    }
    #[test]
    fn a_blocked_start_does_not_disable_the_next_session() {
        use super::super::observer::scripted::{FAILS, NOT_READY, STEADY};
        let mut c = Consent::default();
        c.test_storage();
        // The console is locked or another user's.
        c.test_observer(NOT_READY);
        c.start("p", true);
        assert_eq!(c.status().blocked, ["p"]);
        assert!(!c.status().error && c.active.is_empty());
        assert!(c.capture("p").is_none());
        // Files only: the console is not checked and the block is cleared.
        c.start("p", false);
        assert!(c.status().blocked.is_empty());
        c.start("p", true);
        c.stop("p");
        assert!(c.status().blocked.is_empty());
        // The observer cannot start.
        c.test_observer(FAILS);
        c.start("p", true);
        assert_eq!(c.status().blocked, ["p"]);
        assert!(c.capture("p").is_none());
        c.test_observer(STEADY);
        c.start("p", true);
        assert_eq!(c.status().active, ["p"]);
        assert!(c.status().blocked.is_empty() && c.capture("p").is_some());
    }
    #[cfg(windows)]
    #[test]
    fn windows_build_support_is_independent_of_startup_focus() {
        let mut c = Consent::default();
        let dir = tempfile::tempdir().unwrap();
        c.init(dir.path().join("absent.sqlite"));
        let supported = cfg!(feature = "windows-session-recording");
        if !supported {
            assert!(!crate::windows::recording_available());
        }
        assert_eq!(c.status().available, supported);
        assert_eq!(c.status().local_trial, supported);
        assert!(c.active.is_empty() && c.store.is_none());
    }
    #[cfg(all(windows, feature = "windows-session-recording"))]
    #[test]
    #[ignore = "requires an unlocked interactive Windows console"]
    fn interactive_windows_preflight() {
        // Verify the real start gate without enumerating or recording apps.
        assert!(crate::windows::recording_available());
    }
    #[test]
    fn a_failed_save_on_a_quick_resume_is_a_storage_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("apps.sqlite");
        let mut c = Consent::default();
        c.test_available();
        c.test_storage_at(&path);
        c.start("p", true);
        c.retain(|_| true);
        // Paused, then resumed before the next service round.
        c.stop("p");
        let block = "CREATE TRIGGER b1 BEFORE INSERT ON batches BEGIN SELECT RAISE(ABORT,'x'); END;
            CREATE TRIGGER b2 BEFORE UPDATE ON sessions BEGIN SELECT RAISE(ABORT,'x'); END;";
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(block).unwrap();
        c.start("p", true);
        let status = c.status();
        assert!(status.error && status.blocked.is_empty() && status.active.is_empty());
        // Once writes work again the earlier part is sealed and apps record.
        db.execute_batch("DROP TRIGGER b1; DROP TRIGGER b2;")
            .unwrap();
        c.start("p", true);
        let status = c.status();
        assert!(!status.error && status.blocked.is_empty());
        assert_eq!(status.active, ["p"]);
        assert_eq!(c.existing().unwrap().ids("sealed").unwrap().len(), 1);
    }
    #[test]
    fn grant_is_project_bound() {
        let mut c = Consent::default();
        c.test_available();
        c.test_storage();
        c.start("A", true);
        c.start("B", false);
        assert_eq!(c.status().active, ["A"]);
        assert!(c.capture("A").is_some() && c.capture("B").is_none());
        c.stop("A");
        assert!(c.capture("A").is_none());
        // The mode alone never starts apps; only the session's answer does.
        c.set("always").unwrap();
        c.start("C", true);
        c.start("D", false);
        assert_eq!(c.status().active, ["C"]);
        // Sessions that stopped tracking are saved and sealed.
        c.retain(|id| id == "C");
        assert_eq!(c.status().active, ["C"]);
        assert_eq!(c.existing().unwrap().ids("recording").unwrap().len(), 1);
        assert!(!c.status().error && c.capture("C").is_some());
        c.retain(|_| false);
        assert!(c.active.is_empty() && c.capture("C").is_none());
        let store = c.existing().unwrap();
        assert!(store.ids("recording").unwrap().is_empty());
        assert_eq!(store.ids("sealed").unwrap().len(), 2);
    }
}
