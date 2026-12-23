// Only direct child files enter a catalog. Browser input never becomes a path.
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

function check(ok, where, reason) {
  if (!ok) throw new Error(where + ": " + reason);
}
const record = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
function parse(file, source) {
  const data = JSON.parse(source);
  // JSON.parse accepts duplicate properties, including escaped spellings.
  function visit(node) {
    if (ts.isObjectLiteralExpression(node)) {
      const names = new Set();
      for (const { name } of node.properties) {
        check(!names.has(name.text), file, "duplicate property " + name.text);
        names.add(name.text);
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(ts.parseJsonText(file, source));
  return data;
}

function signature(value, where) {
  check(
    // A counter or particle can be absent in another language.
    typeof value === "string" &&
      (value.trim() ||
        (value === "" && /(?:^| )(?:local\.)?affix\.[a-zA-Z]+$/.test(where))),
    where,
    "empty or invalid message",
  );
  const names = [];
  const rest = value.replace(/\{([A-Za-z_][A-Za-z0-9_]*)\}/g, (_, name) => {
    names.push(name);
    return "";
  });
  check(!/[{}]/.test(rest), where, "invalid substitution");
  return names.sort().join(",");
}
function contract(value, where) {
  if (typeof value === "string") return "text:" + signature(value, where);
  check(
    record(value) && Object.hasOwn(value, "other"),
    where,
    "plural requires other",
  );
  const args = signature(value.other, where);
  for (const [form, text] of Object.entries(value)) {
    check(
      /^(zero|one|two|few|many|other)$/.test(form),
      where,
      "unknown plural category " + form,
    );
    check(
      signature(text, where) === args,
      where,
      "inconsistent plural arguments",
    );
  }
  return "plural:" + args;
}
function tag(value) {
  return (
    typeof value === "string" &&
    /^[a-z]{2,3}(-[A-Z][a-z]{3})?(-[A-Z]{2}|-\d{3})?$/.test(value) &&
    Intl.getCanonicalLocales(value)[0] === value
  );
}
function validate(data, file) {
  check(record(data), file, "expected object");
  const allowed = ["version", "tag", "name", "dir", "formatLocale", "messages"];
  for (const field of Object.keys(data))
    check(allowed.includes(field), file, "unknown field " + field);
  check(data.version === 1, file, "unsupported version");
  check(
    tag(data.tag) && file === data.tag + ".json",
    file,
    "invalid or mismatched tag",
  );
  check(
    typeof data.name === "string" && data.name.trim(),
    file,
    "invalid name",
  );
  check(data.dir === "ltr" || data.dir === "rtl", file, "invalid dir");
  check(
    tag(data.formatLocale) &&
      new Intl.Locale(data.formatLocale).language ===
        new Intl.Locale(data.tag).language,
    file,
    "invalid formatLocale",
  );
  check(
    record(data.messages) && Object.keys(data.messages).length > 0,
    file,
    "missing messages",
  );
  for (const [key, value] of Object.entries(data.messages)) {
    check(
      /^[a-z][a-zA-Z0-9]*(\.[a-zA-Z][a-zA-Z0-9]*)+$/.test(key) &&
        !key
          .split(".")
          .some((part) => part === "constructor" || part === "prototype"),
      file,
      "invalid key " + key,
    );
    contract(value, file + " " + key);
  }
}

function readDirectory(root) {
  const packs = new Map();
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    const file = entry.name;
    if (!file.endsWith(".json")) continue;
    check(entry.isFile(), file, "expected regular file");
    const data = parse(file, readFileSync(join(root, file), "utf8"));
    validate(data, file);
    packs.set(data.tag, data);
  }
  return packs;
}

// Drafts may contain a subset of keys. They must never be bundled, offered
// in the picker or used as a fallback for a published language.
function checkDrafts(root, reference) {
  const folder = join(root, "drafts");
  const info = lstatSync(folder, { throwIfNoEntry: false });
  if (!info) return;
  check(info.isDirectory(), folder, "expected a regular directory");
  for (const { tag, messages } of readDirectory(folder).values()) {
    for (const [key, value] of Object.entries(messages)) {
      const where = "drafts/" + tag + ".json " + key;
      check(Object.hasOwn(reference, key), where, "unknown key");
      check(
        contract(value, where) === contract(reference[key], key),
        where,
        "message kind or arguments differ",
      );
    }
  }
}

function readPacks(root) {
  const packs = readDirectory(root);
  for (const name of ["ko", "en"])
    check(packs.has(name), root, "missing " + name + ".json");
  const tags = [
    "ko",
    "en",
    ...[...packs.keys()].filter((t) => t !== "ko" && t !== "en").sort(),
  ];
  const reference = packs.get("en").messages;
  checkDrafts(root, reference);
  for (const lang of tags) {
    const { messages } = packs.get(lang);
    for (const key of new Set([
      ...Object.keys(reference),
      ...Object.keys(messages),
    ])) {
      const where = lang + ".json " + key;
      check(
        Object.hasOwn(reference, key) && Object.hasOwn(messages, key),
        where,
        "missing or extra key",
      );
      check(
        contract(messages[key], where) === contract(reference[key], key),
        where,
        "message kind or arguments differ",
      );
    }
  }
  return packs;
}
export function buildCatalog(root, out, extensionRoot, extensionOut) {
  const packs = readPacks(root);
  if (extensionRoot) {
    const extra = readPacks(extensionRoot);
    for (const [tag, pack] of packs) {
      if (!extra.has(tag)) {
        packs.delete(tag);
        continue;
      }
      const other = extra.get(tag);
      // Local screens need their edition-specific text even when the extension
      // is not loaded. Only the edition name can replace an existing message.
      for (const key of Object.keys(other.messages)) {
        if (!key.startsWith("local.")) continue;
        check(!Object.hasOwn(pack.messages, key), tag, "duplicate key " + key);
        pack.messages[key] = other.messages[key];
        delete other.messages[key];
      }
      if (Object.hasOwn(other.messages, "edition.name")) {
        check(
          typeof other.messages["edition.name"] === "string" &&
            signature(other.messages["edition.name"], tag) === "",
          tag,
          "invalid edition name",
        );
        pack.messages["edition.name"] = other.messages["edition.name"];
      }
      for (const prop of ["formatLocale", "dir", "name"])
        check(other[prop] === pack[prop], tag, "inconsistent " + prop);
    }
    for (const tag of extra.keys()) if (!packs.has(tag)) extra.delete(tag);
    emit(extra, extensionOut);
  }
  emit(packs, out);
}
function emit(packs, out) {
  const tags = [
    "ko",
    "en",
    ...[...packs.keys()].filter((t) => t !== "ko" && t !== "en").sort(),
  ];
  if (!out) return;
  const ordered = Object.fromEntries(tags.map((t) => [t, packs.get(t)]));
  // Share one validated schema. Inferring literal types for every translation
  // exceeds TypeScript's declaration limit in larger editions (TS7056).
  const fields = Object.entries(ordered.en.messages).map(
    ([key, phrase]) =>
      "  readonly " +
      JSON.stringify(key) +
      ": " +
      (typeof phrase === "string" ? "string" : "Plural") +
      ";",
  );
  const code = [
    "// Generated from validated locale files. Do not edit.",
    "export const locales = " + JSON.stringify(tags) + " as const;",
    "export type Locale = typeof locales[number];",
    "type Plural = { readonly other: string } & Readonly<Partial<Record<Intl.LDMLPluralRule, string>>>;",
    "type Messages = {",
    ...fields,
    "};",
    "export type Key = keyof Messages;",
    "type Pack<T extends Locale> = { readonly version: 1; readonly tag: T; readonly name: string; readonly dir: 'ltr' | 'rtl'; readonly formatLocale: string; readonly messages: Messages };",
    "export const catalog: { readonly [T in Locale]: Pack<T> } = " +
      JSON.stringify(ordered, null, 2) +
      ";",
    "export function isLocale(value: unknown): value is Locale { return typeof value === 'string' && Object.hasOwn(catalog,value); }",
    "",
  ].join("\n");
  try {
    if (readFileSync(out, "utf8") === code) return;
  } catch (e) {
    if (e.code !== "ENOENT") throw e;
  }
  mkdirSync(dirname(out), { recursive: true });
  const temp = out + "." + process.pid + ".tmp";
  writeFileSync(temp, code, { flag: "wx" });
  renameSync(temp, out);
}

export function generate(checkOnly = false) {
  const root = fileURLToPath(new URL("../../apps/desktop/", import.meta.url));
  const extra = join(root, "src/online/locales");
  buildCatalog(
    join(root, "locales"),
    checkOnly ? undefined : join(root, "src/generated/locales.ts"),
    existsSync(extra) ? extra : undefined,
    checkOnly ? undefined : join(root, "src/online/generated/locales.ts"),
  );
}
if (import.meta.main) generate(process.argv.includes("--check"));
