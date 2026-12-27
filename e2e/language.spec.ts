import { expect, openSettings, test } from "./fixtures/test.js";

test.use({ locale: "en-US", viewport: { width: 1100, height: 740 } });

test("switch language live without losing a search or translating user data", async ({
  page,
  boot,
  sharing,
}) => {
  await boot();
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await button("Explore").click();
  await expect(
    page.getByText("봄 여행 원고 다듬기", { exact: true }),
  ).toBeVisible();
  await page.getByLabel("Search records").fill("봄 여행");
  // The Settings control follows the language too.
  await openSettings(page, "Settings");
  await expect(
    page
      .getByRole("combobox", { name: "Language" })
      .locator('option[value="ko"], option[value="en"]'),
  ).toHaveText(["한국어", "English"]);
  await page.getByRole("combobox", { name: "Language" }).selectOption("ko");
  await expect(page.getByRole("dialog", { name: "기록 설정" })).toBeVisible();
  // The window title follows a live language switch, not only a reload.
  await expect(page).toHaveTitle(/ · 작업 기록$/);
  await button("설정 닫기").click();
  await expect(page.getByLabel("기록 검색")).toHaveValue("봄 여행");
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("lang", "ko");
  await openSettings(page, "설정");
  await page.getByRole("combobox", { name: "언어" }).selectOption("en");
  await expect(page).toHaveTitle(/ · Work log$/);
  await button("Close settings").click();
  await button("Explore").click();
  await expect(
    page.getByText("봄 여행 원고 다듬기", { exact: true }),
  ).toBeVisible();
  await button("By file").click();
  // The local label is checked only without sharing; with it, it may differ.
  await (
    sharing
      ? page.getByRole("button", { name: /analy/i })
      : button("Save analysis")
  ).click();
  await expect(button("Export record")).toHaveCount(4);
});

test("settings stay usable when resizing hides the rail", async ({
  page,
  boot,
}) => {
  await boot();
  await openSettings(page, "Settings");
  await page.setViewportSize({ width: 320, height: 480 });
  const dialog = page.locator("dialog.preferences");
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "About", exact: true }).click();
  await expect(dialog.locator(".prefBody small")).toContainText(" · v");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});

test("a rail modal remains visible and focused across the drawer breakpoint", async ({
  page,
  boot,
}) => {
  await boot();
  await page.getByRole("button", { name: "Check a received report" }).click();
  const modal = page.locator("dialog[open]");
  await expect(modal).toBeVisible();
  await page.setViewportSize({ width: 320, height: 480 });
  await expect(modal).toBeVisible();
  await expect(modal.locator("h2")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(modal).toHaveCount(0);
  await expect(page.locator(".rail")).toBeHidden();
});
