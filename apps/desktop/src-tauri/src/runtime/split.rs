use super::*;
use hhh_core::store::delegation::Delegation;
use std::time::Instant;
pub(super) struct Offer {
    token: String,
    issued: Instant,
    plan: Plan,
}
#[derive(Clone)]
pub(crate) struct Plan {
    parent: String,
    root: PathBuf,
    child: Delegation,
}
impl Plan {
    pub(crate) fn probe(&self) -> Result<()> {
        self.probe_in(&std::env::temp_dir())
    }
    fn probe_in(&self, base: &Path) -> Result<()> {
        let dir = tempfile::tempdir_in(base).map_err(|_| "storage")?;
        let key = getrandom::u64().map_err(|_| "key_unavailable")?;
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(|_| "key_unavailable")?;
        let mut t = Tracker::start_selected_using(
            &self.root,
            &probe_database(dir.path(), key)?,
            &[],
            &self.child.identity,
            |_| Ok(secret),
        )?;
        t.prepare_recording()?;
        let start = Instant::now();
        while !t.prepared() {
            t.tick(Duration::from_millis(8))?;
            // Report the cause instead of a generic index failure. Documents
            // that cannot be opened are counted, not issues, so a folder with
            // only some of them missing can still be split.
            if let Some(&first) = t.issues().first() {
                return Err(first);
            }
            if start.elapsed() > Duration::from_secs(900) {
                return Err("index");
            }
            thread::sleep(Duration::from_millis(4));
        }
        t.release_inventory();
        Ok(())
    }
}
// A GUI app on macOS gets a temporary folder under /var -> /private/var.
// Use the resolved folder so no link appears in the database path.
fn probe_database(dir: &Path, key: u64) -> Result<PathBuf> {
    let dir = dir.canonicalize().map_err(|_| "storage")?;
    Ok(dir.join(format!("probe-{key}.sqlite")))
}
impl Project {
    pub(super) fn check_children(&self) -> Result<()> {
        for d in &self.children {
            if Scope::new(&self.root.join(&d.relative), &[]).and_then(|s| s.root_identity())
                != Ok(d.identity.clone())
            {
                return Err("root_changed");
            }
        }
        Ok(())
    }
    pub(super) fn owns(&self, other: &Project) -> bool {
        self.children.iter().any(|d| {
            d.child_id == other.view.id
                && d.identity == other.identity
                && self
                    .exclusions
                    .as_ref()
                    .is_some_and(|e| e.contains(&d.relative))
                && root_parts(&self.canonical.join(&d.relative))
                    .is_ok_and(|parts| root_parts(&other.canonical) == Ok(parts))
        })
    }
    fn idle_for_split(&self) -> bool {
        self.tracker.is_none()
            && !self.view.tracking
            && self.importing.batch.is_none()
            && self.index.request.is_none()
            && self.exclusions.is_some()
            && self.view.error.is_none()
    }
    fn grant_store(&self) -> Result<Store> {
        self.check_folder()?;
        let key = existing_project_key(&self.db)?;
        matching_grant(&self.db, key, &self.verified_scope()?)?;
        Store::open(&self.db, &self.root, key)
    }
}
impl Projects {
    pub(crate) fn retire_child(
        &mut self,
        id: String,
        revision: u64,
        reinclude: bool,
    ) -> Result<()> {
        self.retire_using(id, revision, reinclude, existing_project_key)
    }
    fn retire_using(
        &mut self,
        id: String,
        revision: u64,
        reinclude: bool,
        key_for: impl Fn(&Path) -> Result<[u8; 32]>,
    ) -> Result<()> {
        let ci = self
            .items
            .iter()
            .position(|p| p.view.id == id)
            .ok_or("stale")?;
        let child = &self.items[ci];
        if child.view.scope_revision != revision || !child.children.is_empty() {
            return Err("stale");
        }
        let pi = self
            .items
            .iter()
            .position(|p| p.owns(child))
            .ok_or("stale")?;
        let parent = &self.items[pi];
        for p in [parent, child] {
            if !p.idle_for_split()
                || self.journal.active.contains_key(&p.view.id)
                || self.splitting.as_ref() == Some(&p.view.id)
            {
                return Err("busy");
            }
            matching_grant(&p.db, key_for(&p.db)?, &p.verified_scope()?)?;
            if !marker_valid(&p.db.with_extension("paused"))?
                || marker_valid(&p.db.with_extension("tracking"))?
            {
                return Err("stale");
            }
        }
        let d = parent
            .children
            .iter()
            .find(|d| d.child_id == id)
            .ok_or("stale")?
            .clone();
        let mut store = Store::open(&parent.db, &parent.root, key_for(&parent.db)?)?;
        let marker = child.db.with_extension("paused");
        let retired = child
            .db
            .with_extension(format!("{}.retired", uuid::Uuid::new_v4()));
        for i in [ci, pi] {
            let project = &mut self.items[i];
            if let Some(t) = project.index.warm.as_mut() {
                t.release_inventory()
            }
            project.index = Preparation::queued();
        }
        // A crash before retiring the grant restores the paused child from the parent.
        // A crash after it leaves no child registration marker.
        std::fs::rename(&marker, &retired).map_err(|_| "storage")?;
        if let Err(e) = store.retire_split(&d, reinclude) {
            let _ = File::create_new(&marker);
            return Err(e);
        }
        self.items[ci].invalidate_scope();
        let parent = &mut self.items[pi];
        parent.invalidate_scope();
        parent.children = store.delegations()?;
        parent.exclusions = Some(store.exclusions()?);
        self.items.remove(ci);
        Ok(())
    }
    pub(super) fn offer_split(
        &mut self,
        project: &Project,
        conflict: &mut overlap::FolderConflict,
    ) -> Result<()> {
        if conflict.kind != "inside" || conflict.projects.len() != 1 || self.splitting.is_some() {
            return Ok(());
        }
        let id = &conflict.projects[0].id;
        let parent = self
            .items
            .iter()
            .find(|p| &p.view.id == id)
            .ok_or("stale")?;
        if !parent.idle_for_split() || self.journal.active.contains_key(id) {
            return Ok(());
        }
        let relative: PathBuf = project
            .canonical
            .components()
            .skip(parent.canonical.components().count())
            .collect();
        if relative.as_os_str().is_empty() {
            return Err("scope");
        }
        let child_parts = root_parts(&project.canonical)?;
        for p in parent.exclusions.as_deref().ok_or("scope")? {
            let parts = root_parts(&parent.canonical.join(p))?;
            if child_parts.starts_with(&parts) || parts.starts_with(&child_parts) {
                return Ok(());
            }
        }
        let token = uuid::Uuid::new_v4().to_string();
        let revision = parent.view.scope_revision;
        self.offer = Some(Offer {
            token: token.clone(),
            issued: Instant::now(),
            plan: Plan {
                parent: id.clone(),
                root: project.root.clone(),
                child: Delegation {
                    child_id: project.view.id.clone(),
                    relative,
                    identity: project.identity.clone(),
                    revision,
                },
            },
        });
        conflict.split_token = Some(token);
        conflict.revision = Some(revision);
        Ok(())
    }
    pub(crate) fn cancel_split(&mut self, token: String) -> Result<()> {
        if self.offer.as_ref().is_some_and(|o| o.token == token) {
            self.offer = None
        }
        Ok(())
    }
    fn validate_split(&self, plan: &Plan) -> Result<(usize, Project)> {
        let i = self
            .items
            .iter()
            .position(|p| p.view.id == plan.parent)
            .ok_or("stale")?;
        let parent = &self.items[i];
        if !parent.idle_for_split()
            || self.journal.active.contains_key(&plan.parent)
            || parent.view.scope_revision != plan.child.revision
        {
            return Err("busy");
        }
        parent.check_folder()?;
        let p = Project::new(plan.root.clone())?;
        if p.identity != plan.child.identity
            || p.view.id != plan.child.child_id
            || root_parts(&p.canonical)?
                != root_parts(&parent.canonical.join(&plan.child.relative))?
        {
            return Err("root_changed");
        }
        if self.items.iter().enumerate().any(|(j, item)| {
            j != i && (item.identity == p.identity || overlap(&item.canonical, &p.canonical))
        }) {
            return Err("nested_root");
        }
        self.check_unavailable(&p, existing_project_key)?;
        if marker_valid(&p.db.with_extension("tracking"))?
            || marker_valid(&p.db.with_extension("paused"))?
        {
            return Err("busy");
        }
        Ok((i, p))
    }
    pub(crate) fn prepare_split(&mut self, token: String, revision: u64) -> Result<Plan> {
        let offer = self.offer.take().ok_or("stale")?;
        if self.splitting.is_some()
            || offer.token != token
            || offer.plan.child.revision != revision
            || offer.issued.elapsed() > Duration::from_secs(120)
        {
            return Err("stale");
        }
        let plan = offer.plan;
        let (i, _) = self.validate_split(&plan)?;
        self.items[i].grant_store()?.prepare_split(&plan.child)?;
        self.splitting = Some(plan.parent.clone());
        Ok(plan)
    }
    pub(crate) fn finish_split(&mut self, plan: Plan, probe: Result<()>) -> Result<String> {
        if self.splitting.take().as_ref() != Some(&plan.parent) {
            return Err("stale");
        }
        let parent = self
            .items
            .iter()
            .find(|p| p.view.id == plan.parent)
            .ok_or("stale")?;
        let mut store = parent.grant_store()?;
        let (i, mut child) = probe
            .and_then(|_| self.validate_split(&plan))
            .inspect_err(|_| {
                let _ = store.abort_split(&plan.child);
            })?;
        let key = if child.db.try_exists().map_err(|_| "storage")? {
            existing_project_key(&child.db)?
        } else {
            project_key(&child.db)?
        };
        let mut child_store = Store::open(&child.db, &child.root, key)?;
        child_store.bind_scope(child.identity.clone(), &[])?;
        child.load_history(&child_store, true)?;
        child.verified_scope()?;
        drop(child_store);
        let parent = &mut self.items[i];
        if let Some(t) = &mut parent.index.warm {
            t.release_inventory()
        }
        parent.index = Preparation::queued();
        store.confirm_split(&plan.child)?;
        parent.invalidate_scope();
        parent.children = store.delegations()?;
        parent.exclusions = Some(store.exclusions()?);
        let id = child.view.id.clone();
        child.register(key).inspect_err(|_| {
            self.unavailable.insert(id.clone());
        })?;
        child.view.scope_revision += 1;
        self.items.push(child);
        Ok(id)
    }
    // Confirmed parent grants are the recovery log. Never infer authorization
    // from a leftover database, basename or marker alone.
    pub(super) fn recover_children(
        &mut self,
        directory: &Path,
        key_for: &impl Fn(&Path) -> Result<[u8; 32]>,
        select: &impl Fn(PathBuf) -> Result<Project>,
    ) {
        let missing: Vec<_> = self
            .items
            .iter()
            .flat_map(|p| p.children.clone())
            .filter(|d| !self.items.iter().any(|p| p.view.id == d.child_id))
            .collect();
        for d in missing {
            let result = (|| {
                if d.child_id.len() != 64 || !d.child_id.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return Err("scope");
                }
                let db = directory.join(format!("{}.sqlite", d.child_id));
                if !db.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    return Err("storage");
                }
                let key = key_for(&db)?;
                let mut child = select(database_root(&db, key)?)?;
                if child.db != db
                    || child.identity != d.identity
                    || !self.items.iter().any(|p| p.owns(&child))
                {
                    return Err("scope");
                }
                self.check(&child)?;
                matching_grant(&db, key, &child.verified_scope()?)?;
                child.register(key)?;
                self.items.push(child);
                Ok(())
            })();
            if result.is_err() {
                self.unavailable.insert(d.child_id);
            }
        }
    }
}
#[test]
fn probe_reports_the_cause_and_allows_partly_unreadable_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("book");
    std::fs::create_dir(&root).unwrap();
    let scene = "[gd_scene format=3]\n";
    std::fs::write(tmp.path().join("outside.tscn"), scene).unwrap();
    std::fs::hard_link(tmp.path().join("outside.tscn"), root.join("linked.tscn")).unwrap();
    let plan = Plan {
        parent: "parent".into(),
        root: root.clone(),
        child: Delegation {
            child_id: "child".into(),
            relative: "book".into(),
            identity: Scope::new(&root, &[]).unwrap().root_identity().unwrap(),
            revision: 0,
        },
    };
    // No document can be opened. The cause is reported, not "index".
    assert_eq!(plan.probe(), Err("unopenable"));
    // One readable document is enough. The linked one is only counted.
    std::fs::write(root.join("own.tscn"), scene).unwrap();
    assert_eq!(plan.probe(), Ok(()));
}
// A GUI app on macOS gets a temporary folder under /var -> /private/var.
#[cfg(unix)]
#[test]
fn probe_works_in_a_linked_temporary_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let linked = tmp.path().join("linked");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let root = tmp.path().join("book");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("own.tscn"), "[gd_scene format=3]\n").unwrap();
    let plan = Plan {
        parent: "parent".into(),
        root: root.clone(),
        child: Delegation {
            child_id: "child".into(),
            relative: "book".into(),
            identity: Scope::new(&root, &[]).unwrap().root_identity().unwrap(),
            revision: 0,
        },
    };
    assert_eq!(plan.probe_in(&linked), Ok(()));
    // The probe leaves nothing behind.
    assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
    // The database path itself holds no link, whatever the engine accepts.
    assert_eq!(
        probe_database(&linked, 7).unwrap(),
        real.canonicalize().unwrap().join("probe-7.sqlite")
    );
}
#[test]
fn split_restart_at_each_boundary() {
    for stage in 0..4 {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let root = dir.join("main");
        let sub = root.join("book");
        std::fs::create_dir_all(&sub).unwrap();
        let key = [17; 32];
        let records = tempfile::tempdir().unwrap();
        let select = |path: PathBuf| {
            let folder = records.path().to_path_buf();
            let mut p =
                Project::new_in(path, |root| hhh_core::watch::database_path_in(root, folder))?;
            p.db = dir.join(format!("{}.sqlite", p.view.id));
            Ok(p)
        };
        let mut parent = select(root).unwrap();
        parent.register(key).unwrap();
        let mut child = select(sub).unwrap();
        let d = Delegation {
            child_id: child.view.id.clone(),
            identity: child.identity.clone(),
            relative: "book".into(),
            revision: 0,
        };
        let mut s = Store::open(&parent.db, &parent.root, key).unwrap();
        s.prepare_split(&d).unwrap();
        if stage >= 1 {
            Store::open(&child.db, &child.root, key)
                .unwrap()
                .bind_scope(child.identity.clone(), &[])
                .unwrap();
        }
        if stage >= 2 {
            s.confirm_split(&d).unwrap();
        }
        if stage >= 3 {
            child.register(key).unwrap();
        }
        drop(s);
        for restart in 0..2 {
            let mut projects = Projects::default();
            projects.restore_with(dir, |_| Ok(key), select);
            assert_eq!(
                projects.items.len(),
                if stage >= 2 { 2 } else { 1 },
                "stage {stage}"
            );
            assert!(projects.unavailable.is_empty());
            assert!(projects.items.iter().all(|p| p.tracker.is_none()));
            if restart == 1 && stage >= 2 {
                let moved = dir.join("main/other");
                std::fs::rename(&child.root, &moved).unwrap();
                assert!(
                    projects
                        .items
                        .iter()
                        .find(|p| p.view.id == parent.view.id)
                        .unwrap()
                        .verified_scope()
                        .is_err()
                );
                std::fs::rename(moved, &child.root).unwrap();
                projects
                    .retire_using(d.child_id.clone(), 0, stage == 3, |_| Ok(key))
                    .unwrap();
                let mut restored = Projects::default();
                restored.restore_with(dir, |_| Ok(key), select);
                assert_eq!(restored.items.len(), 1);
                assert_eq!(
                    restored.items[0].exclusions.as_ref().unwrap().is_empty(),
                    stage == 3
                );
            }
        }
    }
}
