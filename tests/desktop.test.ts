import { expect, test } from "vitest";
import { summary, visible, merge, type Row } from "../apps/desktop/src/log.js";
function entry(id: number, relative: string, n: number): Row {
  return {
    id,
    relative,
    record: {
      observed_at: "2026-12-14T09:00:00+07:00",
      observation: {
        source: "local_snapshot",
        state: "changed",
        changes: { characters_added: n, characters_removed: 0 },
      },
    },
  };
}
test("desktop_03 completed jobs replace pending rows", () => {
  const a = entry(1, "원고/a.docx", 0),
    b = entry(2, "원고/b.docx", 1);
  const rowsAfterTwoCompletedJobs = merge(
    { rows: [a], pending: 2 },
    { rows: [a, b], pending: 0 },
  );
  expect(rowsAfterTwoCompletedJobs.pending).toBe(0);
  expect(rowsAfterTwoCompletedJobs.rows).toHaveLength(2);
  expect(summary(a)).toBe("본문 변화 없음");
  expect(summary(b)).toBe("본문 1자 추가");
});
test("tree selection filters only descendants without changing observation", () => {
  const rows = [entry(1, "one/a.docx", 1), entry(2, "one-more/b.docx", 1)];
  expect(visible(rows, "one")).toEqual([rows[0]]);
  expect(visible(rows, "")).toHaveLength(2);
});
test("art_10 only displays measured changes", () => {
  const a = entry(1, "art.psd", 0);
  const read = (obs: object) =>
    summary({
      ...a,
      record: {
        observation: {
          format: "psd",
          source: "local_snapshot",
          state: "changed",
          ...obs,
        },
      },
    });
  expect(read({ metrics: { layers: 24 } })).toContain("레이어 24개");
  expect(read({ changes: { layers_net_change: 7 } })).toBe("레이어 +7개");
  expect(read({ changes: { layers_net_change: 0, mask_changed: true } })).toBe(
    "레이어 수 동일 · 마스크 변경",
  );
});

test("art_10 Krita reports the editor total even when the picture stayed the same", () => {
  const a = entry(1, "painting.kra", 0);
  const read = (obs: object) =>
    summary({
      ...a,
      record: {
        observation: {
          format: "kra",
          source: "local_snapshot",
          state: "changed",
          ...obs,
        },
      },
    });
  expect(
    read({
      metrics: { editor_seconds: 10800 },
      changes: { composite_changed: false },
    }),
  ).toBe("합성 이미지 동일 · 편집기 누계 3시간");
  expect(read({ metrics: { editor_seconds: 0 } })).toBe("편집기 누계 0초");
  expect(read({ changes: { composite_changed: true } })).toBe(
    "합성 이미지 변경",
  );
});

test("structured_11 hwpx shows the measured unit", () => {
  const row = entry(1, "work.hwpx", 0);
  expect(
    summary({
      ...row,
      record: {
        observation: {
          format: "hwpx",
          source: "local_snapshot",
          state: "baseline",
          metrics: { characters: 4 },
        },
      },
    }),
  ).toContain("본문 4자");
});

test("structured_11 xlsx shows the measured unit", () => {
  const row = entry(1, "work.xlsx", 0);
  expect(
    summary({
      ...row,
      record: {
        observation: {
          format: "xlsx",
          source: "local_snapshot",
          state: "baseline",
          metrics: { worksheets: 4 },
        },
      },
    }),
  ).toContain("워크시트 4개");
});

test("structured_11 tscn shows the measured unit", () => {
  const row = entry(1, "work.tscn", 0);
  expect(
    summary({
      ...row,
      record: {
        observation: {
          format: "tscn",
          source: "local_snapshot",
          state: "baseline",
          metrics: { nodes: 4 },
        },
      },
    }),
  ).toContain("노드 4개");
});
test("a move or local correction updates the same row without growing the log", () => {
  const first = { ...entry(2, "old/name.docx", 8), previous: 1, epoch: 5 };
  const moved = { ...first, currentRelative: "new/name.docx" };
  const corrected = {
    ...moved,
    previous: null,
    correction: "separated" as const,
  };
  let state = { rows: [first as Row], pending: 0 };
  for (const next of [moved, corrected, moved, first]) {
    state = merge(state, { rows: [next], pending: 0 });
    expect(state.rows).toEqual([next]);
  }
  expect(summary(corrected)).toContain("비교 미상");
  expect(visible([moved], "old")).toEqual([]);
  expect(visible([moved], "new")).toEqual([moved]);
  expect(visible([moved], "old", true)).toEqual([moved]);
});
test("late completion and a corrected measurement replace each row once", () => {
  const first = entry(11, "work/a.docx", 1),
    late = entry(10, "work/b.docx", 2);
  const corrected = entry(11, first.relative, 3);
  const state = merge(
    { pending: 2, rows: [first] },
    { pending: 0, rows: [first, late, corrected] },
  );
  expect(state.rows.map(summary)).toEqual(["본문 3자 추가", "본문 2자 추가"]);
  expect(
    merge(state, { pending: 1, rows: structuredClone(state.rows) }).rows,
  ).toBe(state.rows);
  expect(merge(state, { pending: 0, rows: [first, late] }).rows[0]).toEqual(
    first,
  );
});
