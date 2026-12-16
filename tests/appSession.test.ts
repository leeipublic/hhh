import { test, expect } from "vitest";
import catalog from "../fixtures/app-session/catalog.json" with { type: "json" };
import { checkCatalog, validateAppSession } from "../packages/sdk/src/index.js";
import sample from "../fixtures/app-session/public.json" with { type: "json" };
const raw = JSON.stringify(sample);
test("reject partial, private and inconsistent intervals", () => {
  expect(validateAppSession(Buffer.from(raw))).toEqual(sample);
  for (const edit of [
    (v: any) => v.apps.pop(),
    (v: any) => v.apps[0].running.pop(),
    (v: any) => (v.apps[1].foreground[0][0] = 11000),
    (v: any) => (v.apps[0].name = "/secret/path"),
    (v: any) => (v.apps[2].pid = 42),
    (v: any) => (v.gaps[0].fromMs = -1),
    (v: any) => (v.apps[0].category = "general"),
    (v: any) => (v.apps[0].running[0][0] = 0.1),
  ]) {
    const v = structuredClone(sample);
    edit(v);
    expect(() =>
      checkCatalog(validateAppSession(Buffer.from(JSON.stringify(v))), catalog),
    ).toThrow();
  }
  expect(() =>
    validateAppSession(Buffer.from('{"apps":[],' + raw.slice(1))),
  ).toThrow();
});
test("a point observation has unknown duration and stays in the complete list", () => {
  const v = structuredClone(sample);
  const a = v.apps[2];
  v.counts.running -= a.running.length;
  a.running = [];
  const read = () => validateAppSession(Buffer.from(JSON.stringify(v)));
  expect(read).toThrow();
  Object.assign(a, { durationUnknown: true });
  expect(read().apps).toHaveLength(3);
  Object.assign(v.apps[1], { durationUnknown: true });
  expect(read).toThrow();
});
