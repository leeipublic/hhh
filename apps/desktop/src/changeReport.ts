export type Policy = { enabled: boolean; skip: boolean };
export type EventRow = {
  seq: number;
  path: string;
  from?: string;
  kind: string;
  at: number;
  before: string | null;
  after: string | null;
  delta: string | null;
  session?: string;
};
export type Report = {
  through?: number;
  mode?: "delta" | "full" | "page";
  policy: Policy;
  summary?: {
    at: number;
    complete: boolean;
    bytes: string;
    suggested: number;
    counts: { checked: number };
  };
  rows: EventRow[];
  totals: Record<string, number>;
  net: string;
  plus: string;
  minus: string;
};

export function mergeReport(base: Report, delta: Report): Report {
  if (delta.mode === "page") return { ...base, rows: delta.rows };
  if (
    delta.mode !== "delta" ||
    base.through === undefined ||
    delta.through === undefined
  )
    return delta;
  if (delta.through <= base.through) return base;
  const totals = { ...base.totals };
  for (const [k, v] of Object.entries(delta.totals))
    totals[k] = (totals[k] ?? 0) + v;
  const sum = (k: "net" | "plus" | "minus") =>
    String(BigInt(base[k]) + BigInt(delta[k]));
  const ids = new Set(delta.rows.map((r) => r.seq));
  return {
    ...delta,
    totals,
    net: sum("net"),
    plus: sum("plus"),
    minus: sum("minus"),
    rows: [...delta.rows, ...base.rows.filter((r) => !ids.has(r.seq))].slice(
      0,
      51,
    ),
  };
}
