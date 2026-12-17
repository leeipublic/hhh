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
    let new = |path: &str| {
        let p = tmp.path().join(path);
        std::fs::create_dir_all(&p).unwrap();
        Project::new(p).unwrap()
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
