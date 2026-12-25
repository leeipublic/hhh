//! REAPER 0.1 explicit declaration diagnostics. Never decode media or FX payloads.
use super::{BAD, File, LIMIT, Read, Result, Seek};
use std::io::{BufRead, BufReader};

use std::collections::BTreeMap;
#[derive(Default)]
struct Item {
    id: Option<super::Tag>,
    position: Option<f64>,
    length: Option<f64>,
}
#[derive(Default, Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Placement {
    timing: Vec<super::Tag>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    volumes: Vec<(Option<super::Tag>, super::Tag)>,
    #[serde(with = "super::experimental::pairs")]
    values: BTreeMap<super::Tag, (f64, f64)>,
}
impl Placement {
    pub(super) fn protect(&mut self, f: impl Fn(super::Tag) -> super::Tag) {
        for (id, gain) in &mut self.volumes {
            *id = id.map(&f);
            *gain = f(*gain);
        }
        for t in &mut self.timing {
            *t = f(*t)
        }
        self.values = std::mem::take(&mut self.values)
            .into_iter()
            .map(|(k, v)| (f(k), v))
            .collect();
    }
    pub fn compare(&self, new: &Self, out: &mut BTreeMap<&'static str, i64>) {
        let gains = |s: &Self| s.volumes.iter().copied().collect::<BTreeMap<_, _>>();
        let (a, b) = (gains(self), gains(new));
        if !a.is_empty()
            && a.len() == self.volumes.len()
            && b.len() == new.volumes.len()
            && (a.len() == 1 || !a.contains_key(&None))
            && a.keys().eq(b.keys())
        {
            out.insert(
                "track_volumes_changed",
                a.values().zip(b.values()).filter(|(x, y)| x != y).count() as i64,
            );
        }
        if self.timing != new.timing
            || self.values.is_empty()
            || self.values.keys().ne(new.values.keys())
        {
            return;
        }
        let (mut moved, mut resized) = (0, 0);
        for (id, (pos, len)) in &self.values {
            let (p, l) = new.values[id];
            moved += i64::from((p - pos).abs() > 1e-9);
            resized += i64::from((l - len).abs() > 1e-9);
        }
        out.insert("items_moved", moved);
        out.insert("length_changes", resized);
    }
}
fn guid(raw: &str) -> bool {
    raw.len() == 38
        && raw.starts_with('{')
        && raw.ends_with('}')
        && raw[1..37].bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}
pub(super) fn read(mut file: &File, key: &super::Tag) -> Result<(u32, u32, Option<Placement>)> {
    let mut candidate = None::<Item>;
    let mut valid = true;
    let mut layout = Placement::default();
    const MAX_BYTES: u64 = 8 * 1024 * 1024;
    file.rewind().map_err(|_| BAD)?;
    let mut input = BufReader::new(file.take(MAX_BYTES + 1));
    let mut n = 0u64;
    let mut line = Vec::new();
    let (mut depth, mut tracks, mut items) = (0u32, 0, 0);
    let (mut started, mut track) = (false, false);
    loop {
        line.clear();
        let size = input
            .by_ref()
            .take(65537)
            .read_until(b'\n', &mut line)
            .map_err(|_| BAD)?;
        if size == 0 {
            break;
        }
        n += size as u64;
        if n > MAX_BYTES || size > 65536 {
            return Err(LIMIT);
        }
        let raw = std::str::from_utf8(&line).map_err(|_| "unsupported")?;
        let text = if n == size as u64 {
            raw.trim_start_matches('\u{feff}')
        } else {
            raw
        }
        .trim();
        if text.is_empty() {
            continue;
        }
        if text.contains('\0') || text.matches('"').count() % 2 != 0 {
            return Err("unsupported");
        }
        let mut fields = text.split_ascii_whitespace();
        let first = fields.next().ok_or(BAD)?;
        if !started {
            if first != "<REAPER_PROJECT" || fields.next() != Some("0.1") {
                return Err("unsupported");
            }
            depth = 1;
            started = true;
        } else if depth == 0 || first == "<REAPER_PROJECT" {
            return Err(BAD);
        } else if text == ">" {
            if depth == 3
                && let Some(item) = candidate.take()
            {
                if let (Some(id), Some(p), Some(l)) = (item.id, item.position, item.length) {
                    valid &= layout.values.insert(id, (p, l)).is_none();
                } else {
                    valid = false;
                }
            }
            depth -= 1;
        } else if let Some(tag) = first.strip_prefix('<') {
            if tag.is_empty() || tag.contains('>') {
                return Err(BAD);
            }
            if tag == "TEMPOENVEX" {
                valid = false;
            }
            if depth == 1 {
                track = tag == "TRACK";
                tracks += u32::from(track);
                if track && tracks <= 10000 {
                    let id = fields
                        .next()
                        .filter(|s| guid(s))
                        .map(|s| super::tag(key, 11, &s.to_ascii_lowercase()));
                    layout.volumes.push((id, super::tag(key, 10, "1")));
                }
            } else if track && depth == 2 && tag == "ITEM" {
                items += 1;
                if items <= 10000 {
                    candidate = Some(Item::default())
                } else {
                    valid = false;
                }
            }
            depth += 1;
            if depth > 128 {
                return Err(LIMIT);
            }
        } else if depth == 2 && track && first == "TRACKID" && tracks <= 10000 {
            let id = fields.next().filter(|s| guid(s)).ok_or(BAD)?;
            let stored = &mut layout.volumes.last_mut().ok_or(BAD)?.0;
            let value = super::tag(key, 11, &id.to_ascii_lowercase());
            if stored.replace(value).is_some_and(|prior| prior != value) {
                valid = false;
            }
        } else if depth == 2 && track && first == "VOLPAN" && tracks <= 10000 {
            let gain = fields
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .ok_or(BAD)?;
            layout.volumes.last_mut().ok_or(BAD)?.1 = super::tag(key, 10, &gain.to_string());
        } else if depth == 1
            && matches!(
                first,
                "TEMPO" | "TIMEMODE" | "TIMELOCKMODE" | "TEMPOENVLOCKMODE" | "PROJECT_TIMEBASE"
            )
        {
            if layout.timing.len() < 32 {
                layout.timing.push(super::tag(key, 9, text));
            } else {
                valid = false;
            }
        } else if depth == 3
            && let Some(item) = candidate.as_mut()
            && matches!(first, "IGUID" | "POSITION" | "LENGTH" | "BEATATTACHMODE")
        {
            let raw = fields.next().unwrap_or_default();
            if fields.next().is_some() {
                valid = false;
            }
            match first {
                "IGUID" if guid(raw) => {
                    valid &= item
                        .id
                        .replace(super::tag(key, 8, &raw.to_ascii_lowercase()))
                        .is_none()
                }
                "POSITION" | "LENGTH" => {
                    if let Ok(n) = raw.parse::<f64>()
                        && n.is_finite()
                        && (first == "POSITION" || n >= 0.0)
                    {
                        let dest = if first == "POSITION" {
                            &mut item.position
                        } else {
                            &mut item.length
                        };
                        valid &= dest.replace(n).is_none();
                    } else {
                        valid = false;
                    }
                }
                _ => valid = false,
            }
        } else if first.starts_with('>') {
            return Err(BAD);
        }
    }
    if !started || depth != 0 {
        return Err(BAD);
    }
    if tracks > 10000 {
        layout.volumes.clear();
    }
    Ok((tracks, items, valid.then_some(layout)))
}
