import type { LocalChoice, Session } from "./log.js";
export type Policy = { enabled: boolean; skip: boolean };
export type EventRow = {
  seq: number;
  source?: "live" | "rescan";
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
  after?: number | null;
  local?: LocalChoice;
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

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error("index_report");
}
const natural = (n: unknown) =>
  typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
const amount = (v: unknown, signed = false) =>
  typeof v === "string" &&
  v.length <= 40 &&
  (signed ? /^-?\d+$/ : /^\d+$/).test(v);
const record = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const strings = (v: unknown) =>
  Array.isArray(v) && v.every((x) => typeof x === "string");
const counts = (v: unknown) => record(v) && Object.values(v).every(natural);
const kinds = ["added", "changed", "deleted", "moved", "unknown"];

// IPC values arrive without TypeScript's guarantees. Reject a bad snapshot
// before any part of it reaches the UI or becomes the next delta cursor.
export function checkedReport(v: Report): Report {
  check(
    typeof v?.policy?.enabled === "boolean" &&
      typeof v.policy.skip === "boolean",
  );
  check(
    amount(v.plus) &&
      amount(v.minus) &&
      amount(v.net, true) &&
      BigInt(v.plus) - BigInt(v.minus) === BigInt(v.net),
  );
  check(
    counts(v.totals) && Object.keys(v.totals).every((k) => kinds.includes(k)),
  );
  check(
    v.mode === undefined ||
      (["full", "delta", "page"].includes(v.mode) && natural(v.through)),
  );
  check(v.through === undefined || natural(v.through));
  if (v.mode === "delta") check(natural(v.after) && v.after! <= v.through!);
  const s = v.summary;
  if (s != null)
    check(
      natural(s.at) &&
        natural(s.counts?.checked) &&
        typeof s.complete === "boolean" &&
        amount(s.bytes) &&
        natural(s.suggested),
    );
  if (v.local !== undefined) {
    check(strings(v.local?.formats));
    const c = v.local.candidates;
    check(
      c === undefined ||
        (Array.isArray(c) &&
          c.every(
            (x) =>
              typeof x?.folder === "string" &&
              counts(x.counts) &&
              strings(x.examples),
          )),
    );
  }
  check(Array.isArray(v.rows) && v.rows.length <= 51);
  let last = Infinity;
  for (const row of v.rows) {
    check(
      natural(row?.seq) &&
        row.seq > 0 &&
        row.seq < last &&
        row.seq <= (v.through ?? Infinity) &&
        natural(row.at) &&
        typeof row.path === "string" &&
        kinds.includes(row.kind) &&
        (row.from == null || typeof row.from === "string") &&
        (row.session == null || typeof row.session === "string") &&
        (row.before === null || amount(row.before)) &&
        (row.after === null || amount(row.after)) &&
        (row.delta === null || amount(row.delta, true)),
    );
    last = row.seq;
  }
  return v;
}
export function checkedHistory(rows: Session[], project: string) {
  check(
    Array.isArray(rows) &&
      rows.every(
        (s) =>
          typeof s?.id === "string" &&
          typeof s.project === "string" &&
          (s.title == null || typeof s.title === "string") &&
          Array.isArray(s.parts) &&
          s.parts.every((p) => natural(p?.at)),
      ),
  );
  return rows.filter((s) => s.project === project);
}

export function mergeReport(base: Report, delta: Report): Report {
  if (delta.mode === "page") {
    check(delta.through === base.through);
    return { ...base, rows: delta.rows };
  }
  if (delta.mode !== "delta") return delta;
  const start = base.through;
  check(start !== undefined && delta.through !== undefined);
  if (delta.through <= start) return base;
  // Rows are capped. Their IDs alone cannot prove that totals cover
  // exactly the interval following the last accepted snapshot.
  check(
    delta.after === start &&
      delta.rows.every((row) => row.seq > start && row.seq <= delta.through!),
  );
  const totals = { ...base.totals };
  for (const [k, v] of Object.entries(delta.totals))
    totals[k] = (totals[k] ?? 0) + v;
  const sum = (k: "net" | "plus" | "minus") =>
    String(BigInt(base[k]) + BigInt(delta[k]));
  check(counts(totals));
  return {
    ...delta,
    totals,
    net: sum("net"),
    plus: sum("plus"),
    minus: sum("minus"),
    rows: [...delta.rows, ...base.rows].slice(0, 51),
  };
}
