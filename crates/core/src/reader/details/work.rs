//! Private per-save features. Never persist source identifiers, coordinates,
//! strings or drawing instructions. A missing group can't imply deletion.
use super::{BTreeMap, Tag};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
pub(super) mod blender;
pub(super) mod cad;
pub(super) mod clip;
pub(super) mod illustrator;
pub(super) mod premiere;

type Counts = BTreeMap<&'static str, u64>;
type Changes = BTreeMap<&'static str, i64>;
pub(super) struct Measurements {
    pub counts: Counts,
    pub work: Work,
}
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Work(BTreeMap<Kind, Vec<(Tag, Tag)>>);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
enum Kind {
    Location,
    Rotation,
    Scale,
    Positions,
    Vertex,
    Center,
    Radius,
    Line,
    Angle,
    Path,
    Text,
    Layer,
    Name,
    Opacity,
    Visible,
    BlendMode,
    Offset,
    Parent,
    Render,
    Start,
    Length,
    Range,
    Track,
    Muted,
}
fn hash(bytes: impl AsRef<[u8]>) -> Tag {
    Sha256::digest(bytes).into()
}
fn uuid(value: &str) -> Option<Tag> {
    if value.len() != 36
        || !value.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
        || value.bytes().all(|b| matches!(b, b'0' | b'-'))
    {
        return None;
    }
    Some(hash(value.to_ascii_lowercase()))
}
impl Measurements {
    fn new() -> Self {
        Self {
            counts: Counts::new(),
            work: Work::default(),
        }
    }
    fn count(&mut self, key: &'static str, n: u64) {
        self.counts.insert(key, n);
    }
    fn add(&mut self, k: Kind, id: Tag, value: Tag) {
        self.work.0.entry(k).or_default().push((id, value));
    }
    pub(super) fn apply(self, counts: &mut Counts, work: &mut Work) {
        // Bound the serialized sample well below the 8 MiB IPC limit.
        if self.work.0.values().map(Vec::len).sum::<usize>() <= 18000 {
            counts.extend(self.counts);
            *work = self.work;
        }
    }
}
impl Work {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn protect(&mut self, f: impl Fn(Tag) -> Tag) {
        for (id, value) in self.0.values_mut().flatten() {
            *id = f(*id);
            *value = f(*value);
        }
    }
    pub(super) fn compare(&self, next: &Self, out: &mut Changes) {
        for (kind, rows) in &self.0 {
            let Some(after) = next.0.get(kind) else {
                continue;
            };
            if matches!(kind, Kind::Path | Kind::Text) {
                // Match identical commands as a multiset. Reordering or inserting
                // one path must not turn every following path into an edit.
                let mut pool = BTreeMap::<Tag, usize>::new();
                for &(id, _) in rows {
                    *pool.entry(id).or_default() += 1;
                }
                let mut matched = 0;
                for &(id, _) in after {
                    if let Some(n) = pool.get_mut(&id)
                        && *n > 0
                    {
                        *n -= 1;
                        matched += 1;
                    }
                }
                out.insert(
                    if *kind == Kind::Path {
                        "path_differences"
                    } else {
                        "text_runs_different"
                    },
                    (rows.len().max(after.len()) - matched) as i64,
                );
            }
            let old: BTreeMap<_, _> = rows.iter().copied().collect();
            let new: BTreeMap<_, _> = after.iter().copied().collect();
            if old.len() != rows.len() || new.len() != after.len() {
                continue;
            }
            let common = new.iter().filter(|(id, _)| old.contains_key(*id)).count();
            let changed = new
                .iter()
                .filter(|(id, value)| old.get(*id).is_some_and(|v| v != *value))
                .count() as i64;
            let name = match kind {
                Kind::Layer => {
                    out.insert("layers_added", (new.len() - common) as i64);
                    out.insert("layers_removed", (old.len() - common) as i64);
                    continue;
                }
                Kind::Location => "objects_moved",
                Kind::Rotation => "objects_rotated",
                Kind::Scale => "objects_scaled",
                Kind::Positions => "mesh_positions_changed",
                Kind::Vertex => "vertex_positions_changed",
                Kind::Center => "centers_changed",
                Kind::Radius => "radii_changed",
                Kind::Line => "endpoints_changed",
                Kind::Angle => "arc_angles_changed",
                Kind::Path => "path_paint_changes",
                Kind::Text => continue,
                Kind::Name => "layers_renamed",
                Kind::Opacity => "opacity_changes",
                Kind::Visible => "visibility_changes",
                Kind::BlendMode => "blend_mode_changes",
                Kind::Offset => "layers_moved",
                Kind::Parent => "parents_changed",
                Kind::Render => "rendered_layers_changed",
                Kind::Start => "clips_moved",
                Kind::Length => "clip_lengths_changed",
                Kind::Range => "source_ranges_changed",
                Kind::Track => "track_changes",
                Kind::Muted => "enable_changes",
            };
            if common > 0 {
                out.insert(name, changed);
            }
        }
    }
}
