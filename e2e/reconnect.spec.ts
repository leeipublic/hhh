import { expect, test } from "@playwright/test";
for (const width of [320, 1024])
  test(
    "reconnect verifies the original folder, keeps unrelated projects and stays paused at " +
      width,
    async ({ page }, info) => {
      const calls: string[] = [];
      const other = {
        id: "other",
        name: "별도",
        tracking: true,
        rows: [],
        pending: 0,
        error: null,
      };
      const restored = {
        ...other,
        id: "restored",
        name: "옮긴 원고",
        tracking: false,
      };
      const projects = width === 320 ? ([] as (typeof restored)[]) : [other];
      let restoreFailed = true;
      await page.exposeFunction("bridge", (cmd: string, args?: unknown) => {
        if (cmd === "state")
          return { projects, restoreFailed, apps: [], autostart: false };
        calls.push(cmd);
        if (cmd === "reconnect_folder") {
          if (args && Object.keys(args).length) throw Error("Unexpected path");
          if (calls.length === 1) return null;
          if (calls.length === 2) throw "root_changed";
          if (calls.length === 3) throw "ambiguous";
          if (calls.length === 4) throw "overlap";
          projects.push(restored);
          restoreFailed = false;
          return restored.id;
        }
        if (cmd === "start_tracking") {
          restored.tracking = true;
          return;
        }
        throw Error(cmd);
      });
      await page.addInitScript(() =>
        Object.assign(window, {
          __TAURI_INTERNALS__: { invoke: Reflect.get(window, "bridge") },
        }),
      );
      await page.setViewportSize({ width, height: 680 });
      await page.goto("/");
      const reconnect = page.getByRole("button", {
        name: "이동한 폴더 다시 연결",
      });
      await expect(reconnect).toBeVisible();
      await expect(page.getByText(/자동 백업/)).toBeVisible();
      await page.screenshot({ path: info.outputPath("restore.png") });
      await reconnect.press("Enter");
      await expect.poll(() => calls.length).toBe(1);
      await expect(reconnect).toBeEnabled();
      await expect(page.getByText(/원래 폴더가 아닙니다/)).toHaveCount(0);
      await reconnect.press("Enter");
      await expect(page.getByRole("alert")).toContainText(
        "원래 폴더가 아닙니다",
      );
      await expect(reconnect).toBeEnabled();
      await reconnect.press("Enter");
      await expect(page.getByRole("alert")).toContainText(
        "연결 가능한 이력이 여러 개",
      );
      await expect(reconnect).toBeEnabled();
      await reconnect.press("Enter");
      await expect(page.getByRole("alert")).toContainText(
        "다른 이력이 있습니다",
      );
      await expect(reconnect).toBeEnabled();
      await reconnect.press("Enter");
      await expect(reconnect).toBeHidden();
      await expect(
        page.getByRole("heading", { name: "옮긴 원고" }),
      ).toBeVisible();
      await expect(page.getByRole("status")).toContainText("일시정지");
      const start = page.getByRole("button", {
        name: "작업 기록 시작",
        exact: true,
      });
      await expect(start).toBeVisible();
      expect(calls).toEqual(Array(5).fill("reconnect_folder"));
      await start.press("Enter");
      await expect(
        page.getByRole("button", { name: "작업 기록 일시 정지" }),
      ).toBeVisible();
      await expect(page.getByText(/일시정지/)).toHaveCount(0);
      expect(other.tracking).toBe(true);
    },
  );

for (const width of [320, 1024])
  test(
    "locked keys wait for a deliberate request at " + width,
    async ({ page }) => {
      const calls: number[] = [];
      let pending = 7;
      await page.exposeFunction(
        "bridge",
        (cmd: string, args?: { ticket: number }) => {
          if (cmd === "state")
            return {
              projects: [],
              apps: [],
              autostart: false,
              restoreFailed: true,
              keychain: pending
                ? { count: pending, ticket: 8 - pending, project: true }
                : undefined,
            };
          if (cmd === "authorize_keychain") {
            calls.push(args!.ticket);
            if (calls.length === 1) throw "key_unavailable";
            pending = 0;
            return;
          }
          throw Error(cmd);
        },
      );
      await page.addInitScript(() =>
        Object.assign(window, {
          __TAURI_INTERNALS__: { invoke: Reflect.get(window, "bridge") },
        }),
      );
      await page.setViewportSize({ width, height: 680 });
      await page.goto("/");
      const ask = page.getByRole("button", {
        name: "키체인 항목 1개 허용하기",
      });
      await expect(ask).toBeVisible({ timeout: 3500 });
      await expect(page.getByText(/키체인에서 7개/)).toBeVisible();
      await expect(page.getByText(/항상 허용/)).toBeVisible();
      await expect(
        page.getByRole("button", { name: "이동한 폴더 다시 연결" }),
      ).toHaveCount(0);
      expect(calls).toEqual([]);
      await ask.click();
      await expect(ask).toBeEnabled();
      await expect(page.getByRole("alert")).toContainText("잠금");
      expect(calls).toEqual([1]);
      await ask.click();
      await expect(ask).toHaveCount(0);
      await expect(page.getByText(/작업을 저장하고 앱을/)).toBeVisible();
      expect(calls).toEqual([1, 1]);
    },
  );
