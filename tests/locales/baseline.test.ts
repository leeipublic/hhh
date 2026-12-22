import { expect, test } from "vitest";
import { appTitle } from "../../apps/desktop/src/editionText.js";
import { APP_NAME } from "../../apps/desktop/src/edition.js";
import {
  displayDate,
  language,
  quantity,
  selectLanguage,
} from "../../apps/desktop/src/i18n.js";
import baseline from "./baseline.json" with { type: "json" };
test("a change of language keeps the recorded calendar day and updates title and units", () => {
  const before = language();
  try {
    for (const lang of ["ko", "en"] as const) {
      selectLanguage(lang);
      expect({
        title: appTitle().slice(APP_NAME.length),
        date: displayDate("2026-12-31T23:55:00-08:00"),
        counts: [0, 1, 2, 1000].map((n) => quantity(n, "개", "file")),
      }).toEqual(baseline[lang]);
    }
  } finally {
    selectLanguage(before);
  }
});
