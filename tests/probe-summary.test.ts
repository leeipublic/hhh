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

test("recording details preserve quantities, mask changes and the original Korean and English labels", async () => {
  const { language, selectLanguage } =
    await import("../apps/desktop/src/i18n.js");
  const { locales } = await import("../apps/desktop/src/catalogRuntime.js");
  const saved = language();
  try {
    for (const tag of locales) {
      selectLanguage(tag);
      const delta = (n: number) =>
        summaryDetail(
          {
            ...scene("changed", [], "psd"),
            record: {
              observation: {
                ...scene("changed", [], "psd").record.observation,
                changes: { layers_net_change: n, mask_changed: true },
              },
            },
          },
          "recording",
        );
      for (const n of [-23, 23]) {
        expect(delta(n), tag).toContain("23");
        expect(delta(n), tag).not.toMatch(/\$1|\{\w+\}/);
      }
      const text = summaryDetail(
        {
          ...scene("changed", [], "docx"),
          record: {
            observation: {
              ...scene("changed", [], "docx").record.observation,
              changes: { characters_added: 3, characters_removed: 2 },
            },
          },
        },
        "recording",
      );
      expect(text, tag).toContain("3");
      expect(text, tag).toContain("2");
      if (tag === "ko") {
        expect(delta(-23)).toBe("레이어 23개 감소 · 마스크 변경");
        expect(delta(23)).toBe("레이어 23개 추가 · 마스크 변경");
        expect(text).toBe("글자 3자 추가 · 2자 삭제");
      }
      if (tag === "en") expect(delta(-23)).toBe("Layers -23 · Mask changed");
    }
  } finally {
    selectLanguage(saved);
  }
});

test("a text change is one localized message with three independent measurements", async () => {
  const { language, selectLanguage } =
    await import("../apps/desktop/src/i18n.js");
  const { locales } = await import("../apps/desktop/src/catalogRuntime.js");
  const { formatChange } = await import("../apps/desktop/src/workSummary.js");
  const old = language();
  try {
    for (const tag of locales) {
      selectLanguage(tag);
      const text = formatChange({ added: 15, removed: 4, net: 11 });
      for (const value of ["15", "4", "+11"])
        expect(text, tag).toContain(value);
      expect(text, tag).not.toMatch(/[$?{}]/);
      if (tag === "ko")
        expect(text).toBe("본문 15자 추가 · 4자 삭제 · 순증감 +11자");
      if (tag === "en")
        expect(text).toBe(
          "Text 15 chars added · 4 chars deleted · Net +11 chars",
        );
    }
  } finally {
    selectLanguage(old);
  }
});

test("a saved version and its analysis limits are independent", () => {
  for (const format of [
    "dwg",
    "blend",
    "rpp",
    "ai",
    "clip",
    "prproj",
    "docx",
    "xlsx",
    "pptx",
    "hwpx",
    "kra",
  ]) {
    const limits = ["unsupported", "format_unconfirmed"];
    expect(summary(scene("baseline", [...limits, "baseline"], format))).toBe(
      "첫 저장본 · 내부 구조 미확인",
    );
    expect(summary(scene("changed", limits, format))).toBe(
      "파일 변경 · 내부 구조 미확인",
    );
    expect(summaryDetail(scene("baseline", limits, format), "initial")).toBe(
      "내부 구조 미확인",
    );
    expect(
      summary(
        scene(
          "baseline",
          ["encrypted", "format_unconfirmed", "baseline"],
          format,
        ),
      ),
    ).toBe("첫 저장본 · 암호화된 파일");
  }
});
