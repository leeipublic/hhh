// Audit candidates, including dynamic expressions that must be reviewed in context.
// Run with source files as arguments. This never rewrites application code.
import ts from "typescript";
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
const variables = (value) => value?.match(/\{\w+\}/g)?.sort() ?? [];
export function inventory(file, source) {
  const rows = [];
  function add(line, kind, ko, en, issue) {
    const names = variables(ko);
    if (!issue && (!ko || !en)) issue = "missing translation";
    if (!issue && String(names) !== String(variables(en)))
      issue = "different variables";
    const digest = createHash("sha256")
      .update(JSON.stringify([ko, en]))
      .digest("hex");
    rows.push({ file, line, kind, ko, en, variables: names, digest, issue });
  }
  if (!/\.tsx?$/.test(file)) {
    for (const [index, line] of source.split("\n").entries()) {
      for (const match of line.matchAll(/data-ko="([^"]*)"[^>]*>([^<]*)</g))
        add(index + 1, "markup", match[1], match[2]);
      for (const match of line.matchAll(/data-ko-label="([^"]*)"/g))
        add(
          index + 1,
          "aria",
          match[1],
          line.match(/aria-label="([^"]*)"/)?.[1],
          "check accessible name",
        );
      if (
        (file.endsWith(".rs") && /[가-힣]/.test(line)) ||
        (file.endsWith(".css") && /\bcontent:\s*["']/.test(line))
      )
        add(index + 1, "literal", line.trim(), null, "inspect in context");
    }
    return rows;
  }
  const ast = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const value = (node) =>
    node && (ts.isStringLiteralLike(node) ? node.text : node.getText(ast));
  function visit(node) {
    const line = ast.getLineAndCharacterOfPosition(node.getStart(ast)).line + 1;
    const pair = (kind, a, b) =>
      add(
        line,
        kind,
        value(a),
        value(b),
        a && b && (!ts.isStringLiteralLike(a) || !ts.isStringLiteralLike(b))
          ? "dynamic"
          : undefined,
      );
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression)) {
      const name = node.expression.text;
      if (["tr", "t", "wording", "quantity"].includes(name)) {
        const offset = ["quantity", "wording"].includes(name) ? 1 : 0;
        pair(name, node.arguments[offset], node.arguments[offset + 1]);
        return;
      }
    }
    if (
      ts.isArrayLiteralExpression(node) &&
      node.elements.length === 2 &&
      node.elements.every(ts.isStringLiteralLike) &&
      /[가-힣]/.test(node.elements[0].text)
    ) {
      pair("tuple", ...node.elements);
      return;
    }
    if (ts.isPropertyAssignment(node) && value(node.name) === "ko") {
      const other = node.parent.properties.find(
        (item) => value(item.name) === "en",
      );
      if (other) {
        pair("object", node.initializer, other.initializer);
        return;
      }
    }
    if (
      ts.isConditionalExpression(node) &&
      ts.isStringLiteralLike(node.whenTrue) &&
      ts.isStringLiteralLike(node.whenFalse)
    ) {
      const a = node.whenTrue,
        b = node.whenFalse;
      if (/[가-힣]/.test(a.text) && /[가-힣]/.test(b.text)) {
        for (const option of [a, b])
          add(line, "condition", option.text, null, "inspect in context");
        return;
      }
      if (/[가-힣]/.test(a.text + b.text)) {
        pair("condition", ...(/[가-힣]/.test(a.text) ? [a, b] : [b, a]));
        return;
      }
    }
    if (
      ts.isJsxText(node) ||
      (ts.isJsxAttribute(node) &&
        node.initializer &&
        ts.isStringLiteralLike(node.initializer))
    ) {
      const text = ts.isJsxText(node) ? node.text : node.initializer.text;
      if (/[a-z가-힣]/i.test(text))
        add(line, "jsx", text, null, "inspect in context");
    }
    ts.forEachChild(node, visit);
  }
  visit(ast);
  return rows;
}
if (import.meta.main)
  for (const file of process.argv.slice(2)) {
    for (const item of inventory(file, readFileSync(file, "utf8")))
      console.log(JSON.stringify(item));
  }
