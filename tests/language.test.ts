import { expect, test } from "vitest";
import { readFileSync, readdirSync } from "node:fs";
import ts from "typescript";
import {
  preferredLanguage,
  selectLanguage,
  quantity,
} from "../apps/desktop/src/i18n.js";

test("explicit preference overrides system language and invalid preferences fall back", () => {
  expect(preferredLanguage(null, "ko-KR")).toBe("ko");
  expect(preferredLanguage("en", "ko")).toBe("en");
  expect(preferredLanguage("ko", "en-US")).toBe("ko");
  expect(preferredLanguage("invalid", "ja-JP")).toBe("en");
  expect(preferredLanguage(null, "fr-FR")).toBe("en");
});

test("format counts in the chosen language", () => {
  try {
    selectLanguage("en");
    expect(quantity(1, "개", "file")).toBe("1 file");
    expect(quantity(1000, "개", "file")).toBe("1,000 files");
  } finally {
    selectLanguage("ko");
  }
  expect(quantity(1, "개", "file")).toBe("1개");
});

// `{ ko: "…", en: "…" }` pairs a label the same way `tr` does.
function pairedProperty(node: ts.Node) {
  const property = node.parent;
  if (
    !ts.isPropertyAssignment(property) ||
    property.initializer !== node ||
    property.name.getText() !== "ko"
  )
    return false;
  return property.parent.properties.some(
    (other) =>
      ts.isPropertyAssignment(other) &&
      other.name.getText() === "en" &&
      ts.isStringLiteralLike(other.initializer),
  );
}

test("desktop copy has paired translations and no untranslated Korean literals", () => {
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
        const count = { tr: 2, wording: 3 }[call];
        if (count && node.arguments.length !== count)
          issues.push(name + " missing language");
      }
      if (
        ts.isStringLiteralLike(node) ||
        ts.isTemplateLiteralToken(node) ||
        ts.isJsxText(node)
      ) {
        const text = node.text.trim();
        if (
          /[가-힣]/.test(text) &&
          text !== "한국어" &&
          !pairedProperty(node)
        ) {
          // Korean comes before its English: first in `tr`, after the unit
          // in `quantity` and after the key in `wording`.
          const korean = { tr: 0, quantity: 1, wording: 1 } as const;
          const pair = ts.findAncestor(
            node,
            (ancestor): ancestor is ts.CallExpression =>
              ts.isCallExpression(ancestor) &&
              Object.hasOwn(korean, ancestor.expression.getText()),
          );
          const call = pair?.expression.getText() as keyof typeof korean;
          if (!pair || node.end > pair.arguments[korean[call]].end)
            issues.push(name + " " + text);
        }
      }
      ts.forEachChild(node, check);
    }
    check(source);
  }
  expect(issues).toEqual([]);
});
