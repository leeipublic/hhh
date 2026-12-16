//! Explicit synthetic pairs. Only positions are predicted, never written.
#[path = "support/rename.rs"]
mod rename;
use hhh_core::store::queue::Decision;
use rename::{fixture, pair};
use std::fs;

#[test]
fn rename_or_move_with_a_unique_identity_adds_no_work() {
    let (_dir, mut queue, root) = fixture(27);
    fs::create_dir(root.join("sub")).unwrap();
    for id in 1..=27 {
        let from = root.join(format!("{id}.tscn"));
        let to = if id % 2 == 0 {
            root.join(format!("new{id}.tscn"))
        } else {
            root.join(format!("sub/new{id}.tscn"))
        };
        let before = queue.capture_move(&from, &to).unwrap();
        fs::rename(&from, &to).unwrap();
        if id == 27 {
            fs::write(&to, b"second state").unwrap();
        }
        queue.admit(&to, 0).unwrap();
        let ticket = queue.claim(0).unwrap().unwrap();
        let expected = if id == 27 {
            Decision::Continue(id)
        } else {
            Decision::Relocate(id)
        };
        assert_eq!(
            queue.resolve_move(&before, &ticket, &[]).unwrap(),
            Decision::Hold
        );
        assert_eq!(
            queue
                .resolve_move(&before, &ticket, &[pair(&from, &to)])
                .unwrap(),
            expected
        );
        assert_eq!(
            queue.resolve_move_by_handle(&before, &ticket).unwrap(),
            expected
        );
        queue.finish(&ticket).unwrap();
        assert_eq!(
            queue.resolve_move_by_handle(&before, &ticket).unwrap(),
            Decision::Hold
        );
    }
}

#[test]
fn copies_aliases_and_occupied_targets_never_steal_the_source() {
    let (_dir, mut queue, root) = fixture(2);
    let from = root.join("1.tscn");
    for name in ["1.TSCN", "2.tscn", "private/name.tscn", "../name.tscn"] {
        assert!(queue.capture_move(&from, &root.join(name)).is_err());
    }
    fs::write(root.join("é.tscn"), b"occupied").unwrap();
    assert!(
        queue
            .capture_move(&from, &root.join("e\u{301}.tscn"))
            .is_err()
    );
    let to = root.join("copy.tscn");
    let before = queue.capture_move(&from, &to).unwrap();
    fs::copy(&from, &to).unwrap();
    queue.admit(&to, 0).unwrap();
    let ticket = queue.claim(0).unwrap().unwrap();
    assert_eq!(
        queue.resolve_move_by_handle(&before, &ticket).unwrap(),
        Decision::Hold
    );
    assert_eq!(
        queue
            .resolve_move(&before, &ticket, &[pair(&from, &to)])
            .unwrap(),
        Decision::Hold
    );
}

#[test]
fn old_name_reoccupied_after_the_move_is_ambiguous() {
    let (_dir, mut queue, root) = fixture(1);
    let from = root.join("1.tscn");
    let to = root.join("second.tscn");
    let before = queue.capture_move(&from, &to).unwrap();
    fs::rename(&from, &to).unwrap();
    fs::write(&from, b"another document").unwrap();
    queue.admit(&to, 0).unwrap();
    let ticket = queue.claim(0).unwrap().unwrap();
    assert_eq!(
        queue.resolve_move_by_handle(&before, &ticket).unwrap(),
        Decision::Hold
    );
    assert_eq!(
        queue
            .resolve_move(&before, &ticket, &[pair(&from, &to)])
            .unwrap(),
        Decision::Hold
    );
}

#[test]
fn hard_links_do_not_supply_a_unique_physical_source() {
    let (_dir, queue, root) = fixture(1);
    let from = root.join("1.tscn");
    fs::hard_link(&from, root.join("linked.tscn")).unwrap();
    assert!(queue.capture_move(&from, &root.join("next.tscn")).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn a_dangling_link_does_not_count_as_an_empty_slot() {
    let (_dir, queue, root) = fixture(1);
    let target = root.join("link.tscn");
    std::os::unix::fs::symlink("unknown", &target).unwrap();
    assert!(queue.capture_move(&root.join("1.tscn"), &target).is_err());
}
