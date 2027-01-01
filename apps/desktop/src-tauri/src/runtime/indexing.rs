use super::*;
use crate::app_sessions::consent::Choice;
use hhh_core::watch::FOLDER_UNAVAILABLE;

#[derive(Default)]
pub(super) struct Preparation {
    pub(super) queued: bool,
    pub(super) warm: Option<Tracker>,
    pub(super) request: Option<RequestStart>,
    failed: bool,
    retried_inventory: bool,
    pub(super) cleared: bool,
    // The inventory at the time of a failure, with the counts and up to three
    // unreadable paths, so the failed state can still explain itself.
    last: Option<Value>,
}
pub(super) struct RequestStart {
    pub(super) token: String,
    pub(super) session: Option<String>,
    pub(super) apps: Option<Choice>,
    pub(super) options: Option<RecordingOptions>,
    pub(super) approval: Option<preferences::Approval>,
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
        // Require a fresh, complete pass, preserving the pending start and
        // consent. Other codes do not change on a second pass. Return them
        // as they are.
        if !self.retried_inventory && issues.iter().all(|&e| e == FOLDER_UNAVAILABLE) {
            self.retried_inventory = true;
            // Keep the counts in case the next pass fails before it starts.
            self.last = self.inventory().or(self.last.take());
            self.warm = None;
            self.queued = true;
            return Ok(());
        }
        Err(first)
    }
    /// Enter the failed state. Keep the last inventory so the counts and
    /// unreadable paths stay visible after the observer is dropped.
    pub(super) fn fail(&mut self) {
        let last = self.inventory().or_else(|| self.last.take());
        *self = Self {
            failed: true,
            last,
            ..Default::default()
        };
    }
    /// The observer's inventory as a finished pass. Nothing scans or waits
    /// once the observer is dropped, so the kept copy must not say so.
    fn inventory(&self) -> Option<Value> {
        self.warm
            .as_ref()
            .and_then(Tracker::inventory)
            .map(finished)
    }
    /// The inventory kept from a failure, shown only in the failed state.
    /// A requeued pass keeps it too, but shows its own progress instead.
    pub(super) fn kept(&self) -> Option<Value> {
        self.last.clone().filter(|_| self.failed)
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
fn finished(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        m.insert("scanning".into(), false.into());
        m.insert("pending".into(), false.into());
    }
    v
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
        let mut t = Tracker::start_for_session(
            &self.root,
            &self.db,
            &[],
            &self.identity,
            |_| Ok(key),
            self.index
                .request
                .as_ref()
                .and_then(|r| r.options.as_ref())
                .map(RecordingOptions::file_options),
        )?;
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
            options: None,
            approval: None,
        });
        Ok(())
    }
    /// Rebuild a quiet baseline before changing policy. An observer with
    /// temporary consent cannot be reused by a later, unrelated request.
    pub(super) fn configure_request(
        &mut self,
        options: RecordingOptions,
        approval: Option<preferences::Approval>,
    ) -> Result<()> {
        if self
            .index
            .warm
            .as_ref()
            .is_some_and(|t| t.file_options() != Some(options.file_options()))
        {
            self.discard_observer();
        }
        let request = self.index.request.as_mut().ok_or("stale")?;
        request.options = Some(options);
        request.approval = approval;
        Ok(())
    }
    fn discard_observer(&mut self) {
        if let Some(mut warm) = self.index.warm.take() {
            warm.release_inventory();
        }
        self.index.queued = true;
    }
    pub(super) fn discard_request(&mut self) {
        self.index.request = None;
        if self
            .index
            .warm
            .as_ref()
            .is_some_and(|t| t.file_options().is_some())
        {
            self.discard_observer();
        }
    }
    pub(super) fn cancel_start(&mut self, token: Option<&str>) -> Result<()> {
        let r = self.index.request.as_ref().ok_or("stale")?;
        if Some(r.token.as_str()) != token {
            return Err("stale");
        }
        self.discard_request();
        Ok(())
    }
    fn prepare_step(&mut self) -> Result<()> {
        let selected = self
            .index
            .request
            .as_ref()
            .and_then(|r| r.options.as_ref())
            .map(RecordingOptions::file_options);
        if self.index.request.is_some()
            && self
                .index
                .warm
                .as_ref()
                .is_some_and(|t| t.file_options() != selected)
        {
            self.discard_observer();
        }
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
                    p.index.fail();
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
                p.index.fail();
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
                options: None,
                approval: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            index.inventory_result(&["locked", FOLDER_UNAVAILABLE]),
            Err("locked")
        );
        assert!(!index.queued);
        index.inventory_result(&[FOLDER_UNAVAILABLE]).unwrap();
        assert!(index.queued);
        assert!(!index.ready());
        assert_eq!(index.status().unwrap()["ticket"], "ticket");
        index.queued = false;
        assert_eq!(
            index.inventory_result(&[FOLDER_UNAVAILABLE]),
            Err(FOLDER_UNAVAILABLE)
        );
        assert!(!index.queued);
    }

    #[test]
    fn deterministic_file_codes_fail_without_requeue_and_keep_their_code() {
        for code in [
            "index",
            "unopenable",
            "network_folder",
            "unavailable",
            "locked",
            "outside_scope",
            "damaged",
        ] {
            let mut index = Preparation {
                request: Some(RequestStart {
                    token: "ticket".into(),
                    session: None,
                    apps: None,
                    options: None,
                    approval: None,
                }),
                ..Default::default()
            };
            assert_eq!(index.inventory_result(&[code]), Err(code), "{code}");
            assert!(!index.queued && !index.retried_inventory, "{code}");
            // A folder gap reported with it does not make it retryable.
            assert_eq!(
                index.inventory_result(&[code, FOLDER_UNAVAILABLE]),
                Err(code),
                "{code}"
            );
            assert!(!index.queued, "{code}");
        }
    }

    // An observer whose supported documents are all hard links, so none can
    // be opened, after its first pass finished.
    fn unopenable(tmp: &std::path::Path) -> Tracker {
        let root = tmp.join("book");
        std::fs::create_dir(&root).unwrap();
        for name in ["one.tscn", "two.tscn"] {
            let outside = tmp.join(name);
            std::fs::write(&outside, "[gd_scene format=3]\n").unwrap();
            std::fs::hard_link(&outside, root.join(name)).unwrap();
        }
        let scope = Scope::new(&root, &[]).unwrap();
        let mut t = Tracker::start_selected_using(
            &root,
            &tmp.join("record.sqlite"),
            &[],
            &scope.root_identity().unwrap(),
            |_| Ok([9; 32]),
        )
        .unwrap();
        t.prepare_recording().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while t.issues().is_empty() {
            assert!(std::time::Instant::now() < end, "{:?}", t.inventory());
            t.tick(Duration::from_millis(6)).unwrap();
        }
        t
    }

    #[test]
    fn failure_keeps_the_last_inventory_and_unreadable_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let mut index = Preparation {
            warm: Some(unopenable(tmp.path())),
            ..Default::default()
        };
        let issues = index.warm.as_ref().unwrap().issues();
        assert_eq!(index.inventory_result(&issues), Err("unopenable"));
        index.fail();
        assert!(index.warm.is_none());
        assert_eq!(index.status().unwrap()["state"], "failed");
        let last = index.kept().unwrap();
        assert_eq!(last["unreadable"], 2, "{last}");
        assert_eq!(
            last["unreadablePaths"],
            serde_json::json!(["one.tscn", "two.tscn"])
        );
        assert_eq!(last["counts"]["candidates"], 2);
        assert_eq!(
            (&last["scanning"], &last["pending"]),
            (&false.into(), &false.into())
        );
        // A second failure before a new observer keeps the same inventory.
        index.fail();
        assert_eq!(index.kept(), Some(last));
        // A new preparation starts without it.
        assert!(Preparation::queued().kept().is_none());
    }

    #[test]
    fn requeue_keeps_the_inventory_for_a_failure_before_the_next_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let mut index = Preparation {
            warm: Some(unopenable(tmp.path())),
            ..Default::default()
        };
        index.inventory_result(&[FOLDER_UNAVAILABLE]).unwrap();
        assert!(index.queued && index.warm.is_none());
        // While the pass is queued again, the old counts are not shown.
        assert!(index.kept().is_none());
        // The next pass fails before it opens an observer, for example in
        // check_folder. The failed state still has the counts.
        index.fail();
        let last = index.kept().unwrap();
        assert_eq!(last["unreadable"], 2, "{last}");
        assert_eq!(last["counts"]["candidates"], 2);
    }

    #[test]
    fn kept_inventory_never_claims_a_scan_in_progress() {
        let v = finished(serde_json::json!({
            "scanning": true,
            "pending": true,
            "counts": {"checked": 7},
        }));
        assert_eq!(
            v,
            serde_json::json!({"scanning": false, "pending": false, "counts": {"checked": 7}})
        );
    }

    // A paused registration whose folder check failed with `code`, as
    // prepare_round leaves it: the observer is dropped, the inventory of the
    // failed pass is kept and a paused marker exists. Root is `base/book`.
    fn failed_registration(base: &Path, mut index: Preparation, code: &'static str) -> Projects {
        let root = base.join("book");
        index.fail();
        assert!(index.warm.is_none() && index.kept().is_some());
        let mut p = crate::runtime::tests::example_project(
            base.join(format!("{}.sqlite", "ef".repeat(32))),
        );
        p.identity = Scope::new(&root, &[]).unwrap().root_identity().unwrap();
        p.canonical = root.canonicalize().unwrap();
        p.root = root;
        p.view.id = "ef".repeat(32);
        p.view.error = Some(code);
        p.index = index;
        File::create_new(p.db.with_extension("paused")).unwrap();
        Projects {
            items: vec![p],
            ..Default::default()
        }
    }

    // While the folder is still there, the recheck keeps the project with its
    // code and the inventory of the failed pass.
    fn assert_kept(projects: &Projects, code: &str) {
        assert_eq!(projects.items.len(), 1, "{code}");
        assert_eq!(projects.items[0].view.error, Some(code));
        assert!(projects.unavailable.is_empty(), "{code}");
        let (views, _) = projects.views();
        assert_eq!(views[0].error, Some(code));
        assert_eq!(
            views[0].index.as_ref().unwrap()["state"],
            "failed",
            "{code}"
        );
        let inventory = views[0].inventory.clone().unwrap();
        assert_eq!(inventory["scanning"], false, "{code}");
        assert_eq!(inventory["counts"]["candidates"], 2, "{code}: {inventory}");
    }

    // Once the folder is gone, the recheck withdraws the project and keeps it
    // paused so it can be reconnected.
    fn assert_withdrawn(projects: &Projects, base: &Path, code: &str) {
        assert!(projects.items.is_empty(), "{code}");
        assert!(projects.unavailable.contains(&"ef".repeat(32)), "{code}");
        let db = base.join(format!("{}.sqlite", "ef".repeat(32)));
        assert!(db.with_extension("paused").exists(), "{code}");
        assert!(!db.with_extension("tracking").exists(), "{code}");
    }

    #[test]
    fn lost_folder_codes_recheck_a_paused_project_and_keep_its_inventory() {
        // Each code comes from the inventory result as the folder check
        // reports it: a folder gap after its one retry, or a network folder.
        // The engine's network-folder hook exists only in its own tests, so
        // network_folder is given as the check's result here. The root stays
        // local, which is the case of a network folder found below it: the
        // root still verifies and the project is kept. A network root fails
        // verified_scope instead and is withdrawn on its first round, the
        // same path the moved folder takes below.
        for code in [FOLDER_UNAVAILABLE, hhh_core::scope::NETWORK] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let mut index = Preparation {
                warm: Some(unopenable(&base)),
                ..Default::default()
            };
            if code == FOLDER_UNAVAILABLE {
                index.inventory_result(&[code]).unwrap();
                assert!(index.queued, "the first folder gap is retried");
            }
            assert_eq!(index.inventory_result(&[code]), Err(code));
            let mut projects = failed_registration(&base, index, code);
            // The ordinary round rechecks the folder of a paused project
            // with this code. The folder is still there.
            projects.withdraw_lost(false);
            assert_kept(&projects, code);
            // The folder moves away. The next ordinary round notices it.
            std::fs::rename(base.join("book"), base.join("moved")).unwrap();
            projects.withdraw_lost(false);
            assert_withdrawn(&projects, &base, code);
        }
    }

    #[test]
    fn other_failure_codes_leave_a_paused_project_until_it_is_selected() {
        // A paused registration does not poll its old filesystem for codes
        // that a lost folder cannot explain.
        for code in ["unopenable", "index", "locked"] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let mut index = Preparation {
                warm: Some(unopenable(&base)),
                ..Default::default()
            };
            assert_eq!(index.inventory_result(&[code]), Err(code));
            let mut projects = failed_registration(&base, index, code);
            std::fs::rename(base.join("book"), base.join("moved")).unwrap();
            projects.withdraw_lost(false);
            assert_kept(&projects, code);
            projects.withdraw_lost(true);
            assert_withdrawn(&projects, &base, code);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unlistable_subfolder_fails_as_folder_unavailable_and_is_rechecked() {
        use std::os::unix::fs::PermissionsExt;
        // Restore access wherever the folder is so the temporary folder can
        // be removed.
        struct Reopen(PathBuf);
        impl Drop for Reopen {
            fn drop(&mut self) {
                for root in ["book", "moved"] {
                    let closed = self.0.join(root).join("chapters");
                    let _ =
                        std::fs::set_permissions(closed, std::fs::Permissions::from_mode(0o755));
                }
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("book");
        let closed = root.join("chapters");
        std::fs::create_dir_all(&closed).unwrap();
        let scene = "[gd_scene format=3]\n";
        std::fs::write(root.join("one.tscn"), scene).unwrap();
        std::fs::write(root.join("two.tscn"), scene).unwrap();
        std::fs::write(closed.join("three.tscn"), scene).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let _reopen = Reopen(base.clone());
        if std::fs::read_dir(&closed).is_ok() {
            // Permission bits do not apply to this user (for example root).
            return;
        }
        let scope = Scope::new(&root, &[]).unwrap();
        let open = || {
            let mut t = Tracker::start_selected_using(
                &root,
                &base.join("record.sqlite"),
                &[],
                &scope.root_identity().unwrap(),
                |_| Ok([9; 32]),
            )
            .unwrap();
            t.prepare_recording().unwrap();
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while t.issues().is_empty() {
                assert!(std::time::Instant::now() < end, "{:?}", t.inventory());
                t.tick(Duration::from_millis(6)).unwrap();
            }
            t
        };
        // The first pass is retried once, the second fails with the code.
        let mut index = Preparation {
            warm: Some(open()),
            ..Default::default()
        };
        let issues = index.warm.as_ref().unwrap().issues();
        assert_eq!(issues, [FOLDER_UNAVAILABLE]);
        index.inventory_result(&issues).unwrap();
        index.warm = Some(open());
        let issues = index.warm.as_ref().unwrap().issues();
        assert_eq!(index.inventory_result(&issues), Err(FOLDER_UNAVAILABLE));
        let mut projects = failed_registration(&base, index, FOLDER_UNAVAILABLE);
        assert_eq!(
            projects.views().0[0].inventory.as_ref().unwrap()["incomplete"],
            true
        );
        projects.withdraw_lost(false);
        assert_kept(&projects, FOLDER_UNAVAILABLE);
        std::fs::rename(&root, base.join("moved")).unwrap();
        projects.withdraw_lost(false);
        assert_withdrawn(&projects, &base, FOLDER_UNAVAILABLE);
    }
}
