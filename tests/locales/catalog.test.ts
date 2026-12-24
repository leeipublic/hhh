import { expect, test } from "vitest";
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
  unlinkSync,
  symlinkSync,
  lstatSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";

// Import the actual generator once. Each case still reads a fresh directory snapshot.
const { buildCatalog } = await import(
  new URL("../../scripts/locales/build.mjs", import.meta.url).href
);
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
    const build = () => buildCatalog(root, out);
    if (error) expect(build).toThrow(error);
    else build();
  }
  try {
    write("ko");
    write("en");
    run();
    const original = readFileSync(out, "utf8");
    const folder = join(root, "drafts");
    mkdirSync(folder);
    const draft = join(folder, "ja.json");
    const partial = {
      ...pack("ja"),
      messages: { "file.open": "{name}を開く" },
    };
    writeFileSync(draft, JSON.stringify(partial));
    run();
    expect(readFileSync(out, "utf8")).toBe(original);
    writeFileSync(draft, JSON.stringify(partial).replace("{name}", "{bad}"));
    run(/file.open/);
    expect(readFileSync(out, "utf8")).toBe(original);
    unlinkSync(draft);
    writeFileSync(file("ja"), JSON.stringify(partial));
    run(/file.count/);
    unlinkSync(file("ja"));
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
    try {
      symlinkSync(file("en"), file("es"));
    } catch (error) {
      // A standard Windows account may not have file symlink privileges.
      // A real NTFS junction has the same Dirent type for the catalog reader.
      if (
        process.platform !== "win32" ||
        (error as NodeJS.ErrnoException).code !== "EPERM"
      )
        throw error;
      symlinkSync(folder, file("es"), "junction");
    }
    expect(lstatSync(file("es")).isSymbolicLink()).toBe(true);
    run(/regular file/);
    unlinkSync(file("es"));
    run();
    expect(readFileSync(out, "utf8")).toBe(original);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}, 15000);

test("only a matching pair can activate a language when an edition has extra copy", () => {
  const root = mkdtempSync(join(tmpdir(), "edition-locale-"));
  try {
    const result = spawnSync(
      process.execPath,
      [
        "--input-type=module",
        "-e",
        `
 import {buildCatalog} from "./scripts/locales/build.mjs";
 import {mkdirSync,writeFileSync,readFileSync} from "node:fs";
 import {join} from "node:path";
 import assert from "node:assert/strict";
 const root=process.argv[1], common=join(root,'common'), extra=join(root,'extra'),out=join(root,"locales.ts"), ext=join(root,"own.ts");
 for(const dir of [common,extra])mkdirSync(dir);
 function put(dir,tag,name=tag){
   const data={version:1,dir:'ltr',name,tag,formatLocale:tag,messages:{"edition.name":dir===common?"Shared":"Extension",[dir===common?"home.title":"other.title"]:tag}};
   if(dir===extra)data.messages["local.panel.title"]=tag+" local";
   writeFileSync(join(dir,tag+".json"),JSON.stringify(data));
 }
 for(const dir of [common,extra])for(const tag of ["ko","en"])put(dir,tag);
 put(common,"ja");put(extra,"fr");
 buildCatalog(common,out,extra,ext);
 for(const file of [out,ext])assert.doesNotMatch(readFileSync(file,'utf8'),/"ja"|"fr"/);
 put(extra,"ja","wrong");
 assert.throws(()=>buildCatalog(common,out,extra,ext),/inconsistent name/);
 put(extra,"ja");buildCatalog(common,out,extra,ext);
 for(const file of [out,ext])assert.match(readFileSync(file,'utf8'),/"ja"/);
 assert.match(readFileSync(out,'utf8'),/Extension/);
 assert.doesNotMatch(readFileSync(out,'utf8'),/other.title/);
 assert.match(readFileSync(out,'utf8'),/"local.panel.title": "ja local"/);
 assert.doesNotMatch(readFileSync(ext,'utf8'),/local.panel.title/);
 for(const tag of ["ko","en","ja"]){
   const file=join(common,tag+".json"), data=JSON.parse(readFileSync(file));
   data.messages["local.panel.title"]="conflict";
   writeFileSync(file,JSON.stringify(data));
 }
 assert.throws(()=>buildCatalog(common,out,extra,ext),/local.panel.title/);
 `,
        root,
      ],
      { encoding: "utf8" },
    );
    expect(result.status, result.stderr).toBe(0);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("TypeScript declarations stay independent of translated text and catalog size per language", async () => {
  const { default: ts } = await import("typescript");
  const root = mkdtempSync(join(tmpdir(), "locale-types-"));
  try {
    const out = join(root, "catalog.ts");
    for (const tag of [
      "ko",
      "en",
      "ja",
      "fr",
      "es",
      "it",
      "zh-Hans",
      "yue-Hant",
    ]) {
      const pack = {
        version: 1,
        tag,
        name: tag,
        formatLocale: tag,
        dir: "ltr",
        messages: { "example.copy": "TRANSLATED_COPY".repeat(100) },
      };
      writeFileSync(join(root, tag + ".json"), JSON.stringify(pack));
    }
    buildCatalog(root, out);
    const program = ts.createProgram([out], {
      declaration: true,
      emitDeclarationOnly: true,
      types: [],
      noLib: true,
    });
    const result = program.emit();
    expect(result.diagnostics.map((d) => d.code)).toEqual([]);
    const declaration = readFileSync(join(root, "catalog.d.ts"), "utf8");
    expect(declaration).toContain("example.copy");
    expect(declaration).not.toContain("TRANSLATED_COPY");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
