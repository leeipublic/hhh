use hhh_core::tscn;
use std::{
    fs::File,
    io::{Seek, SeekFrom, Write},
    sync::atomic::{AtomicU32, Ordering},
};

fn parse(scene: &[u8]) -> Result<u32, &'static str> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "hhh-tscn-test-{}-{}.tscn",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.write_all(scene).unwrap();
    file.seek(SeekFrom::Start(3)).unwrap();
    let result = tscn::read_tscn(&file);
    let pos = file.stream_position().unwrap();
    drop(file);
    std::fs::remove_file(path).unwrap();
    assert_eq!(pos, 3);
    result
}

#[test]
fn s58_direct_nodes_with_multiline_values_and_groups() {
    let before = r#"[gd_scene load_steps=2 format=3 uid="uid://abc"]
[ext_resource type="PackedScene" path="res://not_present.tscn" id="1_x"]
; [node name="not" type="Node"]
[node name="Scene" type="Node2D" unique_id=7]
description = "This is a quoted scene
[node name=\"fake\" type=\"Label\"]
end"
items = [
    {"n": "[node type=\"Label\"]", "q": "a;]"}
]
[node name="Old" parent="." index="2"]
position = Vector2(1, 2)
[node name="Child" parent="." instance=ExtResource("1_x")]
[node name="Deferred" parent="." instance_placeholder="res://other.tscn"]
[node name="ChildOverride" parent="Child" groups=["type=Resource", "instance=bad"]]
script = ExtResource("1_x")
[connection from="Child" to="." signal="ready" method="_ready"]
"#;
    assert_eq!(parse(before.as_bytes()), Ok(3));
    let after = before.replace(
        "[connection",
        r#"[node name="New" groups=[
    "Group","; x ]"
  ] type = "Node"
    parent="." node_paths=PackedStringArray("x","y")] ; [node type="Fake"]
[connection"#,
    );
    assert_eq!(parse(after.as_bytes()), Ok(4));
}
#[test]
fn old_style_numeric_instance_and_bom() {
    let scene = "\u{feff}[gd_scene format=2]\r\n[ext_resource path=\"missing.tscn\" type=\"PackedScene\" id=1]\r\n[node name=\"Root\" instance=ExtResource( 1 )]\r\n[node name=\"Label\" parent=\".\" index=\"0\"]";
    assert_eq!(parse(scene.as_bytes()), Ok(1));
}

#[test]
fn no_partial_or_invented_counts() {
    for s in [
        "",
        "[gd_scene format=3]",
        "[gd_scene]\n[node name=\"X\" type=\"Node\"]\nx=\"unfinished",
        "[gd_scene]\n[node name=\"A\" type=\"Node\"]\n[node type=\"Label\"",
        "[gd_scene]\n[node name=\"A\" instance_placeholder=\"res://a.tscn\"]",
        "[gd_scene]\n[node name=\"A\" type=\"Node\"]\n[node name=\"X\" parent=\".\" type=\"Node\" type=\"Node2D\"]",
        "[gd_scene]\n[node name=\"Root\" type=\"Node\"]\npoint = [1,2",
        "[gd_scene]\n[node name=\"Root\" type=\"Node\"]\n[node name=\"b\" parent=\".\" instance=not_a_scene]",
    ] {
        assert!(parse(s.as_bytes()).is_err(), "{s}");
    }
    assert_eq!(
        parse(b"[gd_scene format=99]\n[node name=\"R\" type=\"Node\"]"),
        Err("unsupported")
    );
    assert_eq!(
        parse(b"[gd_scene]\n[node name=\"\xff\" type=\"Node\"]"),
        Err("damaged")
    );
}
#[test]
fn limits_nested_variants_without_recursion() {
    let scene = format!(
        "[gd_scene]\n[node name=\"Root\" type=\"Node\"]\nx = {}{}",
        "[".repeat(1024),
        "]".repeat(1024)
    );
    assert_eq!(parse(scene.as_bytes()), Err("limited"));
}

#[test]
fn section_limit_and_no_spurious_zero() {
    assert_eq!(parse(b"[gd_scene format=3]\na\n"), Err("damaged"));
    let mut scene = String::from("[gd_scene format=3]\n[node name=\"Root\" type=\"Node\"]\n");
    for index in 0..9998 {
        scene.push_str(&format!(
            "[node name=\"Item{index}\" type=\"Label\" parent=\".\"]\n"
        ));
    }
    assert_eq!(parse(scene.as_bytes()), Ok(9999));
    scene.push_str("[node name=\"Over\" type=\"Label\" parent=\".\"]\n");
    assert_eq!(parse(scene.as_bytes()), Err("limited"));
}

#[test]
fn typed_resources_and_override_properties_do_not_add_nodes() {
    let scene = r#"[gd_scene format=3]
[ext_resource type="PackedScene" path="res://does-not-exist.tscn" id="a"]
[sub_resource type="Curve2D" id="q"]
_data = {
    "points": PackedVector2Array(0, 0, 2, 3)
}
[node name="Story" instance=ExtResource("a")]
script = ExtResource("a")
[node name="Child" parent="." index="0"]
scene_hint = Array[String](["[node name='literal' type='Fake']", "x"])
type = "Node"
instance = ExtResource("a")
instance_placeholder = "res://inside-property.tscn"
[node name="V" parent="." type="Node" node_paths=PackedStringArray("a", "b")]
label = &"name"
[editable path="Child"]
"#;
    assert_eq!(parse(scene.as_bytes()), Ok(2));
}

#[path = "support/declared_blocks.rs"]
mod declared_blocks;

#[test]
fn declared_types_and_tracks_are_not_names_or_external_contents() {
    use declared_blocks::{scan_project, scan_scene};
    let scene = r#"[gd_scene format=3]
[ext_resource type="PackedScene" path="res://external.tscn" id="a"]
[node name="Root" type="Node2D"]
text = "[node name=\"Fake\" type=\"Label\"]"
; [node name="Fake" type="Label"]
[node name="Nested" parent="." instance=ExtResource("a")]
"#;
    let a = scan_scene(scene.as_bytes()).unwrap();
    assert_eq!(a.total(), 1);
    let added = format!("{scene}[node name=\"Child\" parent=\".\" type=\"Label\"]\n");
    let b = scan_scene(added.as_bytes()).unwrap();
    assert_eq!(b.total() - a.total(), 1);
    assert_eq!(b.labels, 1);
    assert_eq!(
        scan_scene(added.replace("Child", "Other").as_bytes()).unwrap(),
        b
    );
    let project =
        "<REAPER_PROJECT 0.1\n <TRACK\n NAME \"<TRACK\"\n <FXCHAIN\n <TRACK\n >\n >\n >\n>\n";
    let a = scan_project(project.as_bytes()).unwrap();
    assert_eq!(a.tracks, 1);
    let added = format!(
        "{} <TRACK\n NAME \"Second\"\n >\n>",
        project.strip_suffix(">\n").unwrap()
    );
    let b = scan_project(added.as_bytes()).unwrap();
    assert_eq!(b.tracks - a.tracks, 1);
    assert_eq!(
        scan_project(added.replace("Second", "Other").as_bytes()).unwrap(),
        b
    );
}

#[test]
fn unsupported_or_incomplete_declarations_do_not_yield_zero() {
    use declared_blocks::{scan_project, scan_scene};
    for data in [
        "[gd_scene format=3]",
        "[gd_scene format=3]\n[node name=\"a\" type=\"Unknown\"]",
        "[gd_scene format=3]\n[node name=\"a\" type=\"Node\"",
        "[gd_scene format=3]\n[node name=\"a\" type=\"Node\"]\nx = \"unclosed",
    ] {
        assert!(scan_scene(data.as_bytes()).is_err());
    }
    for data in [
        "<REAPER_PROJECT",
        "<REAPER_PROJECT 0.1\n<TRACK\n>",
        "<REAPER_PROJECT 0.1\n>\n>",
        "<REAPER_PROJECT 0.1\nNAME \"broken\n>",
    ] {
        assert!(scan_project(data.as_bytes()).is_err());
    }
    let deep = format!("<REAPER_PROJECT 0.1\n{}", "<FXCHAIN\n".repeat(128));
    assert_eq!(scan_project(deep.as_bytes()), Err("limited"));
    assert_eq!(scan_scene("x".repeat(65537).as_bytes()), Err("limited"));
}

#[test]
#[ignore = "requires the independent HHH_QA_GODOT_SCENES fixture directory"]
fn scene_declarations_match_the_independent_godot_series() {
    use declared_blocks::scan_scene;
    let dir = std::env::var_os("HHH_QA_GODOT_SCENES").unwrap();
    for i in 0..3 {
        for n in 0..3 {
            let file =
                std::fs::File::open(std::path::Path::new(&dir).join(format!("g{i}{n}.tscn")))
                    .unwrap();
            assert_eq!(
                scan_scene(std::io::BufReader::new(file)).unwrap().total(),
                n + 1
            );
        }
    }
}

#[test]
fn incomplete_headers_duplicate_attributes_and_mistyped_instances_are_not_evidence() {
    use declared_blocks::{scan_project, scan_scene};
    let valid = r#"[gd_scene format=3]
[ext_resource type="PackedScene" path="res://other.tscn" id="a"]
[node name="one;two" type="Node"]
[node name="link" parent="." instance=ExtResource("a")]
"#;
    assert_eq!(scan_scene(valid.as_bytes()).unwrap().total(), 1);
    for bad in [
        valid.replace("format=3", "format=3 format=2"),
        valid.replace("one;two", "root\"\"x"),
        valid.replace("PackedScene", "Texture2D"),
        valid.replace("id=\"a\"", "id=\"b\""),
        valid.replace("id=\"a\"", "id=\"a\" id=\"a\""),
        valid.replace("type=\"Node\"", "type=\"Node\" unique_id=7 unique_id=8"),
        valid.replace("ExtResource(\"a\")", "ExtResource()"),
    ] {
        assert!(scan_scene(bad.as_bytes()).is_err())
    }
    for bad in [
        "<REAPER_PROJECT 0.1\n>",
        "<REAPER_PROJECT 0.1 >\n<TRACK\n>\n>",
        "<REAPER_PROJECT 0.1\n<TRACK >\n>\n>",
        "<REAPER_PROJECT 0.1\n<TЃACK\n>\n>",
        "<REAPER_PROJECT 0.1\nTEMPO NaN\n>",
        "<REAPER_PROJECT 0.1\n<TRACK\nNAME \"bad\"\"quote\"\n>\n>",
        "<REAPER_PROJECT 0.1\n<TRACK\n<ITEM\n>\n>",
    ] {
        assert!(scan_project(bad.as_bytes()).is_err())
    }
    let zero = scan_project(b"<REAPER_PROJECT 0.1\r\n TEMPO 120 4 4\r\n>\r\n".as_slice()).unwrap();
    assert_eq!(zero.tracks, 0);
}

#[test]
fn a_valid_prefix_never_survives_an_oversized_or_binary_tail() {
    use declared_blocks::{scan_project, scan_scene};
    let scene = "[gd_scene format=3]\n[node name=\"A\" type=\"Label\"]\n";
    let rpp = "<REAPER_PROJECT 0.1\n<TRACK\n>\n";
    for tail in [b"\0".as_slice(), b"\xff"] {
        assert!(scan_scene([scene.as_bytes(), tail].concat().as_slice()).is_err());
        assert!(scan_project([rpp.as_bytes(), tail, b"\n>"].concat().as_slice()).is_err());
    }
    let long_line = " ".repeat(65536) + "\n";
    assert_eq!(
        scan_project(format!("{rpp}{long_line}>").as_bytes()),
        Err("limited")
    );
    let padding = (" ".repeat(65535) + "\n").repeat(128);
    assert_eq!(
        scan_project(format!("{rpp}{padding}>").as_bytes()),
        Err("limited")
    );
    assert_eq!(
        scan_scene(format!("{scene}{padding}").as_bytes()),
        Err("limited")
    );
}
