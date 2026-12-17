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
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    live: std::collections::BTreeMap<String, serde_json::Value>,
    local_trial: bool,
    mode: String,
    available: bool,
    active: Vec<String>,
    error: bool,
}
#[derive(Default)]
pub struct Consent {
    path: PathBuf,
    pub(super) store: Option<Store>,
    mode: String,
    available: bool,
    active: BTreeSet<String>,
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
        #[cfg(target_os = "macos")]
        {
            self.available = crate::macos::recording_available();
        }
        #[cfg(windows)]
        {
            self.available = crate::windows::recording_available();
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            self.available = false;
        }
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
                && cfg!(all(target_os = "macos", feature = "mac-session-recording")),
            mode: self.mode.clone(),
            available: self.available,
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
        #[cfg(all(windows, not(test)))]
        if self.available && enabled && !crate::windows::recording_available() {
            self.error = true;
            return;
        }
        if self.available && enabled {
            let Ok(_) = self.storage() else {
                self.error = true;
                return;
            };
            let catalog = super::catalog::Catalog::bundled();
            if !cfg!(test) && self.captures.start(id, catalog).is_err() {
                self.error = true;
                return;
            }
            self.active.insert(id.into());
        }
    }
    pub fn stop(&mut self, id: &str) {
        self.active.remove(id);
        self.captures.stop(id);
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.active.clear();
        if let Some(store) = self.store.as_mut() {
            self.captures.shutdown(store)?;
        }
        Ok(())
    }
    pub fn retain(&mut self, tracking: impl Fn(&str) -> bool) {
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
