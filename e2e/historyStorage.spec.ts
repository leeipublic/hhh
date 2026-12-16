import { expect, test } from "@playwright/test";

for (const width of [320, 1100]) {
  test(
    "history status exposes only selected counts, even after late replies at " +
      width,
    async ({ page }, info) => {
      const calls: string[] = [];
      let release!: () => void;
      const pending = new Promise<void>((r) => (release = r));
      const projects = ["원고", "삽화"].map((name, i) => ({
        id: String(i),
        name,
        tracking: false,
        rows: [],
        pending: 0,
        error: null,
      }));
      await page.exposeFunction(
        "desktopCommand",
        async (cmd: string, args?: { id: string }) => {
          if (cmd === "state") return { apps: [], projects, autostart: false };
          if (
            cmd !== "history_storage" ||
            !args ||
            Object.keys(args).join() !== "id"
          )
            throw Error(cmd);
          calls.push(args.id);
          if (calls.length === 2) await pending;
          if (args.id === "1") return null;
          if (calls.length === 4) throw Error("private path or key");
          return {
            current: { schema: 1, total: 7 },
            staged: {
              schema: 2,
              mapped: 3,
              total: 6,
              complete: false,
              forward_only: false,
            },
          };
        },
      );
      await page.addInitScript(() =>
        Object.assign(window, {
          __TAURI_INTERNALS__: {
            invoke: Reflect.get(window, "desktopCommand"),
          },
        }),
      );
      await page.setViewportSize({ width, height: width === 320 ? 480 : 740 });
      await page.goto("/");
      await page.getByRole("button", { name: "설정", exact: true }).click();
      const button = page.getByRole("button", { name: "이력 저장 상태 확인" });
      await button.press("Enter");
      await expect(
        page.getByText(
          "현재 이력 7건 · 기존 형식 유지. 복제본 이관 중 · 3/6건",
        ),
      ).toBeVisible();
      await expect(button).toBeFocused();
      await page.screenshot({ path: info.outputPath("status.png") });
      await button.press("Enter");
      await expect(button).toBeDisabled();
      const switchProject = async (name: string) => {
        if (width === 320)
          await page
            .getByRole("button", { name: "파일 목록", exact: true })
            .click();
        await page.getByRole("button", { name, exact: true }).click();
      };
      await switchProject("삽화");
      await button.click();
      await expect(page.getByText(/아직 저장된 이력/)).toBeVisible();
      release();
      await switchProject("원고");
      await button.click();
      await expect(
        page.getByText(/이력 저장 상태를 확인하지 못했습니다/),
      ).toBeVisible();
      await expect(page.getByText(/복제본 이관|private path/)).toHaveCount(0);
      expect(calls).toEqual(["0", "0", "1", "0"]);
    },
  );
}

test("migration progress never implies cutover and stale copies cannot be selected", async ({
  page,
}, info) => {
  const current = { schema: 1, total: 7 };
  const copy = {
    schema: 2,
    mapped: 7,
    total: 7,
    complete: true,
    forward_only: false,
  };
  let report: unknown;
  const calls: string[] = [];
  await page.exposeFunction("storageCheck", (cmd: string, args?: unknown) => {
    if (cmd === "state")
      return {
        apps: [],
        autostart: false,
        projects: [
          {
            id: "p",
            name: "원고",
            rows: [],
            tracking: false,
            pending: 0,
            error: null,
          },
        ],
      };
    calls.push(JSON.stringify({ cmd, args }));
    return report;
  });
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "storageCheck") },
    }),
  );
  await page.setViewportSize({ width: 320, height: 480 });
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto("/");
  await page.getByRole("button", { name: "설정", exact: true }).click();
  const check = page.getByRole("button", { name: "이력 저장 상태 확인" });
  const status = page.getByRole("status").filter({ hasText: "현재 이력" });
  let checks = 0;
  const verify = async (response: unknown, message: string) => {
    report = response;
    await check.press("Enter");
    checks++;
    await expect(status).toHaveText(
      "현재 이력 7건 · 기존 형식 유지. " + message,
    );
    await expect(check).toBeEnabled();
    await expect(check).toBeFocused();
    expect(await status.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(
      0,
    );
  };
  const complete = { current, staged: copy };
  await verify(complete, "복제본 이관 완료 · 7/7건");
  await verify(
    {
      ...complete,
      staged_state: "staged",
      staged: { ...copy, complete: false, mapped: 2 },
    },
    "복제본 이관 중 · 2/7건",
  );
  await verify(
    { ...complete, staged_state: "staged" },
    "복제본 이관 완료 · 7/7건",
  );
  await verify(
    { ...complete, staged_state: "selected" },
    "복제본 읽기 선택 · 7/7건. 읽을 때 백업과 폴더를 다시 확인합니다.",
  );
  await verify(
    { ...complete, staged_state: "reverted" },
    "기존 형식 읽기로 복귀했습니다.",
  );
  const stale = "이력 원본이 바뀌어 복제본으로 전환할 수 없습니다.";
  await verify({ ...complete, staged_state: "stale" }, stale);
  await status.scrollIntoViewIfNeeded();
  await page.screenshot({ path: info.outputPath("stale.png") });
  await verify({ current, staged: null, staged_state: "stale" }, stale);
  const forward = "복제본에 쓰기를 시작해 이전 형식으로 돌아갈 수 없습니다.";
  await verify({ ...complete, staged_state: "forward_only" }, forward);
  await verify({ current, staged: { ...copy, forward_only: true } }, forward);
  await verify(
    { ...complete, staged_state: "/private/path" },
    "복제본 전환 상태를 확인할 수 없습니다.",
  );
  await verify(
    {
      ...complete,
      staged_state: "selected",
      staged: { ...copy, complete: false, mapped: 6 },
    },
    "복제본 전환 상태를 확인할 수 없습니다.",
  );
  report = { current: { schema: 1, total: "/private/path" }, staged: null };
  await check.press("Enter");
  checks++;
  await expect(
    page.getByText(/이력 저장 상태를 확인하지 못했습니다/),
  ).toBeVisible();
  await expect(page.getByText("/private/path")).toHaveCount(0);
  expect(calls).toEqual(
    Array(checks).fill(
      JSON.stringify({ cmd: "history_storage", args: { id: "p" } }),
    ),
  );
});
