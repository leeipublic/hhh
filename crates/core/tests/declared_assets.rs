//! Synthetic T30 comparison against granted local inspection. The two
//! independent grammar readers accept byte streams, never resource paths.
#[path = "support/declared_blocks.rs"]
mod blocks;
use blocks::{scan_project, scan_scene};
use hhh_core::{reader::details::inspect, scope::Scope, watch::Tracker};
use std::{fs, io::BufReader};

const SCENE: &str = r#"[gd_scene format=3]
[ext_resource type="Texture2D" path="res://outside.png" id="a"]
[node name="Root" type="Node2D"]
text = "ignore ; [node]"
"#;
const RPP: &str = r#"<REAPER_PROJECT 0.1 "7.0"
 <MASTERTRACK
  <FXCHAIN
   <TRACK
   >
  >
 >
 <TRACK
  NAME "PRIVATE <TRACK"
  <ITEM
   <SOURCE WAVE
    FILE "outside.wav"
   >
  >
 >
>
"#;

#[test]
fn only_direct_additions_change_counts_and_external_mutations_add_no_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("permitted");
    fs::create_dir(&root).unwrap();
    let scene = root.join("sample.tscn");
    let music = root.join("sample.rpp");
    let scope = Scope::new(&root, &[]).unwrap();
    let mut tracker = Tracker::with_key(&root, &tmp.path().join("history"), &[], [55; 32]).unwrap();
    for i in 0..3 {
        let mut text = SCENE.to_owned();
        let mut audio = RPP.to_owned();
        if i > 0 {
            text.push_str(&format!(
                "[node name=\"label{i}\" parent=\".\" type=\"Label\"]\n"
            ));
            audio = format!(
                "{} <TRACK\n NAME \"name{i}\"\n >\n>\n",
                RPP.strip_suffix(">\n").unwrap()
            );
        }
        fs::write(&scene, &text).unwrap();
        fs::write(&music, &audio).unwrap();
        let scene_count = scan_scene(BufReader::with_capacity(3, text.as_bytes())).unwrap();
        let project_count = scan_project(BufReader::with_capacity(2, audio.as_bytes())).unwrap();
        let expected = if i == 0 { 1 } else { 2 };
        assert_eq!(scene_count.total(), expected);
        assert_eq!(scene_count.labels, expected - 1);
        assert_eq!((project_count.tracks, project_count.items), (expected, 1));
        // Both asset paths are absent on the first inspection.
        for pass in 0..3 {
            if pass > 0 {
                fs::write(root.join("outside.wav"), [pass]).unwrap();
                fs::write(root.join("outside.png"), [pass]).unwrap();
            }
            tracker.reconcile().unwrap();
            assert_eq!(tracker.rows().unwrap().len(), (i + 1) * 2);
            let a = inspect(&scope, "sample.tscn".as_ref(), None).unwrap();
            let b = inspect(&scope, "sample.rpp".as_ref(), None).unwrap();
            assert_eq!(a["metrics"]["nodes"], expected);
            assert_eq!(b["metrics"]["declared_tracks"], expected);
            assert_eq!(b["metrics"]["declared_items"], 1);
            for value in [a, b] {
                let report = value.to_string();
                assert!(!report.contains("outside") && !report.contains("PRIVATE"));
            }
        }
    }
}
