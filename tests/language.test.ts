import { locales, matchDevice } from "../apps/desktop/src/catalogRuntime.js";
import { expect, test } from "vitest";
import { readFileSync, readdirSync } from "node:fs";
import ts from "typescript";
import {
  preferredLanguage,
  selectLanguage,
  t,
} from "../apps/desktop/src/i18n.js";

test("explicit preference overrides system language and invalid preferences fall back", () => {
  expect(preferredLanguage(null, "ko-KR")).toBe("ko");
  expect(preferredLanguage("en", "ko")).toBe("en");
  expect(preferredLanguage("ko", "en-US")).toBe("ko");
  for (const tag of locales) {
    expect(preferredLanguage("invalid", tag)).toBe(tag);
    expect(preferredLanguage(tag, "ko-KR")).toBe(tag);
  }
  expect(preferredLanguage(null, "und")).toBe("en");
  expect(matchDevice("fr-FR", ["ko", "en"])).toBe("en");
});

test("format counts in the chosen language", () => {
  try {
    selectLanguage("en");
    expect(t("counts.files", { count: 1 })).toBe("1 file");
    expect(t("counts.files", { count: 1000 })).toBe("1,000 files");
  } finally {
    selectLanguage("ko");
  }
  expect(t("counts.files", { count: 1 })).toBe("1개");
});

test("desktop copy uses catalog keys and has no inline bilingual calls", () => {
  const folder = new URL("../apps/desktop/src/", import.meta.url);
  const issues: string[] = [];
  for (const name of readdirSync(folder).filter((n) => /\.tsx?$/.test(n))) {
    const source = ts.createSourceFile(
      name,
      readFileSync(new URL(name, folder), "utf8"),
      ts.ScriptTarget.Latest,
      true,
    );
    function check(node: ts.Node) {
      if (ts.isCallExpression(node)) {
        const call = node.expression.getText();
        if (call === "tr" || call === "quantity")
          issues.push(name + " legacy translation");
        if (call === "wording" && node.arguments.length !== 1)
          issues.push(name + " missing slot key");
      }
      if (
        ts.isStringLiteralLike(node) ||
        ts.isTemplateLiteralToken(node) ||
        ts.isJsxText(node)
      ) {
        const text = node.text.trim();
        // Edition identifiers are also checked by the edition parity contract.
        if (
          name === "edition.ts" &&
          ts.isPropertyAssignment(node.parent) &&
          node.parent.name.getText() === "ko"
        )
          return;
        if (/[가-힣]/.test(text)) issues.push(name + " " + text);
      }
      ts.forEachChild(node, check);
    }
    check(source);
  }
  expect(issues).toEqual([]);
});

test("the label in the catalog follows the current language despite failed persistence", async () => {
  const api = await import("../apps/desktop/src/i18n.js");
  const before = api.language();
  try {
    expect(api.selectLanguage("en")).toBe(false);
    expect(api.t("language.label")).toBe("Language");
    expect(api.selectLanguage("ko")).toBe(false);
    expect(api.t("language.label")).toBe("언어");
  } finally {
    api.selectLanguage(before);
  }
});

test("file and journal count messages preserve the entire phrase", async () => {
  const { language, t } = await import("../apps/desktop/src/i18n.js");
  const before = language();
  try {
    selectLanguage("ko");
    expect(t("import.files", { count: 1000 })).toBe("파일 1,000개 가져오기");
    expect(t("changes.removed", { count: 2 })).toBe("2자 삭제");
    selectLanguage("en");
    expect(t("import.files", { count: 1 })).toBe("Import 1 file");
    expect(t("import.files", { count: 0 })).toBe("Import 0 files");
    expect(t("changes.removed", { count: 2 })).toBe("2 characters deleted");
  } finally {
    selectLanguage(before);
  }
});
