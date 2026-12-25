use hhh_core::{reader::details::inspect, scope::Scope};
use serde_json::Value;
use std::{fs, path::Path};
#[path = "support/optional_samples.rs"]
mod samples;
use samples::*;
fn pair(ext: &str, old: &[u8], new: &[u8]) -> Result<Value, &'static str> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (a, b) = (format!("old.{ext}"), format!("next.{ext}"));
    fs::write(root.join(&a), old).unwrap();
    fs::write(root.join(&b), new).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    assert!(hhh_core::registry::format(Path::new(&a)).is_none());
    let result = inspect(&scope, Path::new(&b), Some(Path::new(&a)))?;
    assert!(result["experimental"] == true);
    assert!(!result.to_string().contains("PRIVATE"));
    Ok(result)
}

#[test]
fn page_order_comes_from_the_tree() {
    let a = cmc(&[2, 3, 4]);
    let b = cmc(&[4, 2, 3]);
    let report = pair("cmc", &a, &b).unwrap();
    assert_eq!(report["metrics"]["page_links"], 3);
    assert_eq!(report["changes"]["page_moves"], 1);
    assert_eq!(report["changes"]["page_links"], 0);
    let mut other = b.clone();
    for i in 0..other.len() - 7 {
        if &other[i..i + 7] == b"PRIVATE" {
            other[i] = b'X';
        }
    }
    assert!(
        pair("cmc", &a, &other).unwrap()["changes"]
            .get("page_moves")
            .is_none()
    );
    assert!(pair("cmc", &a, &cmc(&[2, 3, 2])).is_err());
    assert!(pair("cmc", &a, &a[..100]).is_err());
}

#[test]
fn links_are_not_independent_cels() {
    let a = ase(6, false);
    let b = ase(8, false);
    for ext in ["ase", "aseprite"] {
        let r = pair(ext, &a, &b).unwrap();
        assert_eq!(r["changes"]["frames"], 2);
        assert_eq!(r["changes"]["image_cels"], 1);
        assert_eq!(r["changes"]["linked_cels"], 1);
        assert_eq!(r["metrics"]["playback_ms"], 800);
        assert!(pair(ext, &a, &ase(6, true)).is_err());
        assert!(pair(ext, &a, &b[..b.len() - 1]).is_err());
        assert!(pair(ext, &a, b"ASEF").is_err());
    }
}

#[test]
fn hidden_pixels_do_not_change_the_merged_image() {
    let a = ora(2, "data/layer.png");
    let b = ora(3, "data/layer.png");
    let r = pair("ora", &a, &b).unwrap();
    assert_eq!(r["changes"]["hidden_images_changed"], 1);
    assert_eq!(r["changes"]["composite_changed"], 0);
    assert!(pair("ora", &a, &ora(3, "../layer.png")).is_err());
}

#[test]
fn groups_move_once_and_zoom_is_ignored() {
    let a = sketch(0, 1);
    assert_eq!(
        pair("sketch", &a, &sketch(0, 2)).unwrap()["changes"]["objects_moved"],
        0
    );
    assert_eq!(
        pair("sketch", &a, &sketch(5, 1)).unwrap()["changes"]["objects_moved"],
        1
    );
    assert!(pair("sketch", &a, &a[..60]).is_err());
    assert_eq!(
        pair("sketch", &a, &sketch_version(5, 1, 137)).unwrap()["changes"]["objects_moved"],
        1
    );
    assert!(pair("sketch", &a, &sketch_version(5, 1, 138)).is_err());
}

#[test]
fn binary_hwp_requires_an_ordinary_body() {
    let a = hwp("가", 0);
    let b = hwp("가나", 1);
    assert_eq!(pair("hwp", &a, &b).unwrap()["changes"]["characters"], 1);
    for flags in [2, 4, 8, 16] {
        assert!(pair("hwp", &a, &hwp("PRIVATE", flags)).is_err());
    }
    assert!(pair("hwp", &a, b"HWP Document File").is_err());
}

#[test]
fn static_godot_sources_do_not_resolve_paths() {
    let a = b"extends Node\nfunc PRIVATE():\n    return 1\n";
    let b = b"extends Node\nfunc PRIVATE():\n    return 2\nfunc second():\n    pass\n";
    let d = pair("gd", a, b).unwrap();
    assert_eq!(d["changes"]["function_bodies_changed"], 1);
    assert_eq!(d["changes"]["functions"], 1);
    assert!(pair("gd", a, b"func x():\n pass\nfunc x():\n pass").is_err());
    let a = r#"[gd_resource type="Resource" format=3]
[ext_resource type="Texture2D" path="res://PRIVATE.png" id="1"]
[resource]
width = 3
"#;
    let d = pair(
        "tres",
        a.as_bytes(),
        a.replace("width = 3", "width = 4").as_bytes(),
    )
    .unwrap();
    assert_eq!(d["changes"]["properties_changed"], 1);
    assert_eq!(d["metrics"]["resources"], 1);
}

#[test]
fn multiline_gd_declarations_and_bodies_are_compared_separately() {
    let a = r#"extends Node
static func PRIVATE(
        v: Vector2 = Vector2(1, 2), # not a close )
        label = "x#)",
) -> int:
    return max(
        2,
        3
)
"#;
    let changes =
        |next: &str| pair("gd", a.as_bytes(), next.as_bytes()).unwrap()["changes"].clone();
    let signature = changes(&a.replace("1, 2", "1, 3"));
    assert_eq!(signature["function_signatures_changed"], 1);
    assert_eq!(signature["function_bodies_changed"], 0);
    let body = changes(&a.replace("        3", "        4"));
    assert_eq!(body["function_signatures_changed"], 0);
    assert_eq!(body["function_bodies_changed"], 1);
    assert_eq!(
        changes(&a.replace("not a close", "comment"))["function_signatures_changed"],
        0
    );
    assert_eq!(
        changes(&a.replace("x#)", "x#]"))["function_signatures_changed"],
        1
    );
    for broken in [
        a.replace("1, 2)", "1, 2]"),
        a.replace("x#)\"", "x#)"),
        a.trim_end_matches(['\n', ')']).to_string(),
        a.replace("1, 2", &"(".repeat(130)),
    ] {
        assert!(pair("gd", a.as_bytes(), broken.as_bytes()).is_err());
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn automatic_formats_follow_individual_consent_and_survive_restart() {
    samples::automatic();
}
#[test]
fn local_direct_edits() {
    let a = ase(1, false);
    let mut b = a.clone();
    *b.last_mut().unwrap() = 0;
    for ext in ["ase", "aseprite"] {
        assert_eq!(
            pair(ext, &a, &b).unwrap()["changes"]["cel_pixels_changed"],
            1
        );
    }
    let a = b"extends Node\n@export var speed: int = 1\n";
    let b = b"extends Node\n@export var speed: int = 2\n";
    assert_eq!(
        pair("gd", a, b).unwrap()["changes"]["properties_changed"],
        1
    );
    let a = b"[gd_resource type=\"Resource\" format=2]\n[resource]\nx = 1";
    let b = b"[gd_resource type=\"Resource\" format=2]\n[resource]\nx = 2";
    assert_eq!(
        pair("tres", a, b).unwrap()["changes"]["properties_changed"],
        1
    );
}
