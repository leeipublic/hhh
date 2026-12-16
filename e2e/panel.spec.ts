import { test, expect } from "@playwright/test";

for (const [width, height] of [
  [320, 480],
  [1024, 768],
  [1100, 740],
]) {
  test("project navigation " + width, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({
      reducedMotion: "reduce",
      colorScheme: width === 1024 ? "dark" : "light",
    });
    await page.addInitScript({ path: "e2e/fixtures/local.js" });
    await page.goto("/");
    const button = (name: string) =>
      page.getByRole("button", { name, exact: true });
    const fits = async () =>
      expect(
        await page
          .locator(".deskBody")
          .evaluate((e) => e.scrollWidth - e.clientWidth),
      ).toBeLessThanOrEqual(1);
    await expect(button("기록 시작")).toBeInViewport();
    await expect(page.getByLabel("기록 검색")).toBeHidden();
    await fits();
    await button("탐색").click();
    await page.getByLabel("기록 검색").fill("원고");
    const entry = page.locator(".sessionRow").first();
    await entry.click();
    await expect(page.locator(".resultPage h2")).toContainText("봄 여행");
    await fits();
    await page.locator(".trace .entry").first().click();
    await expect(page.locator(".plot")).toBeVisible();
    await button("돌아가기").click();
    await button("탐색으로").click();
    await expect(page.getByLabel("기록 검색")).toHaveValue("원고");
    await expect(entry).toBeFocused();
    await fits();
  });
}
