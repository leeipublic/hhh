//! Pure rules that place file saves and window tracks on one session axis.

use super::clock::{Span, Us};

/// How a file version reached the record. Only a live local snapshot carries
/// a trustworthy first-observation instant; the others link by hand only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerSource {
    LocalSnapshot,
    Rescan,
    HistoricalImport,
}

/// A window track's recorded range within one work session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackRange<'a> {
    pub id: &'a str,
    pub work: &'a str,
    pub span: Span,
}

/// A confirmed save, with the instant its change was first observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker<'a> {
    pub work: &'a str,
    pub source: MarkerSource,
    pub observed: Option<Us>,
}

/// The windows recording at the moment a save was first observed. These are
/// candidates only: being on screen at the same time does not make a window
/// the save's author, so the UI shows all of them and lets the user link one.
pub fn candidates<'a>(tracks: &[TrackRange<'a>], marker: &Marker<'_>) -> Vec<&'a str> {
    let Some(at) = marker.observed else {
        return Vec::new();
    };
    if marker.source != MarkerSource::LocalSnapshot {
        return Vec::new();
    }
    tracks
        .iter()
        .filter(|track| track.work == marker.work && track.span.contains(at))
        .map(|track| track.id)
        .collect()
}

/// One piece of the split layout: which lanes have footage in `span`.
/// `lanes` holds lane indexes in ascending order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover {
    pub span: Span,
    pub lanes: Vec<usize>,
}

/// Sweeps every lane's ranges once and returns the maximal pieces where the
/// set of lanes with footage stays the same. Pieces where no lane has
/// footage are left out, so a gap in one window never removes the footage
/// another window has at the same time.
pub fn coverage(lanes: &[Vec<Span>]) -> Vec<Cover> {
    let mut edges: Vec<(Us, usize, bool)> = Vec::new();
    for (lane, spans) in lanes.iter().enumerate() {
        for span in spans {
            edges.push((span.start, lane, true));
            edges.push((span.end, lane, false));
        }
    }
    // Ends sort before starts at the same instant: ranges are half-open.
    edges.sort_by_key(|&(at, lane, start)| (at, start, lane));
    let mut depth = vec![0usize; lanes.len()];
    let mut out: Vec<Cover> = Vec::new();
    let mut cursor: Option<Us> = None;
    let mut i = 0;
    while i < edges.len() {
        let at = edges[i].0;
        if let Some(from) = cursor {
            let active: Vec<usize> = (0..lanes.len()).filter(|&lane| depth[lane] > 0).collect();
            if let (false, Some(span)) = (active.is_empty(), Span::new(from, at)) {
                match out.last_mut() {
                    Some(last) if last.span.end == span.start && last.lanes == active => {
                        last.span.end = span.end;
                    }
                    _ => out.push(Cover {
                        span,
                        lanes: active,
                    }),
                }
            }
        }
        while i < edges.len() && edges[i].0 == at {
            let (_, lane, start) = edges[i];
            if start {
                depth[lane] += 1;
            } else {
                depth[lane] = depth[lane].saturating_sub(1);
            }
            i += 1;
        }
        cursor = Some(at);
    }
    out
}

/// Total time any lane has footage. Two windows recorded for thirty minutes
/// still cover thirty minutes.
pub fn covered_us(covers: &[Cover]) -> Us {
    covers.iter().map(|cover| cover.span.len()).sum()
}
