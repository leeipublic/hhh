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
}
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
        if self.path.exists() {
            let loaded = self.storage().and_then(|s| {
                s.recover()?;
                s.preference()
            });
            match loaded {
                Ok(mode) => self.mode = mode,
                Err(_) => self.error = true,
            }
        }
    }
    pub(crate) fn storage(&mut self) -> Result<&mut Store> {
        if self.store.is_none() {
            let key = crate::service_key(&self.path)?;
            self.store = Some(Store::open(&self.path, key)?);
        }
        self.store.as_mut().ok_or("storage")
    }
    #[cfg(test)]
    pub(crate) fn test_storage(&mut self) {
        self.store = Some(Store::open(std::path::Path::new(":memory:"), [77; 32]).unwrap());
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
    pub(crate) fn mode(&self) -> &str {
        &self.mode
    }
    pub fn set(&mut self, mode: &str) -> Result<()> {
        self.storage()?.set_preference(mode)?;
        self.mode = mode.into();
        Ok(())
    }
    pub fn start(&mut self, id: &str, choice: Option<Choice>, restore: bool) {
        #[cfg(all(windows, not(test)))]
        let ready = crate::windows::recording_available;
        #[cfg(not(all(windows, not(test))))]
        let ready = || true;
        self.start_checked(id, choice, restore, ready);
    }
    fn start_checked(
        &mut self,
        id: &str,
        choice: Option<Choice>,
        restore: bool,
        ready: impl FnOnce() -> bool,
    ) {
        self.blocked.remove(id);
        let enabled = if restore {
            self.mode == "always"
        } else {
            choice.is_some_and(|v| v.enabled)
        };
        if !restore
            && choice.is_some_and(|v| v.remember)
            && self.set(if enabled { "always" } else { "never" }).is_err()
        {
            self.error = true;
        }
        if self.available && enabled {
            if !ready() {
                self.blocked.insert(id.into());
                return;
            }
            let Ok(_) = self.storage() else {
                self.error = true;
                return;
            };
            let catalog = super::catalog::Catalog::bundled();
            if !cfg!(test) && self.captures.start(id, catalog).is_err() {
                self.blocked.insert(id.into());
                return;
            }
            self.active.insert(id.into());
        }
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
            c.start_checked("p", None, true, || panic!("unavailable"));
            assert!(c.active.is_empty());
        }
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
        let mut c = Consent {
            available: true,
            ..Default::default()
        };
        c.test_storage();
        c.start_checked("p", None, false, || panic!("no consent"));
        let choice = Some(Choice {
            enabled: true,
            remember: false,
        });
        c.start_checked("p", choice, false, || false);
        assert_eq!(c.status().blocked, ["p"]);
        assert!(!c.status().error && c.active.is_empty());
        c.stop("p");
        assert!(c.status().blocked.is_empty());
        c.start_checked("p", choice, false, || true);
        assert_eq!(c.status().active, ["p"]);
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
    fn grant_is_project_bound() {
        let mut c = Consent {
            available: true,
            store: Some(Store::open(std::path::Path::new(":memory:"), [4; 32]).unwrap()),
            ..Default::default()
        };
        c.start(
            "A",
            Some(Choice {
                enabled: true,
                remember: false,
            }),
            false,
        );
        c.start("B", None, true);
        assert_eq!(c.status().active, ["A"]);
        c.stop("A");
        c.set("always").unwrap();
        c.start("C", None, true);
        c.start("D", None, false);
        assert_eq!(c.status().active, ["C"]);
        c.retain(|_| false);
        assert!(c.active.is_empty());
        c.start(
            "D",
            Some(Choice {
                enabled: false,
                remember: true,
            }),
            false,
        );
        assert_eq!(c.mode, "never");
    }
}
