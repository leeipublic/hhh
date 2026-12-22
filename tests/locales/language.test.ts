import { expect, test } from "vitest";
import {
  matchDevice,
  resolveLocale,
  formatMessage,
  translate,
} from "../../apps/desktop/src/catalogRuntime.js";
test("use a saved selection first and never infer a different language from its script", () => {
  const installed = [
    "ko",
    "en",
    "ja",
    "zh-Hans",
    "yue-Hant",
    "fr",
    "it",
    "es",
  ] as const;
  for (const [device, expected] of Object.entries({
    "ko-KR": "ko",
    "und-KR": "en",
    "und-Hans": "en",
    "ja-JP": "ja",
    "zh-CN": "zh-Hans",
    "zh-SG": "zh-Hans",
    "yue-HK": "yue-Hant",
    "zh-TW": "en",
    "zh-HK": "en",
    "yue-Hans": "en",
    "fr-CA": "fr",
    "es-MX": "es",
    "it-CH": "it",
    "../fr": "en",
    "": "en",
  })) {
    expect(matchDevice(device, installed), device).toBe(expected);
  }
  expect(matchDevice("zh-TW", [...installed, "zh-Hant"])).toBe("zh-Hant");
  expect(matchDevice("es-MX", ["en", "es-ES", "es-AR"])).toBe("en");
  expect(resolveLocale("en", "ko-KR")).toBe("en");
  expect(resolveLocale("auto", "ko-KR")).toBe("ko");
  expect(resolveLocale("__proto__", "en-GB")).toBe("en");
  expect(translate("ko", "language.label")).toBe("언어");
  expect(translate("en", "language.label")).toBe("Language");
});
test("select plurals before formatting and interpolate each original placeholder once", () => {
  const msg = { one: "{name} {count} file", other: "{name} {count} files" };
  expect(formatMessage("en-US", msg, { name: "{count}", count: 1 })).toBe(
    "{count} 1 file",
  );
  expect(formatMessage("en-US", msg, { name: "<p>", count: 1000 })).toBe(
    "<p> 1,000 files",
  );
  expect(formatMessage("fr-FR", msg, { name: "A", count: 0 })).toBe("A 0 file");
});

test("display dates use the file's locale and keep the original day and time suffix", async () => {
  const { formatRecordedDate } = await import("../../apps/desktop/src/i18n.js");
  expect(formatRecordedDate("2026-12-31T23:55:00-08:00", "fr-FR")).toBe(
    "31/12/2026T23:55:00-08:00",
  );
  expect(formatRecordedDate("2026-02-29", "fr-FR")).toBe("2026-02-29");
  expect(formatRecordedDate("2026-12", "ja-JP")).toBe("2026-12");
});
