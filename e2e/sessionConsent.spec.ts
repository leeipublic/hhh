import { test, expect, type Page } from "@playwright/test";
// The start question for app recording: Escape starts nothing, a remembered
// answer becomes the mode, and settings can return it to asking each time.

async function host(page: Page, answer: (cmd: string, args: any) => unknown) {
  await page.exposeFunction("consentHost", answer);
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "consentHost") },
    }),
  );
  await page.goto("/");
  return (name: string) =>
    page.getByRole("button", { name, exact: true }).click();
}

test("the start question can be dismissed, remembered either way and reset", async ({
  page,
}) => {
  let mode = "ask",
    tracking = false,
    apps = false;
  const started: boolean[] = [];
  const click = await host(page, (cmd, args) => {
    switch (cmd) {
      case "state":
        return {
          projects: [{ id: "p", name: "책", tracking, rows: [], pending: 0 }],
          apps: [],
          autostart: false,
          appRecording: { mode, available: true, active: apps ? ["p"] : [] },
        };
      case "start_tracking":
        tracking = true;
        apps = args.apps.enabled;
        started.push(apps);
        if (args.apps.remember) mode = apps ? "always" : "never";
        break;
      case "pause_tracking":
        tracking = apps = false;
        break;
      case "stop_session_apps":
        apps = false;
        break;
      case "set_app_recording_preference":
        mode = args.mode;
    }
    return null;
  });
  await click("작업 기록 시작");
  await expect(page.getByRole("dialog")).toBeVisible({ timeout: 2500 });
  await page.keyboard.press("Escape");
  expect(started).toEqual([]);
  for (const withApps of [false, true]) {
    await click("작업 기록 시작");
    await page.getByLabel("다음에도 이 선택 사용하기").check();
    await click(withApps ? "파일과 앱 기록" : "파일만 기록");
    await click("작업 기록 일시 정지");
    // The remembered answer is used without asking again.
    await click("작업 기록 시작");
    if (withApps) await click("앱 기록만 중단");
    await click("작업 기록 일시 정지");
    await click("설정");
    await page.getByLabel("매번 물어보기").click();
    await expect.poll(() => mode).toBe("ask");
    await click("설정");
  }
  expect(started).toEqual([false, false, true, true]);
});

test("another project's app recording stays visible and can be stopped", async ({
  page,
}) => {
  let active = ["b"];
  await host(page, (cmd, args) => {
    if (cmd === "state")
      return {
        projects: [
          {
            id: "a",
            name: "첫 프로젝트",
            tracking: false,
            rows: [],
            pending: 0,
          },
          {
            id: "b",
            name: "다른 프로젝트",
            tracking: true,
            rows: [],
            pending: 0,
          },
        ],
        apps: [],
        autostart: false,
        appRecording: { mode: "ask", available: true, active },
      };
    if (cmd === "stop_session_apps" && args.projectId === "b") active = [];
    return null;
  });
  await page
    .getByRole("button", { name: "앱 기록만 중단" })
    .click({ timeout: 3000 });
  expect(active).toEqual([]);
});
