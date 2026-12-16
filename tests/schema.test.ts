import { expect, test } from "vitest";
import {
  validateRecord,
  validatePublication,
  getCapabilities,
} from "../packages/sdk/src/index.js";
const observation = {
  source: "local_snapshot",
  format: "docx",
  state: "changed",
  changes: { characters_added: 1, characters_removed: 0 },
  limits: ["local_comparison"],
};
const record = {
  schema_version: "1.0",
  analyzer: { id: "hhh.docx", version: "1.0.0" },
  observation,
};
const reject = validateRecord;
test("schema_00 rejects nested filenames without stripping them", () => {
  const withNestedFilename = {
    ...record,
    observation: {
      ...observation,
      changes: { ...observation.changes, filename: "private.docx" },
    },
  };
  expect(reject(withNestedFilename).status).toBe(422);
  expect(validateRecord(record)).toEqual({ status: 200, value: record });
  expect(getCapabilities().formats).toHaveProperty("tscn");
});
test("publication limits count extended graphemes, not code units", () => {
  const label = "👩‍👧".repeat(80);
  const publish = (work_label: string) =>
    validatePublication(
      JSON.stringify({ record, presentation: { work_label } }),
    ).status;
  expect(publish(label)).toBe(200);
  expect(publish(label + "a")).toBe(422);
});
test("reject malformed, duplicate and lossy input", () => {
  const raw = JSON.stringify(record);
  for (const value of [
    raw.replace('"format"', '"fo\\u0072mat":"docx","format"'),
    raw.replace(":1,", ":1.000000000000000000000001,"),
    raw + "{}",
    "/* */" + raw,
    raw.replace("docx", "docx\\n"),
  ]) {
    expect(validateRecord(value).status).toBe(422);
  }
});
test("reject objects that JSON.stringify would silently modify", () => {
  const hidden = Object.assign(["local_comparison"], {
    filename: "private.docx",
  });
  const custom = {
    filename: "private.docx",
    toJSON() {
      return { characters_added: 1 };
    },
  };
  for (const extra of [
    { limits: hidden },
    { changes: custom },
    { changes: { characters_added: new Number(2) } },
  ]) {
    expect(
      validateRecord({ ...record, observation: { ...observation, ...extra } })
        .status,
    ).toBe(422);
  }
});
test("an unknown extension is waiting for support", () => {
  expect(
    validateRecord({
      ...record,
      analyzer: { id: "hhh.odt", version: "1.0.0" },
      observation: { ...observation, format: "odt" },
    }),
  ).toEqual({ status: 422, code: "unsupported" });
});
test("unconfirmed formats cannot claim content metrics", () => {
  expect(
    validateRecord({
      ...record,
      observation: {
        ...observation,
        limits: ["local_comparison", "format_unconfirmed"],
      },
    }).status,
  ).toBe(422);
});
