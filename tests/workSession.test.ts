import { test, expect } from "vitest";
import { validateWorkSession } from "../packages/sdk/src/workSession.js";
import sample from "../fixtures/work-session/public.json" with { type: "json" };
test("consent scope is strict, aggregate-only cannot smuggle spans", () => {
  const read = (v: unknown) =>
    validateWorkSession(
      Buffer.from(typeof v === "string" ? v : JSON.stringify(v)),
    );
  expect(read(sample)).toEqual(sample);
  const { parts, restMs, ...minimal } = sample;
  expect(read(minimal)).toEqual(minimal);
  for (const extra of [
    { workMs: 1 },
    { restMs: 1 },
    { restMs: undefined },
    { parts: [["work", -1]] },
    { row: 3 },
    { active: 1 },
    { title: " " },
    { records: [] },
    { records: [...sample.records, ...sample.records] },
    { apps: ["file:///private"] },
    { path: "private" },
    { startedAt: 3 },
    { icons: [] },
  ])
    expect(() => read({ ...sample, ...extra })).toThrow();
  expect(() =>
    read('{"workMs":67000,' + JSON.stringify(sample).slice(1)),
  ).toThrow();
  expect(() => read(JSON.stringify(sample).replace("67000", "67e3"))).toThrow();
  expect(() => validateWorkSession(new Uint8Array(65537))).toThrow();
});

test("lineage indices cannot encode external references or cycles", () => {
  const records = [sample.records[0], sample.records[0].slice(0, -1) + "2"];
  const read = (basis: number[]) =>
    validateWorkSession(
      Buffer.from(JSON.stringify({ ...sample, records, basis })),
    );
  expect(read([1, -1]).basis).toEqual([1, -1]);
  for (const bad of [[1, 0], [0, -1], [2, -1], [-1], [-2, 0]])
    expect(() => read(bad)).toThrow();
});

test("legacy and expanded work sessions keep all saves in order", () => {
  const read = (size: number, basis?: number[]) => {
    const records = Array.from(
      { length: size },
      (_, i) => "work_00000000-0000-4000-a000-" + String(i).padStart(12, "0"),
    );
    return validateWorkSession(
      Buffer.from(JSON.stringify({ ...sample, records, basis })),
    );
  };
  for (const size of [1, 5, 32, 33, 100, 1024])
    expect(read(size).records).toHaveLength(size);
  const chain = Array.from({ length: 1024 }, (_, i) =>
    i === 1023 ? -1 : i + 1,
  );
  expect(read(1024, chain).basis).toEqual(chain);
  expect(
    read(
      1024,
      chain.map((_, i) => i - 1),
    ).basis?.at(-1),
  ).toBe(1022);
  expect(() => read(1025)).toThrow();
  expect(() => read(1024, [...chain, -1])).toThrow();
  expect(() => read(1024, chain.slice(1))).toThrow();
  for (const invalid of [0, 1023, 1024]) {
    chain[1023] = invalid;
    expect(() => read(1024, chain)).toThrow();
  }
});
