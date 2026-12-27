import { readFileSync } from "node:fs";
import { afterEach, expect, test, vi } from "vitest";
import {
  APP_NAME,
  EDITION_LABEL,
  LANGUAGE_KEY,
} from "../apps/desktop/src/edition.js";

const version = /^version = "([^"]+)"/m.exec(
  readFileSync(new URL("../Cargo.toml", import.meta.url), "utf8"),
)?.[1];

// Each edition pins its own values in its boundary test. These tests pin how
// shared code uses them, so the visible text is the edition value as is.

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
});

function storage(saved: Record<string, string>) {
  const values = new Map(Object.entries(saved));
  return {
    values,
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => void values.set(key, value),
  };
}

test("the language is read from and saved under the edition key only", async () => {
  const decoy = "another-edition.language";
  const local = storage({ [LANGUAGE_KEY]: "en", [decoy]: "ko" });
  vi.stubGlobal("window", {
    localStorage: local,
    navigator: { language: "ko-KR" },
  });
  const i18n = await import("../apps/desktop/src/i18n.js");
  expect(i18n.language()).toBe("en");
  expect(i18n.selectLanguage("ko")).toBe(true);
  expect(Object.fromEntries(local.values)).toEqual({
    [LANGUAGE_KEY]: "ko",
    [decoy]: "ko",
  });

  // Another key is never read: without the edition key the system decides.
  local.values.delete(LANGUAGE_KEY);
  local.values.set(decoy, "en");
  vi.resetModules();
  const fresh = await import("../apps/desktop/src/i18n.js");
  expect(fresh.language()).toBe("ko");
});

test("the window title starts with the product name", async () => {
  const { selectLanguage } = await import("../apps/desktop/src/i18n.js");
  const { appTitle } = await import("../apps/desktop/src/editionText.js");
  try {
    selectLanguage("en");
    expect(appTitle()).toBe(APP_NAME + " · Work log");
    expect(appTitle("Profile")).toBe(APP_NAME + " · Profile");
    selectLanguage("ko");
    expect(appTitle()).toBe(APP_NAME + " · 작업 기록");
  } finally {
    selectLanguage("ko");
  }
});

test("About shows the edition label and version in the chosen language", async () => {
  const { selectLanguage } = await import("../apps/desktop/src/i18n.js");
  const { aboutLabel } = await import("../apps/desktop/src/editionText.js");
  try {
    selectLanguage("en");
    expect(aboutLabel()).toBe(EDITION_LABEL.en + " · v" + version);
    expect(aboutLabel("3.5.7")).toBe(EDITION_LABEL.en + " · v3.5.7");
    selectLanguage("ko");
    expect(aboutLabel()).toBe(EDITION_LABEL.ko + " · v" + version);
  } finally {
    selectLanguage("ko");
  }
});
