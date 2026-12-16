export type Frame = {
  id: number;
  favorite: boolean;
  palette: number[];
  source: "observed" | "rescan" | "attached";
  date: string;
  version: number | null;
};
export type Draft = { id: number; note: string; date: boolean };
export function suggest(items: Frame[]) {
  const change = (a: number[], b: number[]) =>
    a.reduce((sum, p, i) => sum + Math.abs(p - b[i]), 0);
  const ranked = items.map((s, i) => ({
    id: s.id,
    score:
      !i || i === items.length - 1
        ? Infinity
        : s.favorite
          ? 1e9
          : change(s.palette, items[i - 1].palette),
  }));
  const chosen = new Set(
    ranked
      .sort((a, b) => b.score - a.score)
      .filter((r, i) => i < 3 || r.score > 0)
      .slice(0, 6)
      .map((r) => r.id),
  );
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
