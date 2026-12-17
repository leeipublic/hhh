import { test, expect } from "@playwright/test";

for (const colorScheme of ["light", "dark"] as const)
  test(
    "record colors, version selection and calendar drill-down in " +
      colorScheme,
    async ({ page }) => {
      await page.emulateMedia({
        colorScheme,
        reducedMotion: colorScheme === "dark" ? "no-preference" : "reduce",
      });
      await page.setViewportSize({ width: 1100, height: 740 });
      await page.addInitScript({ path: "e2e/fixtures/local.js" });
      await page.goto("/");
      const button = (name: string) =>
        page.getByRole("button", { name, exact: true });
      await button("탐색").click();
      await button("파일별").click();
      const filters = page.locator(".filters");
      const heights = await filters
        .locator("input,select,button")
        .evaluateAll((nodes) =>
          nodes.map((node) => node.getBoundingClientRect().height),
        );
      expect([...new Set(heights)]).toEqual([36]);
      await page.locator(".journal .entry").first().click();
      await expect(button("탐색")).toHaveAttribute("aria-current", "page");
      await expect(button("탐색")).toHaveCSS("transition-duration", "0s");
      await expect(page.locator(".sheetDetail.resultPage")).toHaveCSS(
        "animation-name",
        "none",
      );
      const chart = page.locator(".columns button");
      await expect(chart).toHaveCount(3);
      const versions = page.locator(".versionRow");
      const active = page.locator('.versionRow[aria-current="true"]');
      await expect(active).toContainText("+32자 추가");
      await expect(active.locator('[data-tone="green"]')).toHaveCSS(
        "color",
        colorScheme === "dark" ? "rgb(125, 227, 174)" : "rgb(8, 115, 69)",
      );
      await chart.nth(1).hover();
      await expect(active).toContainText("−1자 삭제");
      await expect(active.locator('[data-tone="red"]')).toHaveCSS(
        "color",
        colorScheme === "dark" ? "rgb(255, 160, 156)" : "rgb(179, 54, 60)",
      );
      await page.mouse.move(0, 0);
      await expect(active).toContainText("19자 → 51자");
      await chart.nth(1).press("Enter");
      await expect(active).toContainText("20자 → 19자");
      await versions.last().locator("button.versionTime").press("Space");
      await expect(chart.first()).toHaveAttribute("aria-pressed", "true");
      await expect(active).toContainText("첫 저장본");
      await page.keyboard.press("Escape");
      await button("통계").click();
      await expect(page.locator(".dayTiles button")).toHaveCount(28);
      await expect(page.locator(".dayTiles button:enabled")).toHaveCount(11);
      await expect(page.locator(".saveSources")).toContainText(
        "세션 내 4건 · 세션 밖 0건",
      );
      const bar = page.locator(".daybar i").first();
      await expect(bar).toHaveCSS(
        "background-color",
        colorScheme === "dark" ? "rgb(152, 186, 255)" : "rgb(39, 88, 184)",
      );
      await page.locator(".dayTiles button").last().press("Enter");
      await expect(page.locator(".sessionRow")).toHaveCount(1);
      await expect(page.locator(".sessionRow")).toContainText(
        "봄 여행 원고 다듬기",
      );
    },
  );
