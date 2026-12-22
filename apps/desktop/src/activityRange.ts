import { t as localize, locale } from "./i18n.js";
import type { Row } from "./log.js";
import { activity, type Day, type Group } from "./workSummary.js";

export const periods = () =>
  [
    [0, localize("activityRange.allTime")],
    [1, localize("activityRange.today")],
    [7, localize("activityRange.last7Days")],
    [30, localize("activityRange.last30Days")],
  ] as const;
export type Period = ReturnType<typeof periods>[number][0];

export function localToday(date = new Date()) {
  return new Date(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()))
    .toISOString()
    .slice(0, 10);
}

type Breakdown = {
  format: string;
  saves: number;
  modified: number;
  changes: number;
  limits: string[];
};

// Count stable version IDs independently of the analyzer. Keep uncertain links
// visible in the save count without inventing an initial version or file.
export function storageActivity(days: readonly Day[]) {
  const files = new Set<string>();
  const limited = new Set<string>();
  const dates = new Set<string>();
  const formats = new Map<string, Breakdown>();
  let saves = 0,
    initial = 0,
    modified = 0,
    changes = 0;
  for (const day of days) {
    if (!day.day || day.source !== "observed") continue;
    for (const group of day.groups) {
      if (group.kind !== "baseline" && group.kind !== "save") continue;
      dates.add(day.day);
      const format = group.format ?? "";
      const part = formats.get(format) ?? {
        format,
        saves: 0,
        modified: 0,
        changes: 0,
        limits: [] as string[],
      };
      formats.set(format, part);
      part.saves += group.ids.length;
      saves += group.ids.length;
      changes += group.changes;
      part.changes += group.changes;
      if (group.status !== "unknown") files.add(group.file);
      if (group.status === "initial") initial += group.ids.length;
      if (group.status === "modified") {
        modified += group.ids.length;
        part.modified += group.ids.length;
        const reason =
          group.limit ||
          (!group.total && localize("activityRange.unknownBaseline"));
        if (reason) {
          limited.add(group.file);
          if (!part.limits.includes(reason)) part.limits.push(reason);
        }
      }
    }
  }
  return {
    days: dates.size,
    files: files.size,
    changes,
    saves,
    initial,
    modified,
    unknown: saves - initial - modified,
    limitedFiles: limited.size,
    formats: [...formats.values()].sort(
      (a, b) => b.saves - a.saves || a.format.localeCompare(b.format),
    ),
  };
}

// Shift calendar dates, never the saved observation offsets or elapsed hours.
export function activityRange(days: Day[], period: Period, today: string) {
  const end = Date.parse(today);
  const count = period || 7;
  const dates = Array.from({ length: count }, (_, i) =>
    new Date(end - (count - i - 1) * 86400000).toISOString().slice(0, 10),
  );
  const periodDays = period
    ? days.filter(({ day }) => day && day >= dates[0] && day <= today)
    : days;
  const totals = activity(periodDays);
  const stats = storageActivity(periodDays);
  const bars = dates.map((date) => ({
    date,
    saves: 0,
    changes: 0,
    days: [] as Day[],
  }));
  const byDate = new Map(bars.map((bar) => [bar.date, bar]));
  for (const day of periodDays) {
    const bar = day.day && byDate.get(day.day);
    if (bar) {
      bar.days.push(day);
      if (day.source === "observed") {
        bar.changes = day.changes;
        for (const group of day.groups)
          if (group.kind === "baseline" || group.kind === "save")
            bar.saves += group.ids.length;
      }
    }
  }
  return { periodDays, bars, totals, stats, saves: stats.saves };
}

const units = () => ({
  characters: localize("activityRange.characters"),
  layers: localize("activityRange.layers"),
  slides: localize("activityRange.slides"),
  worksheets: localize("activityRange.worksheets"),
  nodes: localize("activityRange.nodes"),
});

// A measured group has passed the summary reader's lineage, correction,
// unit, analyzer and date checks. Never reconstruct an absolute from a delta.
export function comparedValues(group: Group, current: Row, previous?: Row) {
  if (
    !group.total ||
    !previous ||
    current.previous !== previous.id ||
    previous.correction
  )
    return;
  const a = previous.record.observation,
    b = current.record.observation;
  if (a.format !== b.format) return;
  const unit = "unit" in group.total ? group.total.unit : "characters";
  if (unit === "composite") return;
  const before = a.metrics?.[unit],
    after = b.metrics?.[unit];
  if (
    before == null ||
    after == null ||
    !Number.isSafeInteger(before) ||
    !Number.isSafeInteger(after) ||
    before < 0 ||
    after < 0
  )
    return;
  const delta = b.changes;
  if (!delta) return;
  const net =
    unit === "characters"
      ? (delta.characters_added ?? NaN) - (delta.characters_removed ?? NaN)
      : delta[`${unit}_net_change`];
  if (after - before !== net) return;
  const suffix =
    unit === "characters"
      ? localize("activityRange.chars")
      : localize("affix.items");
  return {
    label: units()[unit],
    before: before.toLocaleString(locale()) + suffix,
    after: after.toLocaleString(locale()) + suffix,
  };
}
// Adapter for an album owned by the current device project. Only an explicit
// version FK is a link. Unlinked attachments never acquire one by date or name.
type Frame = {
  id: number;
  version: number | null;
  favorite: boolean;
  source: "observed" | "rescan" | "attached";
};
export type LocalAlbum = {
  project: string;
  enabled: boolean;
  items: readonly Frame[];
  open: (id: number) => void;
  favorite: (id: number) => void;
};
export function indexScenes(project: string, album?: LocalAlbum) {
  const links = new Map<number, Frame[]>();
  if (!album?.enabled || album.project !== project) return links;
  for (const item of album.items) {
    if (
      item.source === "attached" ||
      item.version == null ||
      item.version <= 0 ||
      !Number.isSafeInteger(item.version)
    )
      continue;
    const list = links.get(item.version) ?? [];
    list.push(item);
    links.set(item.version, list);
  }
  return links;
}
