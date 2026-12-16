import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { strictEqual } from "node:assert";
test("preserve all 15 historical contract inputs byte for byte", () => {
  const pinned = JSON.parse(
    readFileSync("contracts/compat-sha256.json", "utf8"),
  );
  strictEqual(Object.keys(pinned).length, 15);
  for (const [path, digest] of Object.entries(pinned)) {
    strictEqual(
      createHash("sha256").update(readFileSync(path)).digest("hex"),
      digest,
      path,
    );
  }
});
