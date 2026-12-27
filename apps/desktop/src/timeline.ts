// Pure rules for the work timeline: where things sit on the session axis,
// which saves and windows belong together, and which answers are stale.
// Ranges are half-open [start, end) in UTC ms.
import type {
  Frame,
  JobStatus,
  Marker,
  MediaStatus,
  Page,
  Range,
  Render,
  Source,
  Track,
} from "./media.js";

/** The part of `r` inside `axis`, or undefined when they do not overlap. */
export function clip(r: Range, axis: Range): Range | undefined {
  const start = Math.max(r.start, axis.start),
    end = Math.min(r.end, axis.end);
  return end > start ? { start, end } : undefined;
}

/** Where a range sits on the axis, in percent of its width. */
export function place(r: Range, axis: Range) {
  const part = clip(r, axis);
  const size = axis.end - axis.start;
  if (!part || size <= 0) return undefined;
  return {
    left: (100 * (part.start - axis.start)) / size,
    width: (100 * (part.end - part.start)) / size,
  };
}

/** Where an instant sits on the axis, in percent. A save at the very end of
 * a session still shows, so both ends are included. */
export function point(at: number, axis: Range) {
  const size = axis.end - axis.start;
  if (size <= 0 || at < axis.start || at > axis.end) return undefined;
  return (100 * (at - axis.start)) / size;
}

/** Sorted, merged ranges. Touching ranges join. */
export function union(ranges: Range[]): Range[] {
  const out: Range[] = [];
  for (const r of [...ranges]
    .filter((r) => r.end > r.start)
    .sort((a, b) => a.start - b.start)) {
    const last = out.at(-1);
    if (last && r.start <= last.end) last.end = Math.max(last.end, r.end);
    else out.push({ start: r.start, end: r.end });
  }
  return out;
}

export const totalMs = (ranges: Range[]) =>
  union(ranges).reduce((sum, r) => sum + r.end - r.start, 0);

/** `ranges` with every part of `cuts` taken out. */
export function subtract(ranges: Range[], cuts: Range[]): Range[] {
  let out = union(ranges);
  for (const cut of union(cuts))
    out = out.flatMap((r) =>
      [
        { start: r.start, end: Math.min(r.end, cut.start) },
        { start: Math.max(r.start, cut.end), end: r.end },
      ].filter((p) => p.end > p.start),
    );
  return out;
}

/** Footage of one window, without its gaps. */
export const footage = (t: Track) => subtract(t.spans, t.gaps);

/** Time any window has footage. Two windows recorded over the same thirty
 * minutes cover thirty minutes, as work time does. */
export const coveredMs = (tracks: Track[]) => totalMs(tracks.flatMap(footage));

/** Footage a timelapse may use: each window's footage minus the excluded
 * ranges. A gap in one window never removes another window's footage. */
export const usable = (tracks: Track[], excluded: Range[]) =>
  union(tracks.flatMap((t) => subtract(footage(t), excluded)));

/** The windows with footage at an instant. */
export const covering = (tracks: Track[], at: number) =>
  tracks.filter((t) => footage(t).some((r) => r.start <= at && at < r.end));

/** The expected timelapse length in seconds: never longer than the footage,
 * so a short session is not stretched. Zero when nothing can be used. */
export function estimate(target: number, usableMs: number) {
  const footageSeconds = Math.floor(usableMs / 1000);
  return footageSeconds < 2 ? 0 : Math.min(target, footageSeconds);
}

/** A typed custom timelapse length in whole seconds, from 5 s to an hour.
 * An empty or unreadable entry counts as the shortest. */
export const lengthOf = (text: string) =>
  Math.min(3600, Math.max(5, Math.round(Number(text)) || 5));

const byTime = (a: Marker, b: Marker) => a.at - b.at || a.row - b.row;

/** One marker per row, the newest revision winning, in time order. */
export function dedupe(markers: Marker[]): Marker[] {
  const rows = new Map<number, Marker>();
  for (const m of markers) {
    const old = rows.get(m.row);
    if (!old || m.revision >= old.revision) rows.set(m.row, m);
  }
  return [...rows.values()].sort(byTime);
}

/** Windows recording when a save was first observed. Only a live local
 * snapshot has that instant; other saves are linked by hand only. */
export const candidatesOf = (m: Marker) =>
  m.source === "local_snapshot" ? m.candidates : [];

/** Adds the session's saves the page does not have yet, with no candidates,
 * so sessions recorded before window recording keep their saves. */
export function withRows(
  markers: Marker[],
  rows: { row: number; at: number; source: Source }[],
): Marker[] {
  const known = new Set(markers.map((m) => m.row));
  return dedupe([
    ...markers,
    ...rows
      .filter((r) => !known.has(r.row) && Number.isFinite(r.at) && r.at > 0)
      .map((r) => ({ ...r, candidates: [], revision: 0 })),
  ]);
}

/** Saves around an instant: those within `within` ms first, otherwise the
 * nearest earlier and later save with their distance. Only a live local
 * snapshot has a first-observed time to compare; a rescan's analysis time
 * or an import's date is not one, so those saves are linked by hand only. */
export function nearby(markers: Marker[], at: number, within = 2000) {
  const sorted = markers
    .filter((m) => m.source === "local_snapshot")
    .sort(byTime);
  const near = sorted.filter((m) => Math.abs(m.at - at) <= within);
  if (near.length) return { near };
  const before = sorted.filter((m) => m.at < at).at(-1),
    after = sorted.find((m) => m.at > at);
  return {
    near,
    before: before && { marker: before, ms: at - before.at },
    after: after && { marker: after, ms: after.at - at },
  };
}

/** The index of the save after (dir 1) or before (dir -1) the current one.
 * With nothing selected it starts at the first or last save. */
export function step(
  markers: Marker[],
  current: number | undefined,
  dir: 1 | -1,
) {
  if (!markers.length) return undefined;
  if (current == null) return dir > 0 ? 0 : markers.length - 1;
  return Math.min(markers.length - 1, Math.max(0, current + dir));
}

let issued = 0;

/** Numbers requests so that only the newest answer is used. Numbers rise
 * across every counter of the page and across page loads (they are at
 * least the clock in microseconds), because the native player outlives a
 * timeline: it ignores any number not above the last one it answered. */
export function sequence() {
  let last = 0;
  return {
    next: () =>
      (last = issued = Math.max(issued + 1, Math.floor(Date.now() * 1000))),
    current: (n: number) => n === last,
  };
}

/** Adds one page of the timeline to what is already loaded. */
export function merge(prev: Page | undefined, page: Page): Page {
  const tracks = new Map<string, Track>();
  for (const t of [...(prev?.tracks ?? []), ...page.tracks]) {
    const old = tracks.get(t.id);
    const gaps = [...(old?.gaps ?? []), ...t.gaps];
    tracks.set(t.id, {
      ...t,
      spans: union([...(old?.spans ?? []), ...t.spans]),
      gaps: gaps.filter(
        (g, i) =>
          gaps.findIndex(
            (o) =>
              o.start === g.start && o.end === g.end && o.reason === g.reason,
          ) === i,
      ),
    });
  }
  const renders = new Map(
    [...(prev?.renders ?? []), ...page.renders].map((r) => [r.job, r]),
  );
  return {
    markers: dedupe([...(prev?.markers ?? []), ...page.markers]),
    tracks: [...tracks.values()],
    renders: [...renders.values()],
    next: page.next,
  };
}

/** The source ranges a timelapse shows. Frames no further apart than twice
 * the typical step count as continuous; longer jumps were left out. */
export function included(frames: Frame[]): Range[] {
  const times = [...new Set(frames.map((f) => f.at))].sort((a, b) => a - b);
  if (!times.length) return [];
  const steps = times
    .slice(1)
    .map((t, i) => t - times[i])
    .sort((a, b) => a - b);
  const limit = 2 * (steps[Math.floor(steps.length / 2)] ?? 0);
  const out: Range[] = [];
  for (const t of times) {
    const last = out.at(-1);
    if (last && t - (last.end - 1) <= limit) last.end = t + 1;
    else out.push({ start: t, end: t + 1 });
  }
  return out;
}

/** The output frame on screen at an output position. */
export function frameAt(frames: Frame[], output: number) {
  let found: Frame | undefined;
  for (const f of frames)
    if (f.output <= output && (!found || f.output > found.output)) found = f;
  return found;
}

export type Entry =
  | { kind: "save"; at: number; marker: Marker }
  | { kind: "start" | "end"; at: number; track: Track }
  | { kind: "gap"; at: number; end: number; track: Track; reason: string };

/** Saves, window starts and ends and gaps in time order, for the list that
 * replaces the lanes on narrow screens and for screen readers. */
export function entries(markers: Marker[], tracks: Track[]): Entry[] {
  const list: Entry[] = markers.map((marker) => ({
    kind: "save",
    at: marker.at,
    marker,
  }));
  for (const track of tracks) {
    for (const s of union(track.spans))
      list.push(
        { kind: "start", at: s.start, track },
        { kind: "end", at: s.end, track },
      );
    for (const g of track.gaps)
      list.push({
        kind: "gap",
        at: g.start,
        end: g.end,
        track,
        reason: g.reason,
      });
  }
  const order = { end: 0, gap: 1, save: 2, start: 3 };
  return list.sort((a, b) => a.at - b.at || order[a.kind] - order[b.kind]);
}

/** The longest a recording may take to deliver its first picture. */
const FIRST_PICTURE = 5000;

/** The start of the next footage after an instant in any of `tracks`, so
 * the person can skip a gap themselves. Where the shown timelapse begins
 * with that scene, it is the timelapse's own first picture: the recording
 * starts a moment earlier, when only a single window could be played. */
export function nextScene(
  tracks: Track[],
  at: number,
  timelapse: Range[] = [],
) {
  const starts = tracks
    .flatMap(footage)
    .map((r) => r.start)
    .filter((t) => t > at);
  if (!starts.length) return undefined;
  const start = Math.min(...starts);
  const first = timelapse.find(
    (r) => r.end > start && r.start <= start + FIRST_PICTURE,
  );
  return first ? Math.max(start, first.start) : start;
}

/** A zoomed range of `size` ms centred on an instant, kept inside `whole`. */
export function around(at: number, whole: Range, size: number): Range {
  const width = Math.min(size, whole.end - whole.start);
  const start = Math.min(
    Math.max(whole.start, at - width / 2),
    whole.end - width,
  );
  return { start, end: start + width };
}

export const done = (state?: Render["state"]) =>
  state === "ready" || state === "failed" || state === "cancelled";

/** Updates a build's jobs from a status. A job the status no longer lists
 * as running has ended: it takes the last render's state if that names it,
 * otherwise it is dropped and the reloaded page shows it. `ended` asks for
 * that reload. */
export function follow(
  jobs: JobStatus[],
  status?: Pick<MediaStatus, "render" | "renders">,
) {
  const last = status?.render;
  const running = status?.renders ?? (last ? [last] : []);
  let ended = false;
  const next = jobs.flatMap((j) => {
    if (done(j.state)) return [j];
    const now =
      running.find((r) => r.job === j.job) ??
      (last?.job === j.job ? last : undefined);
    if (!now || done(now.state)) ended = true;
    return now ? [now] : [];
  });
  return { jobs: next, ended };
}
