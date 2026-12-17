use super::*;
use crate::app_sessions::consent::Choice;

#[derive(Default)]
pub(super) struct Preparation {
    pub(super) queued: bool,
    pub(super) warm: Option<Tracker>,
    pub(super) request: Option<RequestStart>,
    failed: bool,
    retried_inventory: bool,
    pub(super) cleared: bool,
}
pub(super) struct RequestStart {
    pub(super) token: String,
    pub(super) session: Option<String>,
    pub(super) apps: Option<Choice>,
}
impl Preparation {
    pub(super) fn queued() -> Self {
        Self {
            queued: true,
            ..Default::default()
        }
    }
    fn inventory_result(&mut self, issues: &[&'static str]) -> Result<()> {
        let Some(&first) = issues.first() else {
            return Ok(());
        };
        // A build can remove a directory between enumeration and opening it.
        // Require a fresh, complete pass, preserving the pending start and consent.
        if !self.retried_inventory && issues.iter().all(|&e| e == "unavailable") {
            self.retried_inventory = true;
            self.warm = None;
            self.queued = true;
            return Ok(());
        }
        Err(first)
    }
    pub(super) fn ready(&self) -> bool {
        self.warm.as_ref().is_some_and(Tracker::prepared)
    }
    pub(super) fn status(&self) -> Option<Value> {
        let state = if self.cleared {
            "cleared"
        } else if self.failed {
            "failed"
        } else if self.queued {
            "queued"
        } else if self.ready() {
            "ready"
        } else if self.warm.is_some() {
            "indexing"
        } else {
            return None;
        };
        Some(
            serde_json::json!({"state":state,"ticket":self.request.as_ref().map(|r|&r.token),"remaining":self.warm.as_ref().map_or(0,Tracker::pending)}),
        )
    }
}
impl Project {
    pub(super) fn register(&mut self, key: [u8; 32]) -> Result<()> {
        self.verified_scope()?;
        let mut store = Store::open(&self.db, &self.root, key)?;
        store.bind_scope(self.identity.clone(), &[])?;
        self.load_history(&store, true)?;
        self.verified_scope()?;
        let marker = self.db.with_extension("paused");
        if !marker_valid(&marker)? && !marker_valid(&self.db.with_extension("tracking"))? {
            File::create_new(marker).map_err(|_| "storage")?;
        }
        self.index = Preparation::queued();
        Ok(())
    }
    pub(super) fn invalidate_index(&mut self) -> Result<()> {
        if self.index.request.is_some() {
            return Err("busy");
        }
        if self.tracker.is_none() {
            self.index = Preparation::queued();
        }
        Ok(())
    }
    pub(super) fn open_index(&mut self, key: [u8; 32]) -> Result<()> {
        let mut t =
            Tracker::start_selected_using(&self.root, &self.db, &[], &self.identity, |_| Ok(key))?;
        t.prepare_recording()?;
        self.index.warm = Some(t);
        self.index.queued = false;
        Ok(())
    }
    pub(super) fn reserve(
        &mut self,
        additions: &[PathBuf],
        session: Option<String>,
        apps: Option<Choice>,
    ) -> Result<()> {
        if self.tracker.is_some() || self.importing.batch.is_some() {
            return Err("busy");
        }
        if let Some(r) = &self.index.request {
            return if r.session == session && additions.is_empty() {
                Ok(())
            } else {
                Err("busy")
            };
        }
        if !additions.is_empty() {
            Scope::new(&self.root, additions)?;
            self.check_folder()?;
            let mut store = Store::open(&self.db, &self.root, existing_project_key(&self.db)?)?;
            self.invalidate_index()?;
            store.bind_scope(self.identity.clone(), additions)?;
            self.invalidate_scope();
            self.importing = ImportState::default();
            self.load_history(&store, true)?;
        }
        if self.index.warm.is_none() {
            self.index = Preparation::queued()
        }
        self.view.error = None;
        self.index.request = Some(RequestStart {
            token: uuid::Uuid::new_v4().to_string(),
            session,
            apps,
        });
        Ok(())
    }
    pub(super) fn cancel_start(&mut self, token: Option<&str>) -> Result<()> {
        let r = self.index.request.as_ref().ok_or("stale")?;
        if Some(r.token.as_str()) != token {
            return Err("stale");
        }
        self.index.request = None;
        Ok(())
    }
    fn prepare_step(&mut self) -> Result<()> {
        if self.index.queued {
            self.check_folder()?;
            self.open_index(existing_project_key(&self.db)?)?;
        }
        // Park ready observers. Notifications stay in the bounded inbox until
        // requested. Overflow invokes full recovery before the gate can open.
        if self.index.request.is_none() && self.index.ready() {
            return Ok(());
        }
        if let Some(t) = self.index.warm.as_mut() {
            t.tick(Duration::ZERO)?;
            let issues = t.issues();
            self.index.inventory_result(&issues)?;
        }
        Ok(())
    }
}
impl Projects {
    pub(super) fn prepare_round(&mut self) {
        let mut active = self
            .items
            .iter()
            .filter(|p| p.index.warm.is_some() && !p.index.ready())
            .count();
        let mut starts = Vec::new();
        let mut failures = Vec::new();
        // Two ordinary scans plus one slot reserved for an explicit request.
        for requested in [true, false] {
            for p in &mut self.items {
                if p.index.request.is_some() != requested
                    || p.importing.batch.is_some()
                    || p.tracker.is_some()
                {
                    continue;
                }
                if p.index.queued {
                    if active >= if requested { 3 } else { 2 } {
                        continue;
                    }
                    active += 1;
                }
                let result = p.prepare_step();
                if let Err(e) = result {
                    p.index = Preparation {
                        failed: true,
                        ..Default::default()
                    };
                    failures.push(p.view.id.clone());
                    p.view.error = Some(e);
                } else if requested && p.index.ready() {
                    starts.push(p.view.id.clone());
                }
            }
        }
        for id in starts {
            if let Err(e) = self.activate_pending(&id)
                && let Some(p) = self.items.iter_mut().find(|p| p.view.id == id)
            {
                if e == "busy" && p.index.warm.is_some() {
                    continue;
                }
                if p.view.tracking {
                    let _ = p.pause();
                }
                p.index = Preparation {
                    failed: true,
                    ..Default::default()
                };
                failures.push(id);
                p.view.error = Some(e);
            }
        }
        for id in failures {
            use crate::journal::Phase;
            if self
                .journal
                .active
                .get(&id)
                .is_some_and(|s| s.state == Phase::Auto)
            {
                let _ = self.change(&id, Phase::Manual, crate::now_ms(), false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_inventory_failure_requeues_only_once_without_losing_start() {
        let mut index = Preparation {
            request: Some(RequestStart {
                token: "ticket".into(),
                session: Some("session".into()),
                apps: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            index.inventory_result(&["unavailable", "locked"]),
            Err("unavailable")
        );
        assert!(!index.queued);
        index.inventory_result(&["unavailable"]).unwrap();
        assert!(index.queued);
        assert!(!index.ready());
        assert_eq!(index.status().unwrap()["ticket"], "ticket");
        index.queued = false;
        assert_eq!(index.inventory_result(&["unavailable"]), Err("unavailable"));
        assert!(!index.queued);
    }
}
