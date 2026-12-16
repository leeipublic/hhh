import { expect, test } from "@playwright/test";
test("the Windows title bar sends only local window commands", async ({
  page,
}) => {
  await page.addInitScript(() => {
    const calls: string[] = [];
    Object.assign(window, {
      isTauri: true,
      calls,
      __TAURI_INTERNALS__: {
        invoke: async (cmd: string, args?: { action: string }) => {
          if (cmd === "window_control") {
            calls.push(args!.action);
            return false;
          }
          if (cmd === "state")
            return {
              projects: [],
              apps: [],
              scenes: false,
              autostart: false,
              appRecording: { mode: "ask", available: false, active: [] },
            };
          return null;
        },
      },
    });
  });
  await page.setViewportSize({ width: 1100, height: 740 });
  await page.goto("/");
  const bar = page.locator("#window-bar");
  await expect(bar).toBeVisible();
  await expect(bar.locator("button")).toHaveCount(3);
  await bar.locator(".drag-space").dblclick();
  await bar.locator("button").first().click();
  await bar.locator("button").last().click();
  const calls: string[] = await page.evaluate(() =>
    Reflect.get(window, "calls"),
  );
  expect(calls.filter((a) => a !== "state")).toEqual([
    "mount",
    "drag",
    "toggle",
    "minimize",
    "close",
  ]);
  await page.setViewportSize({ width: 320, height: 480 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(
    320,
  );
});
