import { Ajv2020 } from "ajv/dist/2020.js";
import schema from "../../../contracts/app-session.schema.json" with { type: "json" };
import { parse } from "./raw.js";
type Span = [number, number];
export type AppSessionV1 = {
  schema: "app-session/1";
  scope: string;
  catalogRevision: number;
  observedUntilMs: number;
  endKnown: boolean;
  apps: {
    id: number;
    name: string;
    product: string | null;
    category: string;
    durationUnknown?: true;
    running: Span[];
    foreground: Span[];
  }[];
  gaps: {
    fromMs: number;
    toMs: number | null;
    channel: string;
    reason: string;
  }[];
  counts: { apps: number; running: number; foreground: number; gaps: number };
};
const check = new Ajv2020({
  strictTypes: false,
  ownProperties: true,
}).compile<AppSessionV1>(schema);
function requireValid(valid: boolean): asserts valid {
  if (!valid) throw Error("invalid");
}
export function validateAppSession(raw: Uint8Array): AppSessionV1 {
  requireValid(raw.length <= 1048576);
  const v = parse(new TextDecoder("utf-8", { fatal: true }).decode(raw));
  requireValid(check(v));
  const end = v.observedUntilMs;
  const ids = new Set<number>();
  const front: Span[] = [],
    both: Span[] = [],
    gaps: Span[] = [],
    all: Span[] = [];
  for (const g of v.gaps) {
    const b = g.toMs ?? end;
    if (g.toMs === null)
      requireValid(
        !v.endKnown &&
          g === v.gaps.at(-1) &&
          g.channel === "both" &&
          g.fromMs === end &&
          g.reason === "crash",
      );
    else requireValid(g.fromMs < b && b <= end);
    requireValid((gaps.at(-1)?.[1] ?? 0) <= g.fromMs);
    gaps.push([g.fromMs, b]);
    if (g.channel === "both") both.push([g.fromMs, b]);
  }
  requireValid(v.endKnown === (v.gaps.at(-1)?.toMs !== null));
  function ordered(list: Span[]) {
    let last = 0;
    for (const [a, b] of list) {
      requireValid(a >= last && a < b && b <= end);
      last = b;
    }
  }
  for (const a of v.apps) {
    requireValid(
      !ids.has(a.id) &&
        (a.durationUnknown === true) === (a.running.length === 0) &&
        a.name.trim() === a.name &&
        (a.product === null) === (a.category === "unknown"),
    );
    ids.add(a.id);
    ordered(a.running);
    ordered(a.foreground);
    let i = 0;
    for (const [start, stop] of a.foreground) {
      while (i < a.running.length && a.running[i][1] <= start) i++;
      requireValid(
        i < a.running.length &&
          a.running[i][0] <= start &&
          stop <= a.running[i][1],
      );
    }
    front.push(...a.foreground);
    all.push(...a.running);
  }
  const order = (a: Span, b: Span) => a[0] - b[0];
  ordered([...front, ...gaps].filter(([a, b]) => a < b).sort(order));
  let i = 0;
  for (const [a, b] of all.sort(order)) {
    while (i < both.length && both[i][1] <= a) i++;
    requireValid(i === both.length || b <= both[i][0]);
  }
  requireValid(
    v.counts.apps === ids.size &&
      v.counts.running === all.length &&
      v.counts.foreground === front.length &&
      v.counts.gaps === gaps.length,
  );
  return v;
}
export function checkCatalog(
  v: AppSessionV1,
  catalog: {
    revision: number;
    entries: { product: string; category: string; name: string }[];
  },
) {
  requireValid(catalog.revision === v.catalogRevision);
  for (const a of v.apps)
    if (a.product !== null)
      requireValid(
        catalog.entries.some(
          (e) =>
            e.product === a.product &&
            e.category === a.category &&
            e.name === a.name,
        ),
      );
}
