import { expect, test } from "vitest";
import {
  defaultOptions,
  fingerprint,
  reportError,
  utcOffset,
} from "../apps/desktop/src/report.js";

test("only explicit public fields leave the form, with all disclosure off", () => {
  expect(defaultOptions()).toEqual({
    projectLabel: "프로젝트 01",
    creatorLabel: "",
    locale: "ko",
    includeApps: false,
    includeImages: false,
    showAppNames: false,
    zoneName: Intl.DateTimeFormat().resolvedOptions().timeZone,
    timeZone: expect.stringMatching(/^[+-]\d\d:\d\d$/),
  });
  expect(utcOffset(-345)).toBe("+05:45");
  expect(utcOffset(210)).toBe("-03:30");
  expect(utcOffset(0)).toBe("+00:00");
});

test("invalid reference never silently becomes a comparison without a reference", () => {
  expect(fingerprint(" ")).toBeNull();
  expect(fingerprint("  " + "A9".repeat(32) + "\n")).toBe("a9".repeat(32));
  for (const reference of [
    "x".repeat(64),
    "a".repeat(63),
    "a".repeat(65),
    "a b",
  ])
    expect(fingerprint(reference)).toBeUndefined();
});

test("only public errors appear, including distinct limit and stale diagnoses", () => {
  expect(reportError("private/filename")).toBe(reportError("report_failed"));
  expect(reportError("report_limit")).not.toBe(reportError("report_stale"));
});
