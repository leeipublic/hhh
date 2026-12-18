use super::*;
#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum ChooseResult {
    Id(String),
    Conflict(FolderConflict),
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderConflict {
    pub(super) kind: &'static str,
    selected_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) split_token: Option<String>,
    pub(super) revision: Option<u64>,
    pub(super) projects: Vec<Summary>,
}
#[derive(Serialize)]
pub(super) struct Summary {
    pub(super) id: String,
    name: String,
}

impl Projects {
    // Older versions could register both roots independently. Recover only
    // authenticated histories, without changing either grant or assigning
    // ownership. New selections and rebinds still use the strict checks.
    pub(super) fn link_restored_history(&mut self, project: &mut Project) -> Result<()> {
        let mut peers = Vec::new();
        for (i, other) in self.items.iter().enumerate() {
            if other.identity == project.identity || other.view.id == project.view.id {
                return Err("nested_root");
            }
            if !overlap(&other.canonical, &project.canonical)
                || other.owns(project)
                || project.owns(other)
            {
                continue;
            }
            // Normalization collisions and ambiguous aliases are not ancestry.
            if project.startup.is_none()
                || other.startup.is_none()
                || project.canonical == other.canonical
                || !(project.canonical.starts_with(&other.canonical)
                    || other.canonical.starts_with(&project.canonical))
            {
                return Err("nested_root");
            }
            peers.push(i);
        }
        // Mutate only after every pair has passed validation.
        for i in peers {
            let peer = &mut self.items[i].view;
            project.view.recording_peers.push(peer.id.clone());
            peer.recording_peers.push(project.view.id.clone());
        }
        Ok(())
    }

    // Reservations count too. A queued start must not race a second start
    // before the first tracker has finished preparing its baseline.
    pub(super) fn check_recording_peers(&self, id: &str) -> Result<()> {
        if self.items.iter().any(|p| {
            (p.tracker.is_some()
                || p.view.tracking
                || p.index.request.is_some()
                || p.importing.batch.is_some())
                && p.view.recording_peers.iter().any(|peer| peer == id)
        }) {
            return Err("recording_overlap");
        }
        Ok(())
    }
}

pub(super) fn classify_overlap(
    candidate: &Project,
    items: &[Project],
) -> Result<Option<FolderConflict>> {
    let parts = root_parts(&candidate.canonical)?;
    let mut projects = Vec::new();
    let mut kind = "contains";
    for p in items {
        let other = root_parts(&p.canonical)?;
        if parts == other || candidate.identity == p.identity {
            return Err("root_changed");
        }
        if parts.starts_with(&other) {
            kind = "inside"
        } else if !other.starts_with(&parts) {
            continue;
        }
        projects.push(Summary {
            id: p.view.id.clone(),
            name: p.view.name.clone(),
        });
    }
    Ok((!projects.is_empty()).then(|| FolderConflict {
        kind,
        selected_name: candidate.view.name.clone(),
        split_token: None,
        revision: None,
        projects,
    }))
}
#[test]
fn overlap_directions() {
    let tmp = tempfile::tempdir().unwrap();
    let records = tempfile::tempdir().unwrap();
    let new = |path: &str| {
        let p = tmp.path().join(path);
        std::fs::create_dir_all(&p).unwrap();
        let folder = records.path().to_path_buf();
        Project::new_in(p, |root| hhh_core::watch::database_path_in(root, folder)).unwrap()
    };
    let parent = new("test");
    let items = [new("test/book"), new("test/other")];
    assert_eq!(
        classify_overlap(&parent, &items)
            .unwrap()
            .unwrap()
            .projects
            .len(),
        2
    );
    assert!(
        classify_overlap(&new("test/bookmark"), &items)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        classify_overlap(&new("test/book/empty"), &items)
            .unwrap()
            .unwrap()
            .kind,
        "inside"
    );
    assert!(classify_overlap(&new("test/book"), &items).is_err());
}
