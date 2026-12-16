//! Test-only reference extraction. All declarations and grants are synthetic.
#[path = "support/asset_refs.rs"]
mod asset_refs;
use asset_refs::{Index, reachable};

const HEADER: &str = "[gd_scene format=3]\n";
const ROOT: &str = "[node name=\"Root\" type=\"Node\"]\n";
fn scene(paths: &[&str]) -> String {
    let mut s = HEADER.to_owned();
    for (i, path) in paths.iter().enumerate() {
        s.push_str(&format!(
            "[ext_resource type=\"PackedScene\" path=\"{path}\" id=\"{i}\"]\n"
        ));
    }
    s + ROOT
}

#[test]
fn authorized_exact_declarations_only() {
    let mut index = Index::default();
    index.allow("parent.tscn", 1);
    index.allow("folder/a b.tscn", 2);
    index.allow("Collision.tscn", 3);
    index.allow("collision.tscn", 4);
    index.allow("café.tscn", 5);
    index.allow("cafe\u{301}.tscn", 6);
    let text = scene(&[
        "res://folder/a b.tscn",
        "res://Collision.tscn",
        "res://café.tscn",
        "res://missing.tscn",
        "res://../escape.tscn",
        "/root/private.tscn",
        "https://example.invalid/doc.tscn",
        "res://C:/item.tscn",
        "res://folder/%2e%2e/file",
        "res://folder//file",
        "res://link/outside.tscn",
        "user://file.tscn",
    ]);
    let references = index.resolve(1, 7, &text).unwrap();
    assert_eq!(references.targets(&index), Some(&[2][..]));
    assert_eq!(references.unresolved, 11);
    assert_eq!(references.source_version, 7);
    index.revoke(2);
    assert!(references.targets(&index).is_none());
    assert_eq!(index.resolve(1, 7, &text).unwrap().unresolved, 12);
    index.revoke(1);
    assert!(index.resolve(1, 7, &text).is_none());
}

#[test]
fn comments_strings_and_damaged_declarations_do_not_forge_links() {
    let mut index = Index::default();
    index.allow("a.tscn", 1);
    let fake = "[ext_resource type=\"PackedScene\" path=\"res://a.tscn\" id=\"x\"]";
    let text = format!("{HEADER}; {fake}\n{ROOT}label = \"first\n{fake}\nlast\"\n");
    assert!(
        index
            .resolve(1, 1, &text)
            .unwrap()
            .targets(&index)
            .unwrap()
            .is_empty()
    );
    for body in [
        HEADER.to_string(),
        format!("{HEADER}{fake}\n{fake}\n{ROOT}"),
        format!("{HEADER}[ext_resource path=\"res://a.tscn\n{ROOT}"),
    ] {
        assert!(index.resolve(1, 1, &body).is_none());
    }
}

#[test]
fn cyclic_declarations_end_and_overflow_is_partial() {
    let mut index = Index::default();
    index.allow("a.tscn", 1);
    index.allow("b.tscn", 2);
    let a = index.resolve(1, 1, &scene(&["res://b.tscn"])).unwrap();
    let b = index.resolve(2, 2, &scene(&["res://a.tscn"])).unwrap();
    assert_eq!(reachable(&index, 1, &[a, b]), Some(1));
    let large = index.resolve(1, 3, &scene(&["res://b.tscn"; 257])).unwrap();
    assert!(large.partial);
    assert_eq!(large.targets(&index), Some(&[2][..]));
}

#[test]
fn a_child_version_neither_rewrites_parent_nor_grants_another_project_access() {
    let mut project = Index::default();
    project.allow("parent.tscn", 1);
    project.allow("child.tscn", 2);
    let parent = project
        .resolve(1, 3, &scene(&["res://child.tscn"]))
        .unwrap();
    for child_version in [4, 5] {
        let child = project.resolve(2, child_version, &scene(&[])).unwrap();
        assert_eq!(child.source_version, child_version);
        assert_eq!(parent.source_version, 3);
        assert_eq!(parent.targets(&project), Some(&[2][..]));
    }
    let mut other = Index::default();
    other.allow("parent.tscn", 1);
    other.allow("child.tscn", 2);
    assert!(parent.targets(&other).is_none());
}
