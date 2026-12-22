use hhh_core::psd::{Snapshot, mask_changed, read_psd};
use std::io::{Seek, Write};

fn section(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_be_bytes());
    out.extend(bytes);
}
fn tag(out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]) {
    out.extend(b"8BIM");
    out.extend(name);
    section(out, data);
}
#[derive(Default, Clone)]
struct Layer {
    id: u32,
    group: u32,
    vector: bool,
    mask: Vec<u8>,
    disabled: bool,
}
fn paint(id: u32) -> Layer {
    Layer {
        id,
        ..Default::default()
    }
}
fn drawing(layers: &[Layer], xmp: &str) -> Vec<u8> {
    let mut out=b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x04\x00\x00\x00\x01\x00\x00\x00\x02\x00\x08\x00\x03".to_vec();
    section(&mut out, &[]);
    let mut resources = Vec::new();
    if !xmp.is_empty() {
        resources.extend(b"8BIM\x04\x24\0\0");
        section(&mut resources, xmp.as_bytes());
        if resources.len() % 2 == 1 {
            resources.push(0);
        }
    }
    section(&mut out, &resources);
    let mut info = (-(layers.len() as i16)).to_be_bytes().to_vec();
    let mut channels = Vec::new();
    let bounds = [0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2];
    for layer in layers {
        info.extend(bounds);
        let masked = !layer.mask.is_empty();
        info.extend((3u16 + u16::from(masked)).to_be_bytes());
        for id in 0..3i16 {
            info.extend(id.to_be_bytes());
            info.extend(4u32.to_be_bytes());
            channels.extend([0; 4]);
        }
        let mut mask = Vec::new();
        if masked {
            info.extend((-2i16).to_be_bytes());
            info.extend((layer.mask.len() as u32).to_be_bytes());
            channels.extend(&layer.mask);
            mask.extend(bounds);
            mask.extend([255, u8::from(layer.disabled) * 2, 0, 0]);
        }
        info.extend(b"8BIMnorm\xff\0\x02\0");
        let mut extra = Vec::new();
        section(&mut extra, &mask);
        section(&mut extra, &[]);
        extra.extend(b"\x07PRIVATE");
        if layer.id != 0 {
            tag(&mut extra, b"lyid", &layer.id.to_be_bytes());
        }
        if layer.group != 0 {
            tag(&mut extra, b"lsct", &layer.group.to_be_bytes());
        }
        if layer.vector {
            tag(&mut extra, b"vmsk", &[0; 8]);
        }
        section(&mut info, &extra);
    }
    info.extend(channels);
    if info.len() % 2 == 1 {
        info.push(0);
    }
    let mut bundle = Vec::new();
    section(&mut bundle, &info);
    section(&mut bundle, &[]);
    section(&mut out, &bundle);
    out.extend([0; 10]);
    out
}

fn parse(bytes: &[u8]) -> Result<Snapshot, &'static str> {
    let mut f = tempfile::tempfile().unwrap();
    f.write_all(bytes).unwrap();
    let parsed = read_psd(&f);
    assert_eq!(f.stream_position().unwrap(), bytes.len() as u64);
    parsed
}
fn snapshot(layers: &[Layer]) -> Snapshot {
    parse(&drawing(layers, "")).unwrap()
}

#[test]
fn art_10_divider_ids_invalidate_ambiguous_masks() {
    let a = Layer {
        mask: vec![0, 0, 5, 5],
        ..paint(1)
    };
    let b = Layer {
        mask: vec![0, 0, 6, 6],
        ..paint(1)
    };
    let end = Layer {
        group: 3,
        ..paint(1)
    };
    assert_eq!(
        mask_changed(&snapshot(&[end.clone(), a]), &snapshot(&[b, end])),
        None
    );
}
#[test]
fn art_10_counts_hidden_layers_and_folders_excluding_only_dividers() {
    let mut layers = (1..=24).map(paint).collect::<Vec<_>>();
    layers[23].group = 1;
    layers.insert(
        0,
        Layer {
            group: 3,
            ..paint(32)
        },
    );
    let before = snapshot(&layers);
    assert_eq!(before.layers, 24);
    layers.extend((25..=31).map(paint));
    let after = snapshot(&layers);
    assert_eq!(after.layers - before.layers, 7);
    assert_eq!(mask_changed(&before, &after), None);
}

#[test]
fn art_10_identifies_pixels_after_packbits_and_compares_only_unique_ids() {
    let raw = Layer {
        mask: vec![0, 0, 5, 5],
        ..paint(1)
    };
    let original = snapshot(&[paint(2), raw.clone()]);
    let compressed = Layer {
        mask: vec![0, 1, 0, 2, 255, 5],
        ..paint(1)
    };
    let updated = Layer {
        mask: vec![0, 0, 5, 9],
        ..paint(1)
    };
    assert_eq!(
        mask_changed(&original, &snapshot(&[compressed, paint(2)])),
        Some(false)
    );
    assert_eq!(
        mask_changed(&original, &snapshot(&[updated.clone(), paint(2), paint(3)])),
        Some(true)
    );
    assert_eq!(
        mask_changed(
            &original,
            &snapshot(&[
                Layer {
                    disabled: true,
                    ..raw.clone()
                },
                paint(2)
            ])
        ),
        Some(true)
    );
    assert_eq!(mask_changed(&original, &snapshot(&[raw, updated])), None);
    for variant in [
        Layer {
            vector: true,
            ..paint(1)
        },
        paint(0),
        paint(3),
        Layer {
            mask: vec![0, 1, 0, 2, 254, 5],
            ..paint(1)
        },
        Layer {
            mask: vec![0, 2, 0, 0],
            ..paint(1)
        },
    ] {
        assert_eq!(
            mask_changed(&original, &snapshot(&[paint(2), variant])),
            None
        );
    }
}
#[test]
fn art_10_truncated_or_unbounded_sections_never_invent_counts() {
    let mut data = drawing(&[paint(1)], "");
    for end in 0..data.len() - 10 {
        assert!(parse(&data[..end]).is_err(), "accepted prefix {end}");
    }
    data[38..42].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(parse(&data).is_err());
}
#[test]
fn art_10_local_history_only_recognizes_ordered_resource_events() {
    let metadata = r##"<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
      <r:Description xmlns:mm="http://ns.adobe.com/xap/1.0/mm/" xmlns:e="http://ns.adobe.com/xap/1.0/sType/ResourceEvent#">
       <mm:History><r:Seq>
        <r:li e:action="created" e:when="2025-02-26T18:06:57Z"/>
        <r:li e:action="PRIVATE author" e:when="2025-02-27T18:06:57Z"/>
        <r:li e:action="saved" e:when="2025-02-28T18:06:57Z" e:parameters="PRIVATE path"/>
       </r:Seq></mm:History>
      </r:Description></r:RDF></x:xmpmeta>"##;
    let result = parse(&drawing(&[paint(1)], metadata)).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    std::fs::create_dir(&root).unwrap();
    let path = root.join("drawing.psd");
    std::fs::write(&path, drawing(&[paint(1)], metadata)).unwrap();
    let db = tmp.path().join("store.sqlite");
    let mut tracker = hhh_core::watch::Tracker::with_key(&root, &db, &[], [3; 32]).unwrap();
    tracker.reconcile().unwrap();
    std::fs::write(&path, drawing(&[paint(1), paint(2)], "")).unwrap();
    tracker.reconcile().unwrap();
    drop(tracker);
    let reopened = hhh_core::store::Store::open(&db, &root, [3; 32]).unwrap();
    let rows = reopened.rows().unwrap();
    let first = rows.iter().find(|row| row["id"] == 1).unwrap();
    assert_eq!(first["history"], serde_json::json!(["created", "saved"]));
    assert!(!first["record"].to_string().contains("created"));
    assert!(
        !std::fs::read(&db)
            .unwrap()
            .windows(7)
            .any(|w| w == b"created")
    );
    assert_eq!(result.history, ["created", "saved"]);
    let encoded = serde_json::to_string(&result).unwrap();
    assert!(!encoded.contains("PRIVATE") && !encoded.contains("2025"));
    let invalid = metadata.replace("1.0/mm/", "1.0/else/");
    assert!(
        parse(&drawing(&[paint(1)], &invalid))
            .unwrap()
            .history
            .is_empty()
    );
}

#[path = "../src/reader/details/tiles.rs"]
mod tiles;

#[test]
fn psd_flattened_fixture_bounds_a_change_with_constant_layers() {
    let mut buf = drawing(&[paint(1)], "");
    let start = buf.len() - 8; // Raw planar 2 x 1 RGBA composite in this fixture.
    buf[start + 6..].fill(255);
    let before = parse(&buf).unwrap();
    let sample = |data: &[u8]| {
        let row: Vec<_> = (0..2)
            .flat_map(|i| (0..4).map(move |c| data[start + c * 2 + i]))
            .collect();
        tiles::tiles(2, 1, 1, [row.as_slice()], || false).unwrap()
    };
    let a = sample(&buf);
    buf[start] = 127;
    let b = sample(&buf);
    assert_eq!(before.layers, parse(&buf).unwrap().layers);
    assert_eq!(tiles::upper_bound(&a, &b), Some((2, 2)));
}

#[test]
fn inspect_rgb_composites_offline() {
    use hhh_core::{reader::details::inspect, scope::Scope};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let mut bytes = drawing(&[paint(1)], "");
    bytes[13] = 3;
    bytes.truncate(bytes.len() - 2);
    std::fs::write(root.join("a.psd"), &bytes).unwrap();
    *bytes.last_mut().unwrap() = 45;
    std::fs::write(root.join("b.psd"), &bytes).unwrap();
    let report = inspect(&scope, "b.psd".as_ref(), Some("a.psd".as_ref())).unwrap();
    assert_eq!(report["changes"]["changed_sample_area_upper_bound"], 2);
    assert_eq!(report["metrics"]["layers"], 1);
    assert_eq!(report["changes"]["layers"], 0);
}

#[test]
fn tracked_flat_rgb_changes_stay_local_and_require_two_complete_composites() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("approved");
    std::fs::create_dir(&root).unwrap();
    let db = tmp.path().join("store.sqlite");
    let mut tracker = hhh_core::watch::Tracker::with_key(&root, &db, &[], [3; 32]).unwrap();
    let mut bytes = b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x01\0\0\0\x02\0\x08\0\x03".to_vec();
    bytes.extend([0; 14]);
    bytes.extend([1, 2, 3, 4, 5, 6]);
    for version in 0..3 {
        match version {
            1 => *bytes.last_mut().unwrap() = 7,
            2 => bytes.truncate(bytes.len() - 1),
            _ => (),
        }
        std::fs::write(root.join("flat.psd"), &bytes).unwrap();
        tracker.reconcile().unwrap();
    }
    let rows = tracker.rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[1]["record"]["observation"]["changes"],
        serde_json::json!({"layers_net_change":0,"mask_changed":false})
    );
    assert!(rows[0].get("local_changes").is_none());
    assert_eq!(
        rows[1]["local_changes"],
        serde_json::json!({"composite_changed":true,"tiles_changed":1,"tiles_total":1})
    );
    assert!(rows[2].get("local_changes").is_none());
}

#[path = "support/tiles.rs"]
mod reference;

#[test]
fn raw_psd_channels_match_the_visible_pixel_oracle_and_reject_incomplete_planes() {
    use hhh_core::{reader::details::inspect, scope::Scope};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let scope = Scope::new(&root, &[]).unwrap();
    let (w, h) = (129usize, 67usize);
    // Only raw, 8-bit RGB with a known interpretation. The existing paint
    // layer is smaller than the synthetic flattened canvas.
    let encode = |pixels: &[u8]| {
        let mut psd = drawing(&[paint(9)], "");
        psd[13] = 3;
        psd[14..18].copy_from_slice(&(h as u32).to_be_bytes());
        psd[18..22].copy_from_slice(&(w as u32).to_be_bytes());
        psd.truncate(psd.len() - 8);
        for ch in 0..3 {
            psd.extend(pixels.as_chunks::<4>().0.iter().map(|p| p[ch]));
        }
        psd
    };
    let before = [1, 2, 3, 255].repeat(w * h);
    let original = encode(&before);
    std::fs::write(root.join("before.psd"), &original).unwrap();
    let compare = |data: &[u8]| {
        std::fs::write(root.join("after.psd"), data).unwrap();
        inspect(&scope, "after.psd".as_ref(), Some("before.psd".as_ref()))
    };
    for indices in [
        &[][..],
        &[0],
        &[63, 64],
        &[w * h - 1],
        &[w * 64, w * 64 + 64, w * 64 + 128],
    ] {
        let mut after = before.clone();
        for (ch, &i) in indices.iter().enumerate() {
            after[4 * i + ch % 3] ^= 32;
        }
        let (actual, area) = reference::oracle(w, h, &before, &after);
        assert_eq!(actual, indices.len());
        let report = compare(&encode(&after)).unwrap();
        assert_eq!(report["changes"]["changed_sample_area_upper_bound"], area);
        assert_eq!(report["changes"]["layers"], 0);
        assert_eq!(report["metrics"]["layers"], 1);
        assert!(!report.to_string().contains("PRIVATE"));
    }
    let mut unsupported = original.clone();
    unsupported[original.len() - w * h * 3 - 1] = 1;
    let mut trailing = original.clone();
    trailing.push(0);
    for bad in [&original[..original.len() - 1], &trailing, &unsupported] {
        if let Ok(report) = compare(bad) {
            assert!(
                report["changes"]
                    .get("changed_sample_area_upper_bound")
                    .is_none()
            );
        }
    }
    assert_eq!(std::fs::read(root.join("before.psd")).unwrap(), original);
}

#[test]
fn match_layers_only_with_unique_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("selected");
    std::fs::create_dir(&root).unwrap();
    let mut t =
        hhh_core::watch::Tracker::with_key(&root, &tmp.path().join("history"), &[], [3; 32])
            .unwrap();
    for (i, ids) in [[1, 2, 3], [2, 1, 4], [1, 1, 4]].into_iter().enumerate() {
        let mut file = drawing(&ids.map(paint), "");
        if i == 1 {
            let at = file.windows(8).position(|b| b == b"8BIMnorm").unwrap();
            file[at + 8] = 120;
            file[at + 10] = 0;
        }
        std::fs::write(root.join("draft.psd"), file).unwrap();
        t.reconcile().unwrap();
    }
    let rows = t.rows().unwrap();
    let facts = &rows[1]["detail_v2"]["facts"];
    for field in [
        "layers_added",
        "layers_removed",
        "layer_moves",
        "visibility_changes",
        "opacity_changes",
    ] {
        assert_eq!(facts[field], 1, "{field}");
    }
    assert!(rows[2]["detail_v2"]["facts"]["layers_added"].is_null());
}
