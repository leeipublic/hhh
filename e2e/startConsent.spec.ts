import { test, expect } from "@playwright/test";
for (const mode of ["ask", "always", "never", "unsupported"])
  test("start choice " + mode, async ({ page }) => {
    await page.addInitScript({ path: "e2e/fixtures/local.js" });
    await page.addInitScript((mode) => {
      const api = Reflect.get(window, "__TAURI_INTERNALS__"),
        orig = api.invoke;
      api.invoke = async (cmd: string, args: any = {}) => {
        if (cmd === "start_tracking") {
          document.body.dataset.start = String(!!args.apps?.enabled);
          return;
        }
        const v = await orig(cmd, args);
        if (cmd === "state") {
          v.appRecording.mode = mode === "unsupported" ? "ask" : mode;
          v.appRecording.available = mode !== "unsupported";
        }
        return v;
      };
    }, mode);
    await page.goto("/");
    const start = page.getByRole("button", { name: "기록 시작", exact: true });
    if (mode === "unsupported")
      await expect(
        page.getByText(/현재 이 환경에서는 파일만/).first(),
      ).toBeVisible();
    await start.click();
    if (mode === "ask") {
      await expect(page.locator("#ask-apps")).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(page.locator("body")).not.toHaveAttribute(
        "data-start",
        /.*/,
      );
    } else {
      await expect(page.locator("body")).toHaveAttribute(
        "data-start",
        String(mode === "always"),
      );
      await expect(page.locator("#ask-apps")).toHaveCount(0);
    }
  });
