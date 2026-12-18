import { expect, test } from "vitest";
import { summary } from "../apps/desktop/src/log.js";

// A file whose format is only detected, damaged or beyond the analysis limit
// is labelled as such, and no count from it is shown as a measured change.

const scene = (state: string, limits: string[], format = "rpp") => ({
  id: 1,
  relative: `test.${format}`,
  record: {
    observation: { source: "local_snapshot", format, state, limits },
  },
});

test("an unconfirmed format is never shown as an ordinary first save", () => {
  const unconfirmed = (state: string, ...more: string[]) =>
    summary(scene(state, ["format_unconfirmed", ...more]));
  expect(unconfirmed("baseline")).toBe("형식 미확인");
  expect(unconfirmed("changed")).toBe("파일 변경 · 형식 미확인");
  expect(unconfirmed("baseline", "limited")).toBe(
    "형식 미확인 · 분석 한도 초과",
  );
});

test("a manual link keeps the warning, and warned rows show no count", () => {
  const warnings = {
    format_unconfirmed: "형식 미확인",
    limited: "한도 초과",
    damaged: "손상",
  };
  for (const [limit, label] of Object.entries(warnings)) {
    const row = scene("changed", [limit], "tscn");
    Object.assign(row.record.observation, {
      changes: { nodes_net_change: 12 },
    });
    expect(summary(row)).toContain(label);
    expect(summary({ ...row, correction: "linked" })).toContain(label);
    expect(summary(row)).not.toContain("12");
  }
});
