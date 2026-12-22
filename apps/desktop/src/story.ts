export type Frame = {
  id: number;
  favorite: boolean;
  palette: number[];
  source: "observed" | "rescan" | "attached";
  date: string;
  version: number | null;
  /** Composite regions changed since the previous frame, when known. */
  regions?: number;
};
export type Draft = { id: number; note: string; date: boolean };
// First, last and favourites first. Then the middle of an A→B→A return,
// since it is the only frame that shows B, then the largest palette
// changes. One small local change (a few regions, little palette change)
// keeps a place so a broad colour change cannot push it out.
export function suggest(items: Frame[]) {
  const change = (a: number[], b: number[]) =>
    a.reduce((sum, p, i) => sum + Math.abs(p - b[i]), 0);
  const last = items.length - 1;
  const ranked = items.map((s, i) => {
    const away = i ? change(s.palette, items[i - 1].palette) : 0;
    const back =
      i > 0 && i < last && away > 0
        ? change(items[i + 1].palette, items[i - 1].palette)
        : Infinity;
    return {
      id: s.id,
      local: (s.regions ?? 0) > 0,
      score:
        !i || i === last
          ? Infinity
          : s.favorite
            ? 1e9
            : back * 4 <= away
              ? 1e8 + away
              : away,
    };
  });
  const order = ranked
    .slice()
    .sort((a, b) => b.score - a.score)
    .filter((r, i) => i < 3 || r.score > 0 || r.local);
  const top = order.slice(0, 6);
  const small = order.find((r) => r.local && !top.includes(r));
  const weakest = top.findLastIndex((r) => r.score < 1e8);
  if (small && weakest >= 0 && !top.some((r) => r.local)) top[weakest] = small;
  const chosen = new Set(top.map((r) => r.id));
  return items
    .filter((s) => chosen.has(s.id))
    .map(({ id }) => ({ id, note: "", date: false }));
}
export function selected(
  items: Frame[],
  draft: Draft[],
  images: Map<number, string>,
  cover: number,
  pair: number[],
) {
  const frames = draft.map((d) => {
    const current = items.find((s) => s.id === d.id),
      image = images.get(d.id);
    if (!current || !image) throw Error("scene missing");
    return {
      image,
      source: current.source,
      note: d.note,
      date: d.date ? current.date : "",
    };
  });
  const pos = (id: number) => draft.findIndex((d) => d.id === id);
  const compare = pair.map(pos);
  return {
    frames,
    cover: pos(cover) < 0 ? frames.length - 1 : pos(cover),
    pair: compare.length === 2 && compare.every((i) => i >= 0) ? compare : [],
  };
}

import type { Row } from "./log.js";
export function matchingSave(row: Row, visible: ReadonlyMap<number, Row>) {
  const summary = row.detail_v2;
  if (
    !summary ||
    row.correction ||
    !row.previous ||
    summary.basis !== row.previous
  )
    return;
  for (const kind of ["same_file", "same_pixels", "same_body"] as const) {
    const target = summary.facts[kind];
    if (!Number.isSafeInteger(target) || target <= 0 || target >= row.previous)
      continue;
    let id: number = row.previous;
    while (id >= target) {
      const item = visible.get(id);
      if (!item || item.correction) return;
      if (id === target) return kind;
      if (!item.previous || item.previous >= id) return;
      id = item.previous;
    }
  }
}
