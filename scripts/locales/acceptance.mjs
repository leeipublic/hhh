// Exercise full, temporary catalogs. Never write to installed files or preferences.
import assert from "node:assert/strict";
import {
  existsSync,
  cpSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
  unlinkSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { buildCatalog } from "./build.mjs";

function trial(folder, tag) {
  const pack = JSON.parse(readFileSync(join(folder, "en.json"), "utf8"));
  Object.assign(pack, { tag, formatLocale: tag, name: "اختبار", dir: "rtl" });
  for (const [key, phrase] of Object.entries(pack.messages)) {
    const mark = (text) => `<b>${key}</b> ${"ت".repeat(48)} ${text}`;
    pack.messages[key] =
      typeof phrase === "string"
        ? mark(phrase)
        : Object.fromEntries(
            Object.entries(phrase).map(([kind, text]) => [kind, mark(text)]),
          );
  }
  return pack;
}

const tmp = mkdtempSync(join(tmpdir(), "hhh-locale-trial-"));
try {
  const common = join(tmp, "source");
  cpSync(new URL("../../apps/desktop/locales/", import.meta.url), common, {
    recursive: true,
  });

  const extension = new URL(
    "../../apps/desktop/src/online/locales/",
    import.meta.url,
  );
  const extra = existsSync(extension) ? join(tmp, "extra") : undefined;
  if (extra) cpSync(extension, extra, { recursive: true });

  const tag = Array.from({ length: 100 }, (_, i) => "ar-" + (900 + i)).find(
    (t) =>
      !existsSync(join(common, t + ".json")) &&
      (!extra || !existsSync(join(extra, t + ".json"))),
  );
  assert.ok(tag);
  const file = join(common, tag + ".json");
  const src = trial(common, tag);
  const build = async (step) => {
    const dir = join(tmp, step);
    mkdirSync(dir);
    const out = join(dir, "locales.ts");
    buildCatalog(common, out, extra, join(dir, "extra.ts"));
    return import(pathToFileURL(out));
  };
  const original = await build("original");
  writeFileSync(file, JSON.stringify(src));

  if (extra) {
    assert.equal((await build("only-common")).isLocale(tag), false);
    writeFileSync(
      join(extra, tag + ".json"),
      JSON.stringify(trial(extra, tag)),
    );
  }

  const { catalog, locales, isLocale } = await build("expanded");
  assert.equal(isLocale(tag), true);
  assert.equal(catalog[tag].dir, "rtl");
  assert.deepEqual(
    locales.filter((t) => t !== tag),
    original.locales,
  );
  for (const code of original.locales)
    assert.deepEqual(catalog[code], original.catalog[code]);
  const actual = { ...catalog[tag].messages };

  if (extra) {
    const extensionOutput = await import(
      pathToFileURL(join(tmp, "expanded", "extra.ts"))
    );
    assert.deepEqual(extensionOutput.locales, locales);
    const expected = trial(extra, tag).messages;
    for (const key of Object.keys(expected)) {
      if (!key.startsWith("local.")) continue;
      src.messages[key] = expected[key];
      delete expected[key];
    }
    assert.deepEqual(extensionOutput.catalog[tag].messages, expected);
    src.messages["edition.name"] =
      extensionOutput.catalog[tag].messages["edition.name"];
  }

  assert.deepEqual(actual, src.messages);
  delete src.messages["language.label"];
  writeFileSync(file, JSON.stringify(src));
  await assert.rejects(build("missing"), /language.label/);
  unlinkSync(file);
  const previous = await build("rollback");
  assert.equal(previous.isLocale(tag), false);
  assert.deepEqual(previous.catalog, original.catalog);
  console.log(
    `Passed addition, missing key and rollback for ${Object.keys(actual).length} messages (${tag})`,
  );
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
