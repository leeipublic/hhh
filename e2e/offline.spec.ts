import { test, expect } from "@playwright/test";

for (const journal of [false, true]) {
  test(
    journal
      ? "settings remain available without an account"
      : "local scenes require no service",
    async ({ page, baseURL }) => {
      const network: string[] = [];
      const unexpected: string[] = [];
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(e.message));
      await page.route("**/*", async (route) => {
        const url = new URL(route.request().url());
        if (url.origin === new URL(baseURL!).origin) return route.continue();
        network.push(url.origin);
        await route.abort();
      });
      await page.exposeFunction(
        "desktopCommand",
        (cmd: string, args?: { input?: { op?: string } }) => {
          if (cmd === "state")
            return {
              projects: [
                {
                  id: "p",
                  name: "봄의 기록",
                  tracking: false,
                  rows: [],
                  pending: 0,
                  error: null,
                },
              ],
              apps: [],
              scenes: true,
              autostart: false,
              sharing: true,
              restoreSession: true,
              journal: journal
                ? {
                    active: {},
                    settings: { enabled: false, resume: true, minutes: 5 },
                    revision: 1,
                    supported: true,
                    error: false,
                  }
                : undefined,
              appRecording: { mode: "ask", available: false, active: [] },
            };
          if (cmd === "work_history") return [];
          if (cmd === "pending_page")
            return { files: [], total: 0, next: null };
          if (cmd === "scene_action") {
            const op = args?.input?.op;
            if (op === "image")
              return "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMB/awKkO8AAAAASUVORK5CYII=";
            if (op === "verify") return {};
            if (op === "list")
              return {
                enabled: true,
                items: [1, 2, 3].map((id) => ({
                  id,
                  version: id,
                  date: "2026-12-15",
                  source: "observed",
                  favorite: false,
                  palette: [id],
                })),
              };
            unexpected.push(String(op));
          }
          if (/publish|share|auth|login|session_restore/.test(cmd))
            unexpected.push(cmd);
          return null;
        },
      );
      await page.addInitScript(() =>
        Object.assign(window, {
          __TAURI_INTERNALS__: {
            invoke: Reflect.get(window, "desktopCommand"),
          },
        }),
      );
      await page.goto("/");
      const button = (name: string) =>
        page.getByRole("button", { name, exact: true });
      if (journal) {
        await button("설정").click();
        await button("개인정보").click();
        await expect(
          page.getByText("작업 기록은 이 기기에만 저장돼요."),
        ).toBeVisible();
        await button("앱 정보").click();
        await expect(page.getByText("오프라인 · v0.1.0")).toBeVisible();
        await button("설정 닫기").click();
      } else {
        await button("작품 이야기 만들기").click();
        await button("초안에서 제외").nth(1).click();
        await expect(page.getByText("작품 이야기 · 2장")).toBeVisible();
        await page.getByText("기록의 근거 보기").click();
        await button("기기 기록 검사").click();
        await expect(
          page.getByText("남아 있는 장면과 버전의 연결을 확인했습니다."),
        ).toBeVisible();
      }
      await expect(
        page.getByRole("button", {
          name: /로그인하기|게시|공개 승인|크리에이터 존|공유|내 hhh 페이지 연결/,
        }),
      ).toHaveCount(0);
      expect(errors).toEqual([]);
      expect(unexpected).toEqual([]);
      expect(network).toEqual([]);
    },
  );
}
