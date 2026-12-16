//! Explicit synthetic paired notifications over real files; no native-pair
//! coverage is inferred from this resolver test.
#[path = "support/rename.rs"]
mod rename;
use hhh_core::store::queue::Decision;
use notify::event::Flag;
use rename::{fixture, pair};
use std::fs;

#[test]
fn explicit_pairs_only_and_same_bytes_do_not_add_versions() {
    let (_dir, mut queue, root) = fixture(40);
    for id in 1..=40 {
        let path = root.join(format!("{id}.tscn"));
        let temp = root.join("swap.tmp");
        let before = queue.capture_before(&path).unwrap();
        if id == 40 {
            fs::copy(&path, &temp).unwrap();
        } else {
            fs::write(
                &temp,
                b"[gd_scene format=3]\n[node name=\"B\" type=\"Node\"]\n",
            )
            .unwrap();
        }
        fs::rename(&temp, &path).unwrap();
        queue.admit(&path, 0).unwrap();
        let ticket = queue.claim(0).unwrap().unwrap();
        let evidence = pair(&temp, &path);
        for rejected in [
            vec![],
            vec![pair(&root.join("other.docx"), &path)],
            vec![pair(&root.join("private/other.tmp"), &path)],
            vec![evidence.clone(), pair(&root.join("other.tmp"), &path)],
            vec![evidence.clone().set_flag(Flag::Rescan)],
        ] {
            assert_eq!(
                queue
                    .resolve_replacement(&before, &ticket, &rejected)
                    .unwrap(),
                Decision::Hold
            );
        }
        let expected = if id == 40 {
            Decision::Rebind(id)
        } else {
            Decision::Continue(id)
        };
        assert_eq!(
            queue
                .resolve_replacement(&before, &ticket, std::slice::from_ref(&evidence))
                .unwrap(),
            expected
        );
        queue.finish(&ticket).unwrap();
        assert_eq!(
            queue
                .resolve_replacement(&before, &ticket, &[evidence])
                .unwrap(),
            Decision::Hold
        );
    }
}

#[test]
fn recreated_or_interrupted_targets_have_no_implicit_parent() {
    let (_dir, mut queue, root) = fixture(1);
    let path = root.join("1.tscn");
    let before = queue.capture_before(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::write(&path, b"unrelated").unwrap();
    queue.admit(&path, 0).unwrap();
    let ticket = queue.claim(0).unwrap().unwrap();
    assert_eq!(
        queue.resolve_replacement(&before, &ticket, &[]).unwrap(),
        Decision::Hold
    );
    queue.admit(&path, 0).unwrap();
    let newer = queue.claim(0).unwrap().unwrap();
    let events = [pair(&root.join("swap.tmp"), &path)];
    for t in [ticket, newer] {
        assert_eq!(
            queue.resolve_replacement(&before, &t, &events).unwrap(),
            Decision::Hold
        );
    }
}
