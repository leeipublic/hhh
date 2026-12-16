use hhh_core::{hints::Hints, scope::Scope};
use notify::{
    Event, EventKind,
    event::{Flag, ModifyKind, RenameMode::*},
};
use std::time::{Duration, Instant};

#[test]
fn crossed_renames_do_not_pair_by_time_or_leak_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &["private".into()]).unwrap();
    let mut hints = Hints::default();
    let now = Instant::now();
    let event = |mode, name: &str| {
        Event::new(EventKind::Modify(ModifyKind::Name(mode))).add_path(root.join(name))
    };
    let mut send = |mode, name: &str, cookie| {
        hints.normalize(&scope, &event(mode, name).set_tracker(cookie), now)
    };
    assert_eq!(send(From, "a.tmp", 1)[0].seq, 1);
    send(From, "b.tmp", 2);
    assert_eq!(send(To, "b.docx", 2)[0].from_seq, Some(2));
    assert_eq!(send(To, "a.docx", 1)[0].from_seq, Some(1));
    send(From, "a.tmp", 3);
    send(From, "b.tmp", 3);
    assert_eq!(send(To, "a.docx", 3)[0].from_seq, None);
    assert!(send(From, "private/x.tmp", 4).is_empty());
    assert!(send(From, "../x.tmp", 4).is_empty());
    send(From, "x.tmp", 5);
    assert_eq!(
        hints.normalize(
            &scope,
            &event(To, "a.docx").set_tracker(5),
            now + Duration::from_secs(1)
        )[0]
        .from_seq,
        None
    );
    let pair = event(Both, "a.tmp").add_path(root.join("a.docx"));
    let result = hints.normalize(&scope, &pair, now);
    assert_eq!(result[1].from_seq, Some(result[0].seq));
    assert!(result[0].cookie.is_none());
    hints.normalize(&scope, &event(From, "a.tmp"), now);
    assert_eq!(
        hints.normalize(&scope, &event(To, "a.docx"), now)[0].from_seq,
        None
    );
    hints.normalize(&scope, &event(From, "a.tmp").set_tracker(6), now);
    assert!(hints.normalize(&scope, &Event::default().set_flag(Flag::Rescan), now)[0].gap);
    assert_eq!(
        hints.normalize(&scope, &event(To, "a.docx").set_tracker(6), now)[0].from_seq,
        None
    );

    hints.normalize(&scope, &event(From, "a.tmp").set_tracker(7), now);
    let renewed = Scope::new(&root, &[]).unwrap();
    assert_eq!(
        hints.normalize(&renewed, &event(To, "a.docx").set_tracker(7), now)[0].from_seq,
        None
    );

    hints.normalize(&scope, &event(From, "a.tmp").set_tracker(8), now);
    assert!(
        hints
            .normalize(&scope, &event(To, "private/a.docx").set_tracker(8), now)
            .is_empty()
    );
    assert_eq!(
        hints.normalize(&scope, &event(To, "b.docx").set_tracker(8), now)[0].from_seq,
        None
    );
}

#[test]
fn cookie_collision_across_parents_is_ambiguous_even_when_one_parent_matches() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("other")).unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let mut hints = Hints::default();
    let now = Instant::now();
    let mut send = |mode, path: &str, cookie| {
        let event = Event::new(EventKind::Modify(ModifyKind::Name(mode)))
            .add_path(root.join(path))
            .set_tracker(cookie);
        hints.normalize(&scope, &event, now).remove(0)
    };
    send(From, "a.tmp", 7);
    send(From, "other/b.tmp", 7);
    assert_eq!(send(To, "a.docx", 7).from_seq, None);
    assert_eq!(send(To, "other/b.docx", 7).from_seq, None);
    send(From, "a.tmp", 8);
    assert_eq!(send(To, "other/b.docx", 8).from_seq, None);
    assert_eq!(send(To, "a.docx", 8).from_seq, None);
}

#[test]
fn incomplete_rename_never_reuses_a_pending_cookie() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let mut hints = Hints::default();
    let event = |mode| Event::new(EventKind::Modify(ModifyKind::Name(mode))).set_tracker(42);
    let now = Instant::now();
    hints.normalize(&scope, &event(From).add_path(root.join("a.tmp")), now);
    assert!(hints.normalize(&scope, &event(To), now)[0].gap);
    let next = hints.normalize(&scope, &event(To).add_path(root.join("b.docx")), now);
    assert_eq!(next[0].from_seq, None);
}

#[test]
fn multiple_endpoints_have_independent_sequences_and_no_synthetic_clocks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &["hidden".into()]).unwrap();
    let mut hints = Hints::default();
    let now = Instant::now();
    let pair = Event::new(EventKind::Modify(ModifyKind::Name(Both)))
        .add_path(root.join("a.tmp"))
        .add_path(root.join("b.docx"));
    let h = hints.normalize(&scope, &pair, now);
    assert_eq!((h[0].rename, h[1].rename), (Some(From), Some(To)));
    assert_eq!(h[0].parent, h[1].parent);
    assert!(h[0].parent.is_some());
    assert_eq!(h[1].from_seq, Some(h[0].seq));
    assert!(
        h.iter()
            .all(|v| v.os_time.is_none() && v.cookie.is_none() && v.received == now)
    );
    let partial = Event::new(pair.kind)
        .add_path(root.join("hidden/a.tmp"))
        .add_path(root.join("b.docx"));
    let h = hints.normalize(&scope, &partial, now);
    assert_eq!(h.len(), 1);
    assert_eq!((h[0].seq, h[0].from_seq), (3, None));
    let oversized = Event {
        paths: vec![root.join("a.docx"); 65],
        ..Default::default()
    };
    let gap = hints.normalize(&scope, &oversized, now);
    assert_eq!(gap.len(), 1);
    assert!(gap[0].gap && gap[0].seq == 4);
}

#[cfg(target_os = "macos")]
#[test]
fn real_crossed_replacements_keep_both_parents_and_exclude_private_files() {
    use hhh_core::watch::Tracker;
    use std::fs;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap().join("input");
    fs::create_dir_all(root.join("hidden")).unwrap();
    let mut live =
        Tracker::with_key(&root, &t.path().join("db"), &["hidden".into()], [7; 32]).unwrap();
    live.compare_hints();
    let wait = |live: &mut Tracker, n| {
        let start = Instant::now();
        while live.rows().unwrap().len() < n
            || live.pending() > 0
            || start.elapsed() < Duration::from_secs(2)
        {
            assert!(start.elapsed() < Duration::from_secs(18));
            live.tick(Duration::from_millis(50)).unwrap();
        }
        assert_eq!(live.rows().unwrap().len(), n);
    };
    let names = ["one.blend", "two.blend", "hidden/third.blend"];
    for (i, name) in names.iter().enumerate() {
        fs::write(root.join(name), format!("BLENDER-v400first{i}")).unwrap();
    }
    wait(&mut live, 2);
    let before = live.rows().unwrap();
    for (i, name) in names.iter().enumerate() {
        fs::write(
            root.join(name).with_extension("tmp"),
            format!("BLENDER-v400next{i}"),
        )
        .unwrap();
    }
    for name in names.iter().rev() {
        fs::rename(root.join(name).with_extension("tmp"), root.join(name)).unwrap();
    }
    wait(&mut live, 4);
    let rows = live.rows().unwrap();
    assert_eq!(&rows[..2], before.as_slice());
    for name in &names[..2] {
        let series: Vec<_> = rows.iter().filter(|r| r["relative"] == *name).collect();
        assert_eq!(series.len(), 2);
        assert_eq!(series[1]["previous"], series[0]["id"]);
    }
    assert_eq!(live.hint_counts().unwrap().1, 0);
    #[cfg(debug_assertions)]
    {
        let (calls, peak) = live.callback_stats();
        assert!(calls > 0);
        println!(
            "notify callbacks={calls} peak_enqueue_ns={peak} shadow={:?}",
            live.hint_counts()
        );
    }
}
