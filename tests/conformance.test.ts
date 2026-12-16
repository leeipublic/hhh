import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { validatePublication } from "../packages/sdk/src/index.js";

type Case = {
  name: string;
  expected: "accepted" | "invalid" | "unsupported" | "too_large";
  raw: string;
};

const fixture = (name: string) =>
  readFileSync(
    new URL("../fixtures/contracts/" + name, import.meta.url),
    "utf8",
  );

const approved = fixture("approved-docx.json");
const limit = 128 * 1024;
const atLimit = approved + " ".repeat(limit - Buffer.byteLength(approved));
const vectors: (Omit<Case, "raw"> & ({ body: unknown } | { raw: string }))[] =
  JSON.parse(fixture("cases.json"));
const cases: Case[] = [
  { name: "service.md DOCX", expected: "accepted", raw: approved },
  ...vectors.map((item) => ({
    name: item.name,
    expected: item.expected,
    raw: "raw" in item ? item.raw : JSON.stringify(item.body),
  })),
  { name: "128 KiB UTF-8", expected: "accepted", raw: atLimit },
  { name: "128 KiB + 1 byte", expected: "too_large", raw: atLimit + " " },
];

// Pass the original bytes to the local validator. Parsing here would lose duplicate keys.
test.each(cases)("C00 $name", async ({ raw, expected }) => {
  const sdk = validatePublication(raw);
  if (expected === "accepted") {
    expect(sdk).toMatchObject({ status: 200 });
    if (sdk.status === 200) expect(sdk.value).toStrictEqual(JSON.parse(raw));
    return;
  }
  const status = expected === "too_large" ? 413 : 422;
  expect(sdk).toMatchObject({ status, code: expected });
  expect(JSON.stringify(sdk)).not.toContain("PRIVATE_SENTINEL");
});
