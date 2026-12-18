import { expect, test } from "./fixtures/test.js";
import sample from "../fixtures/app-session/minute.json" with { type: "json" };
test("full local session includes unknown and gap", async ({
  page,
  sharing,
}) => {
  await page.addInitScript(
    ([payload, sharing]) => {
      let erased = false;
      Object.assign(window, {
        __TAURI_INTERNALS__: {
          invoke: async (cmd: string) =>
            cmd === "state"
              ? {
                  projects: [
                    {
                      id: "p",
                      name: "책",
                      tracking: false,
                      rows: [],
                      pending: 0,
                    },
                  ],
                  apps: [],
                  ...(sharing ? { sharing } : {}),
                  autostart: false,
                  appRecording: { mode: "ask", available: true, active: [] },
                }
              : cmd === "erase_app_session"
                ? (erased = true)
                : cmd === "list_app_sessions"
                  ? erased
                    ? []
                    : [{ id: "x", end: 60000, links: {} }]
                  : cmd === "preview_session_apps"
                    ? { payload }
                    : null,
        },
      });
    },
    [sample, sharing] as const,
  );
  await page.goto("/");
  await page
    .getByRole("button", { name: "작업 중 열려 있던 앱" })
    .click({ timeout: 3000 });
  await page.getByRole("button", { name: /기록 1/ }).click();
  await expect(page.getByText("NovelTool", { exact: true })).toBeVisible();
  await page.getByText("앱 분류와 측정 범위").click();
  await expect(page.getByText("미분류", { exact: true })).toBeVisible();
  await expect(page.getByText(/사선 · 잠금/)).toBeVisible();
  await expect(page.getByText("44초", { exact: true })).toBeVisible();
  await expect(page.getByRole("checkbox")).toHaveCount(0);
  await page
    .getByRole("button", { name: "기기에서 세션 전체 삭제" })
    .click({ timeout: 3000 });
  // The local wording is checked only without sharing; with it, it may differ.
  if (!sharing)
    await expect(
      page.getByText(/이 기기에서 해당 세션의 앱 기록을 삭제/),
    ).toBeVisible();
  await page.getByRole("button", { name: "기기에서 삭제 확인" }).click();
  await expect(page.getByText("아직 끝난 앱 기록이 없어요.")).toBeVisible();
});
