import { expect, test } from "vitest";
import {
  localDetailText,
  localVersionDetail,
  projectInspectionText,
  localFileText,
  summarize,
  type Observation,
} from "../apps/desktop/src/workSummary.js";
import type { Row } from "../apps/desktop/src/log.js";

function row(
  id: number,
  time: string | null,
  added = 1,
  removed = 0,
): Observation {
  return {
    project: "book",
    file: "main",
    branch: "draft",
    rule: "clusters-v1",
    epoch: 1,
    relative: "chapters/A.docx",
    id,
    seq: id,
    revision: 1,
    at: time && "2026-12-14T" + time + "+07:00",
    kind: id === 1 ? "baseline" : "save",
    comparison: id === 1 ? undefined : { basis: id - 1, added, removed },
  };
}
const base = row(1, "09:40:00");
const a = row(2, "09:42:00", 8);
const b = row(3, "09:45:00", 10);
const c = row(4, "09:49:59.999", 5);
const daily = (...rows: Observation[]) => summarize(rows, "book")[0];
test("group in observation order, count unique files and keep explicit zero", () => {
  const result = daily(c, b, base, a, b);
  expect(result.groups.map((g) => g.ids)).toEqual([[1], [2, 3, 4]]);
  expect(result.changedFiles).toBe(1);
  expect(result.total).toEqual({ added: 23, removed: 0, net: 23 });
  expect(daily(base, a, row(3, "09:43:00", 0, 8)).groups[1]).toMatchObject({
    ids: [2, 3],
    total: { added: 8, removed: 8, net: 0 },
  });
  expect(daily(base, row(2, "09:41:00", 0)).changedFiles).toBe(0);
});
test("five minutes exactly, clock reversal, midnight, resume and movement split groups", () => {
  for (const next of [
    row(3, "09:47:00"),
    row(3, "09:41:59"),
    { ...b, epoch: 2 },
    { ...b, relative: "chapter/B.docx" },
  ])
    expect(daily(base, a, next).groups.map((g) => g.ids)).toEqual([
      [1],
      [2],
      [3],
    ]);
  const midnight = summarize(
    [base, row(2, "23:59:59"), { ...b, at: "2026-12-15T00:00:00+07:00" }],
    "book",
  );
  expect(midnight.map((d) => d.day)).toEqual(["2026-12-14", "2026-12-15"]);
});
test("partial comparisons, stale rules and missing lineage never yield a fabricated sum", () => {
  for (const next of [
    { ...b, comparison: undefined },
    { ...b, branch: "other" },
    { ...b, rule: "other" },
    { ...b, comparison: { basis: 1, added: 3, removed: 0 } },
    { ...b, comparison: { basis: 2, added: -1, removed: 0 } },
  ]) {
    const result = daily(base, a, next);
    expect(result.total).toBeNull();
    expect(result.groups.at(-1)?.total).toBeNull();
  }
  expect(daily(base, a, c).total).toBeNull();
  expect(
    daily(
      base,
      a,
      b,
      { ...b, revision: 2, comparison: undefined },
      c,
    ).groups.at(-1)?.ids,
  ).toEqual([4]);
});
test("historical, undated, rescan, baseline and location events are not daily work", () => {
  for (const kind of ["historical", "baseline", "rescan", "move"] as const) {
    const result = daily(base, { ...a, kind });
    expect(result.changedFiles).toBe(0);
    expect(result.total).toBeNull();
  }
  for (const at of [null, "invalid", "2026-02-30T12:00:00Z"]) {
    const other = summarize([base, { ...a, at }], "book").at(-1)!;
    expect(other.day).toBeNull();
    expect(other.changedFiles).toBe(0);
    expect(other.total).toBeNull();
  }
});
test("project ownership, file identity, path boundaries and revision corrections are independent", () => {
  const other = {
    ...base,
    id: 3,
    seq: 3,
    file: "other",
    relative: "chapters-old/A.docx",
  };
  const edit = {
    ...row(4, "09:44:00"),
    file: other.file,
    relative: other.relative,
  };
  const rows = [
    base,
    a,
    other,
    edit,
    { ...a, project: "foreign", revision: 9 },
  ];
  expect(daily(...rows).changedFiles).toBe(2);
  expect(summarize(rows, "book", "chapters")[0].changedFiles).toBe(1);
  expect(summarize(rows, "book", "chapters/A.docx")[0].total?.added).toBe(8);
  const revised = { ...a, revision: 2, at: "2026-12-15T03:00:00+07:00" };
  expect(
    summarize([revised, ...rows], "book").map((d) => d.changedFiles),
  ).toEqual([1, 1]);
});
test("movement breaks a chain of saves without adding movement to activity", () => {
  const moved = { ...b, kind: "move" as const, relative: "later/A.docx" };
  const edit = {
    ...c,
    relative: moved.relative,
    comparison: { basis: a.id, added: 2, removed: 3 },
  };
  const day = daily(base, a, moved, edit);
  expect(day.groups.map((g) => g.ids)).toEqual([[1], [2], [3], [4]]);
  expect(day.total).toEqual({ added: 10, removed: 3, net: 7 });
  expect(
    summarize([base, a, moved, edit], "book", "later")[0].total?.added,
  ).toBe(2);
});

test("only compatible safe integer counts can form a group or a daily total", () => {
  const huge = row(2, "09:42:00", Number.MAX_SAFE_INTEGER);
  const result = daily(base, huge, b);
  expect(result.total).toBeNull();
  expect(result.groups.map((g) => g.ids)).toEqual([[1], [2], [3]]);
  for (const malformed of [
    { ...a, comparison: { basis: 1, added: 1, removed: undefined } as never },
    { ...a, epoch: 0 },
    { ...a, comparison: { basis: 1, unit: "composite", net: 0 } as const },
    {
      ...a,
      comparison: {
        basis: 1,
        unit: "layers",
        net: 0,
        changed: "false",
      } as never,
    },
  ]) {
    expect(daily(base, malformed).total).toBeNull();
    expect(daily(base, malformed).structures).toEqual([]);
  }
});
test("a mixed-rule day never adds separately confirmed incompatible deltas", () => {
  const other = { ...base, id: 4, seq: 4, file: "new", rule: "clusters-v2" };
  const save = { ...row(5, "09:45:00", 6), rule: other.rule, file: other.file };
  expect(daily(base, a, other, save)).toMatchObject({
    total: null,
    changes: 2,
    changedFiles: 2,
  });
});

// Local-only detail of other files. Moves stay apart from edits, regions are
// counts only, and unexpected values render nothing.
test("local file detail keeps moves, edits and regions apart", () => {
  const compared = (changes: Record<string, unknown>) =>
    localFileText({
      format: "txt",
      state: "compared",
      changes: changes as never,
    });
  expect(
    compared({
      characters_added: 0,
      characters_removed: 0,
      paragraph_moves: 1,
      paragraph_edits: 0,
    }),
  ).toBe("상세 비교 · 글자 +0 −0 · 문단 이동 1");
  expect(
    compared({
      text_identical: true,
      line_endings_changed: true,
      characters_added: 0,
      characters_removed: 0,
    }),
  ).toBe("상세 비교 · 줄바꿈만 변경");
  expect(compared({ identical: true, paragraph_moves: 0 })).toBe(
    "상세 비교 · 내용 동일",
  );
  expect(compared({ formatting_only: true, link_targets_changed: 1 })).toBe(
    "상세 비교 · 서식만 변경 · 링크 대상 변경 1",
  );
  expect(
    compared({ pixels_identical: false, tiles_changed: 3, tiles_total: 64 }),
  ).toBe("상세 비교 · 64개 구역 중 3개 변경");
  expect(
    compared({ pixels_identical: true, tiles_changed: 0, tiles_total: 64 }),
  ).toBe("상세 비교 · 픽셀 동일");
  expect(compared({ size_changed: true, pixels_identical: false })).toBe(
    "상세 비교 · 캔버스 크기 변경",
  );
  expect(compared({ paragraph_moves: -1, tiles_changed: "3" })).toBe("");
  expect(localFileText({ format: "md", state: "baseline", metrics: {} })).toBe(
    "상세 비교 · 기준 저장",
  );
  expect(
    localFileText({
      format: "png",
      state: "unavailable",
      reason: "animated_png",
    }),
  ).toBe("상세 비교 · 움직이는 PNG예요");
  expect(
    localFileText({ format: "svg", state: "unavailable", reason: "script" }),
  ).toBe("상세 비교 · 허용하지 않는 구성이 있어요");
  expect(localFileText(undefined)).toBe("");
});

test("image detail names changed regions but never marks a zero as changed", () => {
  const image = (format: string, local_changes: Row["local_changes"]) =>
    ({
      id: 1,
      relative: "a." + format,
      record: { observation: { format, source: "local_snapshot" } },
      local_changes,
    }) as unknown as Row;
  expect(
    localDetailText(
      image("psd", {
        composite_changed: true,
        tiles_changed: 3,
        tiles_total: 64,
      }),
    ),
  ).toBe("합성 이미지 변경 · 64개 구역 중 3개 변경");
  expect(
    localDetailText(
      image("psd", {
        composite_changed: false,
        tiles_changed: 0,
        tiles_total: 64,
      }),
    ),
  ).toBe("합성 이미지 동일");
  expect(
    localDetailText(image("kra", { tiles_changed: 1, tiles_total: 4 })),
  ).toBe("4개 구역 중 1개 변경");
  expect(
    localDetailText(image("kra", { tiles_changed: 0, tiles_total: 4 })),
  ).toBe("");
  expect(
    localDetailText(image("kra", { tiles_changed: 5, tiles_total: 4 })),
  ).toBe("");
});

test("a map must match the count, dimensions, order and exact baseline", async () => {
  const { regionLabel } = await import("../apps/desktop/src/workSummary.js");
  const grid = { columns: 2, rows: 2, changed: [3] };
  expect(regionLabel(grid, 4, 1)).toBe("4구역 중 오른쪽 아래 1곳 변경");
  expect(regionLabel(grid, 3, 1)).toBe("");
  expect(regionLabel({ ...grid, changed: [4] }, 4, 1)).toBe("");
  expect(regionLabel({ ...grid, changed: [2, 2] }, 4, 2)).toBe("");
});

test("show confirmed movement only on the compared document", () => {
  const row = {
    id: 2,
    previous: 1,
    record: { observation: { format: "docx", source: "local_snapshot" } },
    detail_v2: {
      basis: 1,
      state: "compared",
      facts: { paragraph_moves: 1, paragraph_edits: 0 },
    },
  } as unknown as Row;
  expect(localDetailText(row)).toBe("문단 1개 이동");
  row.previous = null;
  expect(localDetailText(row)).toBe("");
});

test("hidden layers can change while the composite stays the same", () => {
  const row = {
    id: 3,
    previous: 2,
    record: { observation: { format: "kra" } },
    detail_v2: {
      state: "compared",
      basis: 2,
      facts: { visibility_changes: 1 },
    },
  } as unknown as Row;
  expect(localDetailText(row)).toBe("레이어 표시 변경 1개");
});

test("document body edits are shown apart from moves only for the selected pair", () => {
  const facts = {
    paragraph_moves: 1,
    paragraph_edits: 1,
    edit_characters_added: 1,
    edit_characters_removed: 0,
  };
  const row = {
    id: 3,
    previous: 2,
    record: { observation: { format: "hwpx" } },
    detail_v2: { state: "compared", basis: 2, facts },
  } as unknown as Row;
  expect(localDetailText(row)).toBe(
    "문단 1개 이동 · 문단 1개 수정 · 이동 제외 +1자 −0자",
  );
  facts.edit_characters_added = 0;
  expect(localDetailText(row)).toContain("이동 제외 +0자 −0자");
  for (const bad of [-1, 0.5, 1000001, NaN]) {
    facts.edit_characters_added = bad;
    expect(localDetailText(row)).not.toContain("이동 제외");
  }
  facts.edit_characters_added = 1;
  row.previous = 1;
  expect(localDetailText(row)).toBe("");
});

test("only changed sheets with ambiguous rows identify address-based comparison", () => {
  const text = (address_compared_sheets: number, worksheets_changed = 1) =>
    localDetailText({
      record: { observation: { format: "xlsx" } },
      local_changes: { worksheets_changed, address_compared_sheets },
    } as unknown as Row);
  expect(text(1)).toContain("셀 주소 기준");
  expect(text(1, 2)).toContain("1개 시트는 셀 주소 기준");
  expect(text(1, 0)).toBe("");
  for (const invalid of [0, -1, 0.5, 2, 257, NaN]) {
    expect(text(invalid)).not.toContain("셀 주소 기준");
  }
});

test("private format summaries respect the selected comparison and never show opaque fields", () => {
  const row = {
    previous: 1,
    record: { observation: { format: "clip" } },
    detail_v2: {
      basis: 1,
      state: "compared",
      facts: {
        optional_format_clip: 1,
        optional_baseline: 0,
        optional_layer_rows: -2,
        optional_private: 100,
      },
    },
  } as unknown as Row;
  expect(localDetailText(row)).toBe("레이어 행 −2");
  row.previous = 3;
  expect(localDetailText(row)).toBe("");
  expect(
    localFileText({
      format: "gd",
      state: "compared",
      changes: { function_bodies_changed: 2, private: 42 },
    }),
  ).toContain("함수 본문 변경 2");
  expect(
    localFileText({
      format: "ase",
      state: "compared",
      changes: { frames: 2, linked_cels: 1 },
    }),
  ).toContain("프레임 +2");
  expect(
    localFileText({
      format: "hwp",
      state: "compared",
      changes: { characters: -3 },
    }),
  ).toContain("글자 −3");
  expect(
    localFileText({
      format: "tres",
      state: "compared",
      changes: { properties_changed: NaN },
    }),
  ).not.toContain("NaN");
});

test("project saves show measured edits without opaque container flags", () => {
  const summary = (format: string, facts: Record<string, number>) =>
    localDetailText({
      previous: 7,
      record: { observation: { format } },
      detail_v2: {
        basis: 7,
        state: "compared",
        facts: {
          ["optional_format_" + format]: 1,
          optional_baseline: 0,
          ...Object.fromEntries(
            Object.entries(facts).map(([k, v]) => ["optional_" + k, v]),
          ),
        },
      },
    } as unknown as Row);
  expect(
    summary("blend", {
      objects_moved: 1,
      object_blocks: 0,
      block_data_changed: 1,
    }),
  ).toBe("개체 이동 1");
  expect(
    summary("blend", { vertex_groups_changed: 2, vertex_group_size: 16 }),
  ).toBe("정점 묶음 변경 2 (최대 16개씩)");
  expect(summary("blend", { vertex_groups_changed: 2 })).toBe(
    "정점 묶음 변경 2",
  );
  expect(
    summary("blend", { vertices: 0, faces: 0, block_data_changed: 1 }),
  ).toBe("측정 항목 변화 없음");
  expect(
    summary("clip", {
      layers: 0,
      layers_added: 1,
      layers_removed: 1,
      opacity_changes: 1,
      layer_rows: 2,
    }),
  ).toBe("레이어 +1 −1 · 불투명도 변경 1");
  expect(
    summary("prproj", {
      video_duration_ms: -1250,
      clips_moved: 1,
      project_xml_changed: 1,
    }),
  ).toBe("영상 클립 길이 합 −1.25초 · 클립 이동 1");
  expect(
    summary("ai", {
      painted_paths: 0,
      path_paint_changes: 2,
      stream_data_changed: 1,
    }),
  ).toBe("경로 채색 변경 2");
  expect(
    summary("dwg", { cad_lines: 0, radii_changed: 1, sections_changed: 2 }),
  ).toBe("반지름 변경 1");
  expect(summary("clip", { layer_reorders: 1 })).toBe("레이어 순서 변경 1");
  expect(
    summary("ai", { ai_layer_name_differences: 1, ai_subpath_differences: 2 }),
  ).toBe("레이어 이름 차이 1 · 하위 경로 차이 2");
  expect(
    summary("prproj", {
      timeline_video_tracks: 1,
      track_mutes: 1,
      track_locks: 1,
    }),
  ).toBe("영상 트랙 +1 · 트랙 음소거 변경 1 · 트랙 잠금 변경 1");
  expect(summary("prproj", { clips_added: 1, clips_removed: 1 })).toBe(
    "클립 추가 1 · 클립 삭제 1",
  );
  expect(summary("dwg", { cad_lines: 1, cad_circles: -1 })).toBe(
    "선 +1 · 원 −1",
  );
});

test("manual project totals never claim a baseline was saved", () => {
  expect(
    projectInspectionText("dwg", {
      cad_lines: 3,
      cad_circles: 1,
      nonempty_sections: 4,
    }),
  ).toBe("선 3 · 원 1");
  expect(projectInspectionText("blend", { vertices: 8, faces: 6 })).toBe(
    "정점 8 · 면 6",
  );
  expect(
    projectInspectionText("prproj", {
      timeline_video: 2,
      video_duration_ms: 1250,
    }),
  ).toBe("영상 클립 2 · 영상 클립 길이 합 1.25초");
  expect(projectInspectionText("psd", { layers: 4 })).toBe("");
  expect(projectInspectionText("dwg", { nonempty_sections: 4 })).toBe("");
});

test("show local style and scene changes without counting cell or node additions", () => {
  function detail(format: string, local_changes: object) {
    return localDetailText({
      previous: 1,
      record: { observation: { format } },
      local_changes,
    } as unknown as Row);
  }
  expect(detail("xlsx", { style_table_changed: 1 })).toContain(
    "스타일 표 변경",
  );
  expect(detail("tscn", { nodes_repositioned: 1 })).toContain("노드 이동");
  expect(detail("tscn", { nodes_repositioned: 0 })).toBe("");
});

test("only a matching successful local baseline qualifies a version-only save", () => {
  const limits = ["baseline", "unsupported", "format_unconfirmed"];
  const observation = {
    format: "dwg",
    state: "baseline",
    source: "local_snapshot",
    limits,
  };
  const facts = {
    optional_format_dwg: 1,
    optional_baseline: 1,
    optional_cad_lines: 4,
  };
  const detail = {
    basis: null,
    source: "live" as const,
    state: "baseline" as const,
    revision: 0,
    facts,
  };
  const row: Row = {
    id: 1,
    relative: "scene.dwg",
    record: { observation },
    detail_v2: detail,
  };
  expect(localVersionDetail(row)).toBe("기준 저장 · 선 4");
  const rescan: Row = {
    ...row,
    record: { observation: { ...observation, source: "rescan" } },
    detail_v2: { ...detail, source: "rescan" },
  };
  expect(localVersionDetail(rescan)).toBe("기준 저장 · 선 4");
  const invalid: Row[] = [
    { ...rescan, detail_v2: detail },
    { ...row, previous: 1 },
    { ...row, correction: "linked" },
    { ...row, detail_v2: undefined },
    { ...row, detail_v2: { ...detail, basis: 2 } },
    { ...row, detail_v2: { ...detail, state: "partial" } },
    {
      ...row,
      detail_v2: { ...detail, facts: { ...facts, optional_format_dwg: 0 } },
    },
    {
      ...row,
      detail_v2: { ...detail, facts: { ...facts, optional_unavailable: 1 } },
    },
    { ...row, record: { observation: { ...observation, state: "changed" } } },
    {
      ...row,
      record: { observation: { ...observation, source: "historical_import" } },
    },
    ...["limited", "damaged", "encrypted", "gap"].map((limit) => ({
      ...row,
      record: { observation: { ...observation, limits: [...limits, limit] } },
    })),
  ];
  for (const other of invalid) expect(localVersionDetail(other)).toBe("");
});
