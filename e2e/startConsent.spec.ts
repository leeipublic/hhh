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

// A resume never asks again. "always" adds apps, "ask" keeps the session's
// earlier answer and "never" (which also stops apps at once) records files only.
const modeNames = {
  always: "항상 함께 기록하기",
  ask: "매번 물어보기",
  never: "기록하지 않기",
} as const;
for (const mode of ["always", "ask", "never"] as const)
  for (const previous of [true, false])
    test(`resume follows ${mode} after ${previous ? "apps" : "files only"}`, async ({
      page,
    }) => {
      await page.addInitScript({ path: "e2e/fixtures/local.js" });
      await page.addInitScript(() => {
        const api = Reflect.get(window, "__TAURI_INTERNALS__"),
          orig = api.invoke;
        api.invoke = async (cmd: string, args: any = {}) => {
          if (cmd === "work_action" && args.kind === "resume")
            document.body.dataset.resume = String(args.apps?.enabled);
          return orig(cmd, args);
        };
      });
      await page.goto("/");
      const button = (name: string) =>
        page.getByRole("button", { name, exact: true });
      const card = page.locator(".nowCard");
      const recorded = (apps: boolean) =>
        expect(card).toContainText(apps ? "파일과 앱 기록" : "파일만 기록");
      await button("기록 시작").click();
      await button(previous ? "파일과 앱 기록" : "파일만 기록").click();
      await recorded(previous);
      await button("설정").click();
      await button("앱 활동").click();
      await page.getByRole("radio", { name: modeNames[mode] }).click();
      await button("설정 닫기").click();
      await recorded(previous && mode !== "never");
      await button("일시정지").click();
      await expect(card).toContainText("일시정지");
      await button("재개").click();
      const apps = mode === "always" || (mode === "ask" && previous);
      await expect(page.locator("body")).toHaveAttribute(
        "data-resume",
        String(apps),
      );
      await expect(page.locator("#ask-apps")).toHaveCount(0);
      await expect(button("일시정지")).toBeVisible();
      await recorded(apps);
    });

// The notice shows only when a start would record apps: never with "never"
// or when this build cannot record apps.
for (const available of [true, false])
  for (const mode of ["always", "ask", "never"] as const)
    test(`failed indexing explains when apps start ${mode} ${available ? "available" : "unavailable"}`, async ({
      page,
    }) => {
      await page.addInitScript({ path: "e2e/fixtures/local.js" });
      await page.addInitScript(
        ([mode, available]) => {
          const api = Reflect.get(window, "__TAURI_INTERNALS__"),
            orig = api.invoke;
          api.invoke = async (cmd: string, args: any = {}) => {
            const v = await orig(cmd, args);
            if (cmd === "state") {
              Object.assign(v.appRecording, { mode, available });
              Object.assign(v.projects[0], {
                index: { state: "failed", ticket: null, remaining: 0 },
                error: "locked",
              });
            }
            return v;
          };
        },
        [mode, available] as const,
      );
      await page.goto("/");
      // Wait on the failed state, not its wording, which may change.
      await expect(page.locator('.nowCard[data-phase="failed"]')).toBeVisible();
      const notice = page.getByText("색인이 끝나야 앱 기록이 시작돼요.");
      if (available && mode !== "never") await expect(notice).toBeVisible();
      else await expect(notice).toHaveCount(0);
    });

// An answer given before the folder or the mode changed is not used. The
// screen says so instead of doing nothing.
for (const change of ["scope", "mode"] as const)
  test(`start answer is dropped with a notice when the ${change} changes`, async ({
    page,
  }) => {
    await page.addInitScript({ path: "e2e/fixtures/local.js" });
    await page.addInitScript(() => {
      const api = Reflect.get(window, "__TAURI_INTERNALS__"),
        orig = api.invoke;
      const w = window as any;
      api.invoke = async (cmd: string, args: any = {}) => {
        if (cmd === "start_tracking") {
          document.body.dataset.start = "true";
          return;
        }
        const v = await orig(cmd, args);
        if (cmd === "state") {
          Object.assign(v.appRecording, {
            mode: w.changedMode ?? "ask",
            available: true,
          });
          v.projects[0].scopeRevision = w.changedScope ?? 0;
          if (w.changedMode || w.changedScope) w.served = (w.served ?? 0) + 1;
        }
        return v;
      };
    });
    await page.goto("/");
    await page.getByRole("button", { name: "기록 시작", exact: true }).click();
    const dialog = page.getByRole("dialog", {
      name: "열려 있는 앱도 기록할까요?",
    });
    await expect(dialog).toBeVisible();
    await page.evaluate((change) => {
      if (change === "scope") Reflect.set(window, "changedScope", 1);
      else Reflect.set(window, "changedMode", "always");
    }, change);
    // Two fresh states make sure the screen has drawn the change.
    await page.waitForFunction(() => Reflect.get(window, "served") >= 2);
    await dialog.getByRole("button", { name: "파일과 앱 기록" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(
      page
        .getByRole("alert")
        .filter({ hasText: "앱 기록 설정이 바뀌었습니다" }),
    ).toBeVisible();
    await expect(page.locator("body")).not.toHaveAttribute("data-start", /.*/);
  });

// While another command runs, the answer buttons wait, so an answer is not
// taken and then lost. Here a folder choice started from the rail behind the
// question holds until window.release is set.
test("start answers wait while a command runs", async ({ page }) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.addInitScript(() => {
    const api = Reflect.get(window, "__TAURI_INTERNALS__"),
      orig = api.invoke;
    api.invoke = async (cmd: string, args: any = {}) => {
      if (cmd === "start_tracking") {
        document.body.dataset.start = String(!!args.apps?.enabled);
        return;
      }
      if (cmd === "choose_folder") {
        document.body.dataset.choosing = "true";
        while (!Reflect.get(window, "release"))
          await new Promise((r) => setTimeout(r, 50));
      }
      return orig(cmd, args);
    };
  });
  await page.goto("/");
  await page.getByRole("button", { name: "기록 시작", exact: true }).click();
  const dialog = page.getByRole("dialog", {
    name: "열려 있는 앱도 기록할까요?",
  });
  const answers = ["파일만 기록", "파일과 앱 기록"].map((name) =>
    dialog.getByRole("button", { name, exact: true }),
  );
  for (const answer of answers) await expect(answer).toBeEnabled();
  // The question is modal, so the rail button gets a script click.
  const choose = page.locator('aside.rail button[aria-label="폴더 선택"]');
  await expect(choose).toHaveCount(1);
  await choose.dispatchEvent("click");
  await expect(page.locator("body")).toHaveAttribute("data-choosing", "true");
  for (const answer of answers) await expect(answer).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "취소" })).toBeEnabled();
  await page.evaluate(() => Reflect.set(window, "release", true));
  await expect(answers[1]).toBeEnabled();
  await answers[1].click();
  await expect(dialog).toHaveCount(0);
  await expect(page.locator("body")).toHaveAttribute("data-start", "true");
});
