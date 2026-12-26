import {
  activityRange,
  comparedValues,
  indexScenes,
  type LocalAlbum,
} from "../apps/desktop/src/activityRange.js";
import { linkedDays } from "../apps/desktop/src/workSummary.js";
import type { Row } from "../apps/desktop/src/log.js";
import { test, expect } from "vitest";

function save(id: number, at: string, delta: number, count: number): Row {
  return {
    id,
    epoch: 1,
    previous: id > 1 ? id - 1 : null,
    relative: "file.docx",
    record: {
      analyzer: { id: "hhh.docx", version: "1.0.0" },
      observed_at: at,
      observation: {
        source: "local_snapshot",
        format: "docx",
        state: id > 1 ? "changed" : "baseline",
        metrics: { characters: count },
        limits: [id > 1 ? "local_comparison" : "baseline"],
        changes:
          id > 1
            ? {
                characters_added: Math.max(delta, 0),
                characters_removed: Math.max(-delta, 0),
              }
            : undefined,
      },
    },
  };
}
test("periods use saved calendar dates across offset and year boundaries; changed files are unique", () => {
  const first = save(1, "2026-12-31T23:54:00+09:00", 0, 20);
  const add = save(2, "2026-12-31T23:57:00+09:00", 8, 28);
  const undo = save(3, "2027-01-01T00:01:00-07:00", -8, 20);
  const same = save(4, "2027-01-01T00:02:00-07:00", 0, 20);
  const unknown = save(5, "invalid", 1, 21);
  const days = linkedDays([first, add, undo, same, unknown], "p");
  const week = activityRange(days, 7, "2027-01-01");
  expect(week.totals).toEqual({ days: 2, files: 1, changes: 2 });
  expect(week.saves).toBe(4);
  expect(week.bars.map((bar) => bar.changes)).toEqual([0, 0, 0, 0, 0, 1, 1]);
  const today = activityRange(days, 1, "2027-01-01");
  expect(today.periodDays[0].groups[0]).toMatchObject({
    ids: [3, 4],
    changes: 1,
  });
  expect(today.totals.changes).toBe(1);
  expect(activityRange(days, 30, "2027-01-01").bars[0].date).toBe("2026-12-03");
  expect(
    activityRange(days, 0, "2027-01-01").periodDays.at(-1)?.day,
  ).toBeNull();
  expect(activityRange(days, 1, "2027-01-02").periodDays).toHaveLength(0);
  undo.correction = "separated";
  expect(
    activityRange(linkedDays([first, add, undo, same], "p"), 7, "2027-01-01")
      .totals.changes,
  ).toBe(1);
});
test("the before value requires a measured direct predecessor and consistent absolute values", () => {
  const base = save(1, "2026-12-14T11:00:00Z", 0, 0),
    next = save(2, "2026-12-14T12:00:00Z", 8, 8);
  const pair = () =>
    comparedValues(linkedDays([base, next], "p")[0].groups.at(-1)!, next, base);
  expect(pair()).toEqual({
    label: "본문 글자 수",
    before: "0자",
    after: "8자",
  });
  base.record.observation.metrics = undefined;
  expect(pair()).toBeUndefined();
  base.record.observation.metrics = { characters: 1 };
  expect(pair()).toBeUndefined();
  base.record.observation.metrics = { characters: 0 };
  base.record.analyzer!.version = "old";
  expect(pair()).toBeUndefined();
  base.record.analyzer!.version = "1.0.0";
  next.correction = "linked";
  expect(pair()).toBeUndefined();
});
for (const [format, unit, label] of [
  ["psd", "layers", "레이어 수"],
  ["tscn", "nodes", "노드 수"],
  ["pptx", "slides", "슬라이드 수"],
  ["xlsx", "worksheets", "워크시트 수"],
] as const) {
  test(format + " uses its own measured absolute count", () => {
    const rows = [
      save(1, "2026-12-14T11:00:00Z", 0, 0),
      save(2, "2026-12-14T11:02:00Z", 0, 0),
    ];
    for (const row of rows) {
      row.record.analyzer!.id = "hhh." + format;
      Object.assign(row.record.observation, {
        format,
        metrics: { [unit]: row.id },
        changes: row.id === 2 ? { [unit + "_net_change"]: 1 } : undefined,
      });
    }
    const group = linkedDays(rows, "p")[0].groups.at(-1)!;
    expect(comparedValues(group, rows[1], rows[0])).toEqual({
      label,
      before: "1개",
      after: "2개",
    });
    rows[1].record.observation.metrics = undefined;
    expect(comparedValues(group, rows[1], rows[0])).toBeUndefined();
  });
}
test("only the enabled local album's explicit version foreign keys link to a device row", () => {
  const album: LocalAlbum = {
    project: "p",
    enabled: true,
    open: () => {},
    favorite: () => {},
    items: [
      { id: 3, version: 10, source: "observed", favorite: true },
      { id: 4, version: null, source: "attached", favorite: false },
      { id: 5, version: 10, source: "attached", favorite: true },
    ],
  };
  expect(indexScenes("p", album).get(10)).toEqual([album.items[0]]);
  expect(indexScenes("q", album).size).toBe(0);
  expect(indexScenes("p", { ...album, enabled: false }).size).toBe(0);
  expect(indexScenes("p").size).toBe(0);
});

function series(format: string, index: number, delta?: object): Row[] {
  return [1, 2, 3].map((n) => {
    const row = save(n, "2026-12-15T08:0" + n + ":00+07:00", 0, 0);
    row.relative = "작업 " + index + "." + format;
    row.id = n + index * 3;
    row.previous = n === 1 ? null : row.id - 1;
    row.record.analyzer!.id = "hhh." + format;
    Object.assign(row.record.observation, {
      format,
      metrics: undefined,
      limits: [
        ...(delta ? [] : ["unsupported", "format_unconfirmed"]),
        ...(n === 1 ? ["baseline"] : delta ? ["local_comparison"] : []),
      ],
      changes: n === 1 ? undefined : delta,
    });
    return row;
  });
}
function rangeOf(rows: Row[]) {
  return activityRange(linkedDays(rows, "p"), 7, "2026-12-15");
}

test("13 formats with two revisions each distinguish saved, changed and measured versions", () => {
  const rows = [
    ...series("docx", 0, { characters_added: 3, characters_removed: 0 }),
    ...series("hwpx", 1, { characters_added: 3, characters_removed: 0 }),
    ...series("kra", 2, { composite_changed: true }),
    ...series("tscn", 3, { nodes_net_change: 1 }),
    ...series("xlsx", 4, { worksheets_net_change: 0 }),
    ...series("pptx", 5, { slides_net_change: 0 }),
    ...series("psd", 6, { layers_net_change: 0 }),
    ...["ai", "clip", "dwg", "blend", "prproj", "rpp"].flatMap((format, i) =>
      series(format, i + 7),
    ),
  ];
  const result = rangeOf([...rows.reverse(), ...rows]);
  expect(result.stats).toMatchObject({
    days: 1,
    files: 13,
    saves: 39,
    initial: 13,
    modified: 26,
    changes: 8,
    unknown: 0,
    limitedFiles: 6,
  });
  expect(result.stats.formats).toHaveLength(13);
  expect(
    result.stats.formats.find((item) => item.format === "dwg"),
  ).toMatchObject({
    saves: 3,
    modified: 2,
    changes: 0,
    limits: ["내부 구조 미확인"],
  });
  expect(result.bars.at(-1)).toMatchObject({ saves: 39, changes: 8 });
});

test("a baseline is activity, a move is not a new save, and an unsafe basis stays unclassified", () => {
  const rows = series("ai", 0);
  expect(rangeOf(rows.slice(0, 1)).stats).toMatchObject({
    files: 1,
    days: 1,
    initial: 1,
    modified: 0,
    changes: 0,
  });
  rows[0].currentRelative = "다른 이름.ai";
  rows[1].relative = "다른 이름.ai";
  rows[2].previous = 999;
  const scan = { ...structuredClone(rows[0]), id: 7 };
  scan.record.observation.source = "rescan";
  scan.record.analyzed_at = scan.record.observed_at;
  const history = { ...structuredClone(scan), id: 8 };
  history.record.observation.source = "historical_import";
  expect(rangeOf([...rows, scan, history]).stats).toMatchObject({
    saves: 3,
    initial: 1,
    files: 1,
    modified: 1,
    unknown: 1,
    changes: 0,
  });
  rows[1].correction = "linked";
  expect(rangeOf(rows).stats).toMatchObject({ modified: 0, unknown: 2 });
});

for (const [format, metric, detail] of [
  [
    "xlsx",
    "worksheets",
    { worksheets_changed: 1, cell_values_changed: 2, formulas_changed: 1 },
  ],
  ["pptx", "slides", { slides_with_changed_text_runs: 1 }],
  ["psd", "layers", { composite_changed: true }],
] as const) {
  test(
    format +
      " counts at most one measured change per save at equal structure count",
    () => {
      const rows = series(format, 0, { [metric + "_net_change"]: 0 });
      expect(rangeOf(rows).stats).toMatchObject({
        saves: 3,
        modified: 2,
        changes: 0,
      });
      for (const row of rows) row.local_changes = detail;
      expect(rangeOf(rows).stats).toMatchObject({
        saves: 3,
        modified: 2,
        changes: 2,
      });
      rows[1].correction = "separated";
      rows[2].local_changes = {
        composite_changed: "yes",
        cell_values_changed: -1,
      } as never;
      expect(rangeOf(rows).stats.changes).toBe(0);
    },
  );
}
