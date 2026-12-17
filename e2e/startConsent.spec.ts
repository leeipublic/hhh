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

for (const available of [false, true]) {
  test(
    "settings persist app choices and respect capture support " + available,
    async ({ page }) => {
      await page.addInitScript({ path: "e2e/fixtures/local.js" });
      await page.addInitScript((available) => {
        const api = Reflect.get(window, "__TAURI_INTERNALS__"),
          orig = api.invoke;
        api.invoke = async (cmd: string, args: any = {}) => {
          if (cmd === "start_tracking") {
            document.body.dataset.start = String(!!args.apps?.enabled);
            return;
          }
          const v = await orig(cmd, args);
          if (cmd === "state")
            Object.assign(v.appRecording, { available, localTrial: available });
          return v;
        };
      }, available);
      await page.goto("/");
      const click = (name: string) =>
        page.getByRole("button", { name, exact: true }).click();
      const open = async () => {
        await click("설정");
        await click("앱 활동");
      };
      await open();
      const radio = (name: string) =>
        page.getByRole("radio", { name, exact: true });
      for (const name of [
        "기록하지 않기",
        "매번 물어보기",
        "항상 함께 기록하기",
      ]) {
        await expect(radio(name)).toBeEnabled({ timeout: 2500 });
        await radio(name).click();
        await expect(radio(name)).toBeChecked();
      }
      await expect(
        page
          .getByRole("dialog")
          .getByText(available ? /시험 기능/ : /선택은 저장/),
      ).toBeVisible();
      await click("설정 닫기");
      await open();
      await expect(radio("항상 함께 기록하기")).toBeChecked();
      await click("설정 닫기");
      await click("기록 시작");
      await expect(page.locator("body")).toHaveAttribute(
        "data-start",
        String(available),
      );
    },
  );
}
