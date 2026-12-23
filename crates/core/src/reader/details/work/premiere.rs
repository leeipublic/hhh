//! Premiere timeline graph observed in public prproj files. ObjectID is
//! local to one serialization. Only a unique, resolved ClipID can match saves.
//! https://github.com/storytold/craft-libs/blob/main/crates/prproj/docs/prproj-format.md
use super::*;
use quick_xml::events::{BytesStart, Event};
use std::collections::BTreeSet;
#[derive(Default)]
struct Node {
    ty: Vec<u8>,
    id: Option<u64>,
    uid: Option<Tag>,
    link: Option<u64>,
    members: Vec<u64>,
    start: Option<u64>,
    end: Option<u64>,
    clip: Option<Tag>,
    range_in: Option<i64>,
    range_out: Option<i64>,
    muted: Option<bool>,
    locked: Option<bool>,
}
fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    let a = e.try_get_attribute(name).ok()??;
    if a.value.len() > 128 {
        return None;
    }
    Some(a.value.into_owned())
}
fn set<T>(v: &mut Option<T>, x: T) -> Option<()> {
    v.replace(x).is_none().then_some(())
}
#[derive(Default)]
pub(in crate::reader::details) struct Timeline {
    path: Vec<Vec<u8>>,
    node: Node,
    objects: BTreeMap<u64, Node>,
    tracks: Vec<Node>,
    links: usize,
}
impl Timeline {
    pub(in crate::reader::details) fn event(&mut self, event: &Event<'_>) -> Option<()> {
        let Self {
            path,
            node,
            objects,
            tracks,
            links,
        } = self;
        match event {
            Event::Start(e) => {
                let tag = e.name();
                let name = tag.as_ref().as_bytes();
                if name.len() > 256 {
                    return None;
                }
                if path.len() == 1 {
                    *node = Node {
                        ty: name.to_vec(),
                        id: attr(e, "ObjectID").and_then(|v| v.parse().ok()),
                        uid: attr(e, "ObjectUID").map(hash),
                        ..Default::default()
                    };
                } else if path.len() >= 2 {
                    let link = || attr(e, "ObjectRef")?.parse::<u64>().ok();
                    match (node.ty.as_slice(), name) {
                        (b"VideoClipTrack" | b"AudioClipTrack", b"TrackItem")
                            if path.ends_with(&[b"ClipItems".to_vec(), b"TrackItems".to_vec()]) =>
                        {
                            *links += 1;
                            if *links > 100_000 {
                                return None;
                            }
                            node.members.push(link()?)
                        }
                        (b"VideoClipTrackItem" | b"AudioClipTrackItem", b"SubClip")
                            if path.len() == 3 && path[2] == b"ClipTrackItem" =>
                        {
                            set(&mut node.link, link()?)?
                        }
                        (b"SubClip", b"Clip") if path.len() == 2 => set(&mut node.link, link()?)?,
                        _ => (),
                    }
                }
                path.push(name.to_vec());
            }
            Event::Text(t) if path.len() >= 4 => {
                let v = t.as_ref().trim();
                if v.is_empty() {
                    return Some(());
                }
                match node.ty.as_slice() {
                    b"AudioClipTrack" | b"VideoClipTrack"
                        if path.len() == 5 && path[2] == b"ClipTrack" && path[3] == b"Track" =>
                    {
                        let target = match path[4].as_slice() {
                            b"IsMuted" => &mut node.muted,
                            b"IsLocked" => &mut node.locked,
                            _ => return Some(()),
                        };
                        set(
                            target,
                            match v {
                                "1" | "true" => true,
                                "0" | "false" => false,
                                _ => return None,
                            },
                        )?;
                    }
                    b"AudioClipTrackItem" | b"VideoClipTrackItem"
                        if path[2] == b"ClipTrackItem" =>
                    {
                        if path.len() == 5 && path[3] == b"TrackItem" {
                            match path[4].as_slice() {
                                b"Start" => set(&mut node.start, v.parse().ok()?)?,
                                b"End" => set(&mut node.end, v.parse().ok()?)?,
                                _ => (),
                            }
                        } else if path.len() == 4 && path[3] == b"IsMuted" {
                            set(
                                &mut node.muted,
                                match v {
                                    "1" | "true" => true,
                                    "0" | "false" => false,
                                    _ => return None,
                                },
                            )?;
                        }
                    }
                    b"VideoClip" | b"AudioClip" if path.len() == 4 && path[2] == b"Clip" => {
                        match path[3].as_slice() {
                            b"ClipID" => node.clip = uuid(v),
                            b"InPoint" => set(&mut node.range_in, v.parse().ok()?)?,
                            b"OutPoint" => set(&mut node.range_out, v.parse().ok()?)?,
                            _ => (),
                        }
                    }
                    _ => (),
                }
            }
            Event::End(_) => {
                path.pop()?;
                if path.len() == 1 {
                    if tracks.len() + objects.len() > 30000 {
                        return None;
                    }
                    if matches!(node.ty.as_slice(), b"VideoClipTrack" | b"AudioClipTrack") {
                        tracks.push(std::mem::take(node));
                    } else if let Some(id) = node.id
                        && objects.insert(id, std::mem::take(node)).is_some()
                    {
                        return None;
                    }
                }
            }

            _ => (),
        }
        Some(())
    }
    pub(in crate::reader::details) fn finish(self) -> Option<Measurements> {
        let Self {
            objects, tracks, ..
        } = self;
        let mut used = BTreeSet::new();
        let mut totals = [(0u64, 0u128); 2];
        let mut matched = BTreeMap::new();
        let mut result = Measurements::new();
        if tracks.is_empty() || tracks.len() > 4096 {
            return None;
        }
        let video_tracks = tracks.iter().filter(|t| t.ty == b"VideoClipTrack").count();
        result.count("timeline_video_tracks", video_tracks as u64);
        result.count(
            "timeline_audio_tracks",
            (tracks.len() - video_tracks) as u64,
        );
        for track in tracks {
            if let Some(uid) = track.uid {
                let key = hash([track.ty.as_slice(), &uid].concat());
                for (kind, value) in [
                    (Kind::TrackMute, track.muted),
                    (Kind::TrackLock, track.locked),
                ] {
                    if let Some(v) = value {
                        result.add(kind, key, hash([u8::from(v)]));
                    }
                }
            }
            let video = track.ty == b"VideoClipTrack";
            let (item_kind, clip_kind): (&[u8], &[u8]) = if video {
                (b"VideoClipTrackItem", b"VideoClip")
            } else {
                (b"AudioClipTrackItem", b"AudioClip")
            };
            for id in track.members {
                if !used.insert(id) || used.len() > 3500 {
                    return None;
                }
                let item = objects.get(&id)?;
                if item.ty != item_kind {
                    return None;
                }
                let start = item.start?;
                let duration = item.end?.checked_sub(start)?;
                if duration == 0 {
                    return None;
                }
                let total = &mut totals[usize::from(video)];
                total.0 += 1;
                total.1 += u128::from(duration);
                let Some(sub) = item
                    .link
                    .and_then(|k| objects.get(&k))
                    .filter(|s| s.ty == b"SubClip")
                else {
                    continue;
                };
                let Some(clip) = sub
                    .link
                    .and_then(|k| objects.get(&k))
                    .filter(|c| c.ty == clip_kind)
                else {
                    continue;
                };
                let Some(key) = clip.clip else { continue };
                let k = hash([clip_kind, key.as_slice()].concat());
                matched
                    .entry(k)
                    .and_modify(|e| *e = None)
                    .or_insert(Some((start, duration, item, clip, track.uid)));
            }
        }
        if objects.iter().any(|(id, o)| {
            matches!(
                o.ty.as_slice(),
                b"VideoClipTrackItem" | b"AudioClipTrackItem"
            ) && !used.contains(id)
        }) {
            return None;
        }
        // Never infer removals from unresolved or ambiguous clip references.
        if used.len() == matched.len() && matched.values().all(Option::is_some) {
            result
                .work
                .0
                .insert(Kind::Clip, matched.keys().map(|&k| (k, k)).collect());
        }
        for (key, (start, duration, item, clip, track)) in
            matched.into_iter().filter_map(|(k, v)| Some((k, v?)))
        {
            result.add(Kind::Start, key, hash(start.to_le_bytes()));
            result.add(Kind::Length, key, hash(duration.to_le_bytes()));
            result.add(
                Kind::Muted,
                key,
                hash([u8::from(item.muted.unwrap_or(false))]),
            );
            if let Some(uid) = track {
                result.add(Kind::Track, key, uid);
            }
            if let (Some(a), Some(b)) = (clip.range_in, clip.range_out)
                && a >= 0
                && b > a
            {
                result.add(
                    Kind::Range,
                    key,
                    hash([a.to_le_bytes(), b.to_le_bytes()].concat()),
                );
            }
        }
        for ((count, ticks), (items, time)) in totals.into_iter().zip([
            ("timeline_audio", "audio_duration_ms"),
            ("timeline_video", "video_duration_ms"),
        ]) {
            result.count(items, count);
            result.count(time, u64::try_from((ticks + 127008000) / 254016000).ok()?);
        }
        if result.work.0.values().map(Vec::len).sum::<usize>() > 18000 {
            result.work.0.remove(&Kind::Clip);
        }
        Some(result)
    }
}
