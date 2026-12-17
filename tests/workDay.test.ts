import { existsSync, readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { acceptsWorkDay } from "../apps/desktop/src/workDay.js";

test("a candidate after the analysis date is rejected like edit_history", () => {
  const analyzed = "2026-12-18T23:59:59.5+09:00";
  expect(acceptsWorkDay("2026-12-19", analyzed)).toBe(false);
  expect(acceptsWorkDay("2027-01-01", analyzed)).toBe(false);
  expect(acceptsWorkDay("2026-12-18", analyzed)).toBe(true);
  expect(acceptsWorkDay("2026-12-17", analyzed)).toBe(true);
  expect(acceptsWorkDay("1969-12-31", analyzed)).toBe(true);
  expect(acceptsWorkDay("2026-12-18", "2026-12-18T00:00:00Z")).toBe(true);
});

test("days are compared as stored, without time zone conversion", () => {
  // 20:00 at UTC-8 is already the next day in UTC. A file saved then has a
  // UTC file_day one day after the analysis date, and validate_record
  // rejects it.
  expect(acceptsWorkDay("2026-12-18", "2026-12-17T20:00:00-08:00")).toBe(false);
  // 08:00 at UTC+9 is still the previous day in UTC.
  expect(acceptsWorkDay("2026-12-17", "2026-12-18T08:00:00+09:00")).toBe(true);
});

test("a record without an analysis time has no upper bound", () => {
  expect(acceptsWorkDay("2200-01-01")).toBe(true);
  expect(acceptsWorkDay("2200-01-01", null)).toBe(true);
  expect(acceptsWorkDay("2200-01-01", "")).toBe(true);
});

test("edit_history accepts only 10-character days", () => {
  expect(acceptsWorkDay("")).toBe(false);
  expect(acceptsWorkDay("2026-1-01")).toBe(false);
  expect(acceptsWorkDay("2026-01-011", "2026-12-18T00:00:00Z")).toBe(false);
});

test("the Rust rules this predicate mirrors are unchanged", () => {
  // If either check changes, update acceptsWorkDay and these tests together.
  // The engine lives at the repository root in the offline edition and under
  // vendor/hhh-offline in the official edition, so this file works in both.
  const read = (path: string) => {
    for (const base of ["../", "../vendor/hhh-offline/"]) {
      const url = new URL(base + path, import.meta.url);
      if (existsSync(url)) return readFileSync(url, "utf8");
    }
    throw new Error("missing engine source " + path);
  };
  expect(read("crates/core/src/contract.rs")).toContain(
    "date > &analysis[..date.len()]",
  );
  expect(read("crates/core/src/lineage.rs")).toContain(
    "day.is_some_and(|s| s.len() != 10)",
  );
});
