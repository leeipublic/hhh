import { test } from "node:test";
import assert from "node:assert/strict";
import { inventory } from "./inventory.mjs";
test("report missing pairs and changed substitutions with a source location", () => {
  const result = inventory(
    "dialog.tsx",
    'tr("열기","Open");\ntr("삭제");\ntr("{count}개","{n} files");',
  );
  assert.equal(result[0].ko, "열기");
  assert.equal(result[0].en, "Open");
  assert.deepEqual(
    result.filter((row) => row.issue).map(({ line, issue }) => [line, issue]),
    [
      [2, "missing translation"],
      [3, "different variables"],
    ],
  );
});
