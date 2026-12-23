import { expect, test } from "vitest";
import { summary, summaryDetail } from "../apps/desktop/src/log.js";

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

test("a work log badge replaces the state but never hides the detail", async () => {
  const { language, selectLanguage } =
    await import("../apps/desktop/src/i18n.js");
  const { locales } = await import("../apps/desktop/src/catalogRuntime.js");
  const saved = language();
  try {
    for (const tag of locales) {
      selectLanguage(tag);
      expect(summaryDetail(scene("baseline", []), "initial"), tag).toBe("");
      expect(summaryDetail(scene("changed", []), "modified"), tag).toBe("");
      expect(
        summaryDetail(scene("changed", ["format_unconfirmed"]), "modified"),
        tag,
      ).toBe(summary(scene("baseline", ["format_unconfirmed"])));
      const record = scene("baseline", [], "docx");
      const row = {
        ...record,
        record: {
          observation: {
            ...record.record.observation,
            metrics: { characters: 42 },
          },
        },
      };
      const detail = summaryDetail(row, "initial");
      expect(detail, tag).toContain("42");
      expect(summary(row), tag).toBe(
        summary(scene("baseline", [])) + " · " + detail,
      );
      if (tag === "ko") expect(detail).toBe("본문 42자");
      if (tag === "en") expect(detail).toBe("Text 42 chars");
    }
  } finally {
    selectLanguage(saved);
  }
});
