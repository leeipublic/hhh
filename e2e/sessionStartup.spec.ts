import { test, expect } from "@playwright/test";
// Polling the state must not duplicate the session control or reload the
// scene album, and finished app sessions are only listed once asked for.

test("polling keeps one session control next to the scene album", async ({
  page,
}) => {
  const seen: string[] = [];
  const count = (cmd: string, from = 0) =>
    seen.slice(from).filter((c) => c === cmd).length;
  await page.exposeFunction("startupHost", (cmd: string) => {
    seen.push(cmd);
    switch (cmd) {
      case "state":
        return {
          projects: [
            { id: "p", name: "책", tracking: false, rows: [], pending: 0 },
          ],
          scenes: true,
          apps: [],
          autostart: false,
          appRecording: { mode: "ask", available: true, active: [] },
        };
      case "scene_action":
        return { items: [], enabled: false };
      case "list_app_sessions":
        return [];
      default:
        return null;
    }
  });
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "startupHost") },
    }),
  );
  await page.goto("/");
  const sessions = page.getByRole("button", { name: "작업 중 열려 있던 앱" });
  await expect.poll(() => count("state")).toBeGreaterThanOrEqual(4);
  // Count once after the polls: a duplicate that appears and goes away fails.
  expect(await sessions.count()).toBe(1);
  expect(count("scene_action")).toBe(1);
  expect(count("list_app_sessions")).toBe(0);
  await sessions.click();
  const opened = seen.length;
  await expect.poll(() => count("state", opened)).toBeGreaterThanOrEqual(2);
  await expect(sessions).toHaveCount(1);
  await expect(page.getByText("아직 끝난 앱 기록이 없어요.")).toBeVisible();
  expect(count("list_app_sessions")).toBe(1);
});
