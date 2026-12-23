import { expect, test } from "vitest";
import { readFileSync } from "node:fs";
import { catalog, locales } from "../../apps/desktop/src/catalogRuntime.js";
test("settings focus and simple desktop copy do not depend on a translated label", () => {
  const src = readFileSync("apps/desktop/src/App.tsx", "utf8");
  expect(src.includes('[aria-label="Recording settings"]')).toBe(false);
  expect(src.includes("[data-recording-settings]")).toBe(true);
  for (const tag of locales)
    expect(
      Object.keys(catalog[tag].messages).some((k) =>
        k.startsWith("preferences."),
      ),
    ).toBe(true);
});
test("all installed languages have a native menu, including the app name", () => {
  for (const tag of locales) {
    const data: Record<string, unknown> = catalog[tag].messages;
    expect(data["native.open"]).toContain("{app}");
    for (const key of ["native.quit", "native.stop", "native.files"])
      expect(data[key]).toEqual(expect.any(String));
  }
});

test("every installed catalog supplies a Windows picker with an Alt+S action", () => {
  for (const tag of locales) {
    const { messages } = catalog[tag];
    for (const key of [
      "native.pickerTitle",
      "native.pickerHint",
      "native.pickerSelect",
      "native.pickerCancel",
    ] as const) {
      expect(messages[key].trim(), tag).not.toBe("");
      expect(messages[key], tag).not.toContain("\0");
    }
    expect(messages["native.pickerSelect"], tag).toMatch(/&S/);
    expect(messages["native.pickerCancel"], tag).not.toContain("&");
  }
});

test("recording list, analysis and summary text use catalog keys", () => {
  for (const area of ["log", "recordingIndex", "workSummary"]) {
    for (const tag of locales)
      expect(
        Object.keys(catalog[tag].messages).filter((key) =>
          key.startsWith(area + "."),
        ).length,
        area,
      ).toBeGreaterThan(20);
  }
});

test("startup failures and anonymous app labels use the installed catalog", () => {
  for (const tag of locales) {
    const { messages } = catalog[tag];
    expect(messages["native.unidentifiedApp"], tag).toContain("{id}");
    expect(messages["native.editionMismatch"], tag).toContain("{identifier}");
    expect(messages["native.editionMismatch"], tag).toContain("{name}");
  }
});

test("the app recording disclosure names the actual choices and distinguishes revocation from deletion", () => {
  for (const tag of locales) {
    const m = catalog[tag].messages;
    const help =
      m["recordingSettings.appRecordsIncludeRuntimeAndEstimatedInteraction"];
    expect(help, tag).toContain(m["recordingChoice.askEveryTime"]);
    expect(help, tag).toContain(m["recordingChoice.neverRecordApps"]);
    expect(m["runningApps.revokePermissionsForAllAppsIncludingClosed"], tag)
      .not.toEqual(m["runningApps.revokeAllPermissionsAndPermanentlyDeleteAll"]);
  }
});
