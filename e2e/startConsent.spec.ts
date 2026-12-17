import { test, expect } from "@playwright/test";
// "unsupported" is an older host without a reason. The others name one.
const unsupported: Record<string, { mode: string; unavailable?: object }> = {
  unsupported: { mode: "ask" },
  "build ask": { mode: "ask", unavailable: { code: "build_disabled" } },
  "build always": { mode: "always", unavailable: { code: "build_disabled" } },
  "os changed always": {
    mode: "always",
    unavailable: { code: "os_changed", built: "26B123", current: "26C5" },
  },
};
const reasons: Record<string, RegExp> = {
  unsupported: /파일만 기록 · 이 환경에서는 앱 기록을 지원하지 않아요/,
  "build ask": /파일만 기록 · 이 빌드에는 앱 기록 기능이 포함되지 않았어요/,
  "build always": /파일만 기록 · 이 빌드에는 앱 기록 기능이 포함되지 않았어요/,
  "os changed always": /빌드 26B123 → 현재 26C5/,
};
for (const mode of ["ask", "always", "never", ...Object.keys(unsupported)])
  test("start choice " + mode, async ({ page }) => {
    await page.addInitScript({ path: "e2e/fixtures/local.js" });
    await page.addInitScript(
      ([mode, gate]) => {
        const api = Reflect.get(window, "__TAURI_INTERNALS__"),
          orig = api.invoke;
        api.invoke = async (cmd: string, args: any = {}) => {
          if (cmd === "start_tracking") {
            document.body.dataset.start = String(!!args.apps?.enabled);
            return;
          }
          const v = await orig(cmd, args);
          if (cmd === "state") {
            v.appRecording.mode = gate ? gate.mode : mode;
            v.appRecording.available = !gate;
            if (gate?.unavailable)
              v.appRecording.unavailable = gate.unavailable;
          }
          return v;
        };
      },
      [mode, unsupported[mode]] as const,
    );
    await page.goto("/");
    const start = page.getByRole("button", { name: "기록 시작", exact: true });
    if (unsupported[mode]) {
      await expect(
        page.getByText(reasons[mode]).filter({ visible: true }).first(),
      ).toBeVisible();
      // The saved choice is named where Start is announced.
      await expect(start).toHaveAccessibleDescription(
        new RegExp(
          (unsupported[mode].mode === "always"
            ? "항상 함께 기록하기"
            : "매번 물어보기") + "'를 적용할 수 없어 파일만 기록해요",
        ),
      );
    }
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
            Object.assign(v.appRecording, {
              available,
              localTrial: available,
              unavailable: available ? null : { code: "build_disabled" },
            });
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
        if (!available)
          await expect(radio(name)).toHaveAccessibleDescription(
            /이 빌드에는 앱 기록 기능이 포함되지 않았어요/,
          );
        await radio(name).click();
        await expect(radio(name)).toBeChecked();
      }
      await expect(
        page
          .getByRole("dialog")
          .getByText(available ? /시험 기능/ : /선택은 저장해 두었다가/),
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
