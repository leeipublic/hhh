import { expect, test } from "vitest";
import {
  mkdtempSync,
  readFileSync,
  writeFileSync,
  unlinkSync,
  symlinkSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";

test("catalog generation discovers files, rejects invalid or ambiguous translations and preserves the last successful build", () => {
  const root = mkdtempSync(join(tmpdir(), "catalog-"));
  const out = join(root, "catalog.ts");
  const file = (tag: string) => join(root, tag + ".json");
  const pack = (tag: string) => ({
    version: 1,
    tag,
    name: tag,
    dir: "ltr",
    formatLocale: tag,
    messages: {
      "file.open": "Open {name}",
      "file.count": { other: "{count} files" },
    },
  });
  const write = (tag: string) =>
    writeFileSync(file(tag), JSON.stringify(pack(tag)));
  function run(error?: RegExp) {
    const result = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "-e",
        'import {buildCatalog} from "./scripts/locales/build.mjs"; buildCatalog(process.argv[1],process.argv[2])',
        root,
        out,
      ],
      { encoding: "utf8" },
    );
    if (error) {
      expect(result.status).not.toBe(0);
      expect(result.stderr).toMatch(error);
    } else expect(result.status, result.stderr).toBe(0);
  }
  try {
    write("ko");
    write("en");
    run();
    const original = readFileSync(out, "utf8");
    write("yue-Hant");
    run();
    const expanded = readFileSync(out, "utf8");
    expect(expanded).toContain("yue-Hant");
    const sample = JSON.stringify(pack("yue-Hant"));
    for (const [input, error] of [
      [sample.replace('"version":1', '"version":1,"version":1'), /duplicate/],
      [sample.replace("file.open", "file.paste"), /file.open/],
      [sample.replace("{name}", "{person}"), /file.open/],
      [sample.replace("other", "one"), /other/],
      [sample.replace("yue-Hant", "ko"), /tag/],
      [sample.replace("ltr", "vertical"), /dir/],
    ] as const) {
      writeFileSync(file("yue-Hant"), input);
      run(error);
      expect(readFileSync(out, "utf8")).toBe(expanded);
    }
    unlinkSync(file("yue-Hant"));
    symlinkSync(file("en"), file("es"));
    run(/regular file/);
    unlinkSync(file("es"));
    run();
    expect(readFileSync(out, "utf8")).toBe(original);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}, 15000);
