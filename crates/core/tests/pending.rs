use hhh_core::watch::Tracker;
use std::{fs, path::Path};

#[test]
fn pending_pages_are_scoped_bounded_and_follow_the_last_visible_key() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("project");
    for folder in ["art", "artwork", "excluded"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    for count in [0, 3, 4, 592] {
        for i in 0..count {
            let folder = if i < 4 { "art" } else { "artwork" };
            fs::write(root.join(folder).join(format!("{i:03}.tscn")), "").unwrap();
        }
        fs::write(root.join("excluded/secret.tscn"), "").unwrap();
        let tracker = Tracker::with_key(
            &root,
            &tmp.path().join("test.sqlite"),
            &["excluded".into()],
            [31; 32],
        )
        .unwrap();
        let page = tracker.pending_summary(Path::new(""), None);
        assert_eq!(page.total, count);
        for (path, expected) in [
            ("", count),
            ("art", count.min(4)),
            ("excluded", 0),
            ("../", 0),
        ] {
            let summary = tracker.pending_page(Path::new(path), None, true);
            assert_eq!(summary.total, expected);
            assert_eq!(
                serde_json::to_value(summary).unwrap(),
                serde_json::json!({"files":[],"next":null,"total":expected})
            );
        }
        assert_eq!(page.files.len(), count.min(3));
        assert_eq!(page.next.is_some(), count > 3);
        assert_eq!(tracker.pending_summary(Path::new("../"), None).total, 0);
        assert_eq!(
            tracker.pending_summary(Path::new("excluded"), None).total,
            0
        );
        if count >= 4 {
            let second = tracker.pending_summary(Path::new("art"), page.next.as_deref());
            assert_eq!(second.total, 4);
            assert_eq!(second.files, vec![Path::new("art/003.tscn").to_path_buf()]);
            assert_eq!(second.next, None);
            assert_eq!(
                tracker
                    .pending_summary(Path::new("art/000.tscn"), None)
                    .total,
                1
            );
        }
    }
}
