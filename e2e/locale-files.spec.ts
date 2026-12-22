import { expect, openSettings, test } from "./fixtures/test.js";
import { catalog, locales } from "../apps/desktop/src/generated/locales.js";

test.use({ locale: "en-US" });
for (const tag of locales) {
  test(`an installed language survives reload (${tag})`, async ({
    page,
    boot,
  }) => {
    await boot();
    await openSettings(page, "Settings");
    const picker = page.getByRole("combobox", {
      name: "Language",
      exact: true,
    });
    await expect(picker.locator("option")).toHaveText(
      locales.map((code) => catalog[code].name),
    );
    await picker.selectOption(tag);
    const { messages, dir } = catalog[tag];
    await expect(
      page.getByRole("combobox", {
        name: messages["language.label"],
        exact: true,
      }),
    ).toHaveValue(tag);
    for (const reload of [false, true]) {
      if (reload) await page.reload();
      await expect(page.locator("html")).toHaveAttribute("lang", tag);
      await expect(page.locator("html")).toHaveAttribute("dir", dir);
      await expect
        .poll(() => page.title())
        .toContain(messages["window.workLog"]);
    }
  });
}
