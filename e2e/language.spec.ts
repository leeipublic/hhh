import { expect, test } from "@playwright/test";

test.use({ locale: "ja-JP", viewport: { width: 1100, height: 740 } });

test("switch language live without losing a search or translating user data", async ({
  page,
}) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.goto("/");
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await button("Explore").click();
  await expect(
    page.getByText("봄 여행 원고 다듬기", { exact: true }),
  ).toBeVisible();
  await page.getByLabel("Search records").fill("봄 여행");
  await button("Settings").click();
  await page.getByRole("combobox", { name: "Language" }).selectOption("ko");
  await expect(page.getByRole("dialog", { name: "기록 설정" })).toBeVisible();
  // The window title follows a live language switch, not only a reload.
  await expect(page).toHaveTitle(/ · 작업 기록$/);
  await button("설정 닫기").click();
  await expect(page.getByLabel("기록 검색")).toHaveValue("봄 여행");
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("lang", "ko");
  await button("설정").click();
  await page.getByRole("combobox", { name: "언어" }).selectOption("en");
  await expect(page).toHaveTitle(/ · Work log$/);
  await button("Close settings").click();
  await button("Explore").click();
  await expect(
    page.getByText("봄 여행 원고 다듬기", { exact: true }),
  ).toBeVisible();
  await button("By file").click();
  await button("Save analysis").click();
  await expect(button("Export record")).toHaveCount(4);
});
