import { test, expect, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";

// App activity time is shown only after the person checks support in
// settings, and only for an app they allowed by its token. Any doubt about a
// reply (late, interrupted, malformed, expired, disconnected) hides the
// estimate. The bridge is synthetic and answers activity_* commands through
// the reply function each test passes in.

const tool = {
  token: "private-token",
  name: "미술 도구",
  mode: "off",
  seconds: 2820,
};
type Tool = typeof tool;
const supported = (item: Tool = tool) => ({
  status: "available",
  reason: null,
  apps: [{ ...item }],
});

async function openSettings(
  page: Page,
  reply: (cmd: string, args: Record<string, unknown>) => unknown,
) {
  const host = { offline: false };
  const calls: { cmd: string; args: unknown }[] = [];
  await page.exposeFunction(
    "activityHost",
    (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "state") {
        if (host.offline) throw Error("disconnected");
        return {
          projects: [
            { id: "p", name: "책", tracking: true, rows: [], pending: 0 },
          ],
          // Running app names are only displayed, never measured.
          apps: ["실행 표시 전용"],
          autostart: false,
        };
      }
      if (cmd === "history_storage" || !cmd.startsWith("activity_"))
        return null;
      calls.push({ cmd, args });
      return reply(cmd, args);
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "activityHost") },
    }),
  );
  await page.goto("/");
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  const settings = button("설정");
  await settings.press("Enter");
  const panel = page.getByRole("region", { name: "앱 활동 시간" });
  const check = button("활동 시간 지원 확인");
  await expect(check).toBeVisible();
  // Opening settings alone asks the host nothing.
  expect(calls).toEqual([]);
  return {
    host,
    calls,
    button,
    settings,
    panel,
    check,
    tool: panel.getByRole("group", { name: tool.name }),
  };
}

test("only an explicit grant for the app token shows time, and deleting asks first", async ({
  page,
}, info) => {
  let current = { ...tool };
  const {
    calls,
    button,
    tool: group,
    panel,
    check,
  } = await openSettings(page, (cmd, args) => {
    if (cmd === "activity_grant")
      current = {
        ...tool,
        mode: args.remember ? "remember" : "once",
        seconds: args.remember ? 2820 : 65,
      };
    else if (cmd === "activity_revoke" || cmd === "activity_delete")
      current = { ...tool };
    return supported(current);
  });
  await check.press("Enter");
  await expect(group).toContainText("꺼짐");
  await expect(panel).not.toContainText(/47분|실행 표시 전용|private-token/);

  await button("이번 실행만 허용").press("Enter");
  await expect(group).toContainText("오늘 앱 활동 약 1분");
  await expect(group).toContainText("이번 실행만 허용 중");
  await button("허용 철회").press("Enter");
  await expect(group).toContainText("꺼짐");
  await expect(panel).not.toContainText(/\d/);
  await button("계속 허용").press("Enter");
  await expect(group).toContainText("오늘 앱 활동 약 47분");
  await expect(group).toContainText("계속 허용 중");
  // The estimate stays in settings and never joins the work history.
  await expect(
    page.getByRole("region", { name: "작업 이력" }),
  ).not.toContainText("47분");

  await page.setViewportSize({ width: 320, height: 675 });
  await page.emulateMedia({ colorScheme: "dark" });
  await button("기록 삭제").press("Enter");
  await expect(panel).toContainText("모든 날짜 기록");
  await expect(button("취소")).toBeFocused();
  await page.screenshot({ path: info.outputPath("delete-confirm.png") });
  expect(await panel.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
  const { violations } = await new AxeBuilder({ page })
    .include('[aria-label="앱 활동 시간"]')
    .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(violations).toEqual([]);
  await button("취소").press("Enter");
  expect(calls).toHaveLength(4);
  await button("기록 삭제").press("Enter");
  await button("삭제 확인").press("Enter");
  await expect(panel).toContainText("기록을 삭제했습니다");
  await expect(panel).not.toContainText(/\d/);
  const token = tool.token;
  expect(calls.slice(1)).toEqual([
    { cmd: "activity_grant", args: { token, remember: false } },
    { cmd: "activity_revoke", args: { token } },
    { cmd: "activity_grant", args: { token, remember: true } },
    { cmd: "activity_delete", args: { token } },
  ]);
});

test("late, interrupted or malformed replies and failed actions never show an estimate", async ({
  page,
}) => {
  const allowed = { ...tool, mode: "remember" };
  let release: (value: unknown) => void = () => {};
  let reply: unknown = supported(allowed);
  const {
    panel,
    button,
    check,
    tool: group,
  } = await openSettings(page, (cmd) => {
    if (cmd === "activity_grant") throw Error("private-error");
    return reply;
  });
  await check.click();
  await expect(panel).toContainText("47분");

  // A second check that is still waiting hides the first answer.
  reply = new Promise((resolve) => (release = resolve));
  await check.click();
  await expect(panel).not.toContainText("47분");
  reply = { ...supported(allowed), status: "interrupted" };
  await check.click();
  await expect(panel).toContainText("중단");
  // The late answer to the earlier check is ignored.
  release(supported(allowed));
  await expect(panel).not.toContainText(/47분|미술 도구/);

  const malformed = [
    { ...supported(allowed), status: "disabled", reason: "session_unverified" },
    { ...supported(allowed), reason: "session_unavailable" },
    { ...supported(allowed), apps: [allowed, allowed] },
    { ...supported(allowed), apps: [allowed, { ...allowed, token: "other" }] },
    supported({ ...allowed, seconds: -1 }),
    supported({ ...allowed, name: "/secret/file" }),
  ];
  for (const value of malformed) {
    reply = value;
    await check.click();
    await expect(panel).toContainText(/측정하지 않습니다|다시 확인하세요/);
    await expect(panel).not.toContainText(/47분|미술 도구|secret/);
    await expect(group).toHaveCount(0);
  }

  // A rejected grant shows neither the host's error nor the app.
  reply = supported();
  await check.click();
  await button("계속 허용").click();
  await expect(panel).toContainText("다시 확인하세요");
  await expect(panel).not.toContainText(/private-error|미술 도구|47분/);
  // A revoke answered with the app still allowed is not a success.
  reply = supported(allowed);
  await check.click();
  await button("허용 철회").click();
  await expect(panel).toContainText("다시 확인하세요");
  await expect(panel).not.toContainText("47분");
});

test("leaving the window, reopening settings, timeouts and old answers all need a new check", async ({
  page,
}) => {
  await page.clock.install();
  let reply: unknown = supported({ ...tool, mode: "once" });
  const { calls, check, settings, panel } = await openSettings(
    page,
    () => reply,
  );
  await check.press("Enter");
  await expect(panel).toContainText("47분");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await expect(panel).not.toContainText("47분");
  await check.press("Enter");
  await expect(panel).toContainText("47분");
  // An answer older than 30 seconds expires.
  await page.clock.fastForward(31000);
  await expect(panel).not.toContainText("47분");
  await settings.click();
  await settings.click();
  await expect(panel).not.toContainText("47분");
  // A check without an answer for 10 seconds gives up.
  let release: (value: unknown) => void = () => {};
  reply = new Promise((resolve) => (release = resolve));
  await check.click();
  await expect(panel).toContainText("확인하고 있습니다");
  await page.clock.fastForward(11000);
  await expect(panel).toContainText("다시 확인하세요");
  release(supported({ ...tool, mode: "once" }));
  await expect(panel).not.toContainText("47분");
  expect(calls).toHaveLength(3);
});

test("losing the host hides the estimate and reconnecting does not show it again", async ({
  page,
}) => {
  const { host, check, panel, calls } = await openSettings(page, () =>
    supported({ ...tool, mode: "remember" }),
  );
  await check.click();
  await expect(panel).toContainText("47분");
  host.offline = true;
  await expect(check).toHaveAttribute("aria-disabled", "true");
  await expect(panel).not.toContainText("47분");
  host.offline = false;
  await expect(check).toHaveAttribute("aria-disabled", "false");
  await expect(panel).not.toContainText("47분");
  expect(calls).toHaveLength(1);
});

test("yesterday's estimate disappears at midnight in a window left open", async ({
  page,
}) => {
  const beforeMidnight = await page.evaluate(() =>
    new Date(2026, 10, 1, 23, 59, 50).getTime(),
  );
  await page.clock.install({ time: beforeMidnight });
  const { check, panel } = await openSettings(page, () =>
    supported({ ...tool, mode: "once" }),
  );
  await check.click();
  await expect(panel).toContainText("47분");
  await page.clock.fastForward(11000);
  await expect(panel).not.toContainText("47분");
  await expect(panel).toContainText("다시 보려면");
});

test("an action answered for a restarted app token is not confirmed", async ({
  page,
}) => {
  const { check, panel, button } = await openSettings(page, (cmd) =>
    cmd === "activity_support"
      ? supported({ ...tool, mode: "once" })
      : supported({ ...tool, token: "restarted" }),
  );
  for (const action of ["허용 철회", "기록 삭제"]) {
    await check.click();
    await button(action).click();
    if (action === "기록 삭제") await button("삭제 확인").click();
    await expect(panel).toContainText("확인하지 못했습니다");
    await expect(panel).not.toContainText(/철회했습니다|삭제했습니다|47분/);
  }
});

test("managing all apps works without measurement support and confirms each scope", async ({
  page,
}, info) => {
  const unsupported = {
    status: "disabled",
    reason: "session_unverified",
    apps: [],
  };
  let reply: unknown = unsupported;
  const { panel, button, check, calls } = await openSettings(page, () => reply);
  const resets = () => calls.filter((c) => c.cmd === "activity_reset");
  const revokeAll = button("모든 앱 허용 철회");
  const eraseAll = button("모든 앱 기록 삭제");
  await check.click();
  await expect(panel).toContainText("잠금");
  await expect(revokeAll).toHaveCount(0);
  await expect(eraseAll).toHaveCount(0);

  reply = { ...unsupported, canManage: true };
  await check.click();
  await revokeAll.press("Enter");
  await expect(panel).toContainText("기존 기록은 유지");
  await button("취소").press("Enter");
  expect(resets()).toEqual([]);
  await revokeAll.press("Enter");
  await button("전체 철회 확인").press("Enter");
  await expect(panel).toContainText("모든 앱의 허용을 철회했습니다");

  reply = {
    ...unsupported,
    status: "interrupted",
    reason: "session_unavailable",
    canManage: true,
  };
  await check.click();
  await expect(panel).toContainText("중단");
  await page.setViewportSize({ width: 320, height: 675 });
  await eraseAll.press("Enter");
  await expect(panel).toContainText("모든 날짜");
  await expect(button("취소")).toBeFocused();
  await page.screenshot({ path: info.outputPath("erase-all.png") });
  reply = { ...unsupported, canManage: false };
  await button("전체 삭제 확인").press("Enter");
  await expect(panel).toContainText("모든 앱의 활동 기록을 삭제했습니다");
  await expect(eraseAll).toHaveCount(0);
  expect(resets()).toEqual([
    { cmd: "activity_reset", args: { erase: false } },
    { cmd: "activity_reset", args: { erase: true } },
  ]);
});

test("a rejected reset, or one answered as still allowed, is not reported as done", async ({
  page,
}) => {
  let rejects = true;
  const { panel, button, check } = await openSettings(page, (cmd) => {
    if (cmd === "activity_reset" && rejects) throw Error("private-failure");
    return { ...supported({ ...tool, mode: "once" }), canManage: true };
  });
  for (const fail of [true, false]) {
    rejects = fail;
    await check.click();
    await button("모든 앱 기록 삭제").press("Enter");
    await button("전체 삭제 확인").press("Enter");
    await expect(panel).toContainText("확인하지 못했습니다");
    await expect(panel).not.toContainText(/삭제했습니다|47분|private-failure/);
  }
});
