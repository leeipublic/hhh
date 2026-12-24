import { AxeBuilder } from "@axe-core/playwright";
import { expect, test, type Locator, type Page } from "@playwright/test";

const projectName = "종이 정류장";
const first = "첫 문장.docx";
const second = "기다림의끝에남은아주긴이름을가진마지막정류장의풍경.docx";

function row(id: number, file: string, added: number, rescan = false) {
  const at = new Date(Date.UTC(2026, 11, 14, 1, id)).toISOString();
  return {
    id,
    relative: `원고/${file}`,
    record: {
      ...(rescan ? { analyzed_at: at } : { observed_at: at }),
      observation: {
        source: rescan ? "rescan" : "local_snapshot",
        state: "changed",
        changes: { characters_added: added, characters_removed: 0 },
      },
    },
  };
}

async function desktop(
  page: Page,
  options: { delay?: number; rejectLaunch?: boolean } = {},
) {
  const project = {
    id: "ab".repeat(32),
    name: projectName,
    tracking: false,
    pending: 0,
    pendingFiles: undefined as string[] | undefined,
    rows: [row(1, first, 1), row(2, second, 0)],
    error: null,
  };
  const state = {
    projects: [] as (typeof project)[],
    apps: ["Word"],
    autostart: false,
  };
  const commands: string[] = [];
  const exclusions: unknown[] = [];
  const exports: number[] = [];
  await page.exposeFunction(
    "desktopCommand",
    async (cmd: string, args: Record<string, unknown> = {}) => {
      if (cmd === "state") {
        const snapshot = structuredClone(state);
        if (options.delay)
          await new Promise((resolve) => setTimeout(resolve, options.delay));
        return snapshot;
      }
      if (cmd === "pending_page") {
        const files = project.pendingFiles ?? [];
        return {
          total: files.length,
          files: args.countOnly ? [] : files.slice(0, 3),
          next: null,
        };
      }
      commands.push(cmd);
      if (cmd === "activity_support") return "session_unverified";
      if (cmd === "choose_folder") {
        const selected =
          state.projects.length === 0
            ? project
            : {
                ...project,
                id: "cd".repeat(32),
                name: "포스터",
                rows: [],
                tracking: false,
              };
        state.projects.push(selected);
        return selected.id;
      }
      if (cmd === "set_autostart" && typeof args.enabled === "boolean") {
        if (options.rejectLaunch) throw "autostart";
        state.autostart = args.enabled;
        return;
      }
      const target = state.projects.find((item) => item.id === args.id);
      if (!target) throw new Error(`Unknown project in ${cmd}`);
      switch (cmd) {
        case "start_tracking":
          exclusions.push(args.exclusions);
          target.tracking = true;
          if (commands.includes("pause_tracking"))
            target.rows.push(row(3, first, 3, true));
          return;
        case "pause_tracking":
          target.tracking = false;
          return;
        case "export_record":
          if (typeof args.rowId === "number") {
            exports.push(args.rowId);
            return;
          }
      }
      throw new Error(`Unexpected IPC command: ${cmd}`);
    },
  );
  await page.addInitScript(() => {
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "desktopCommand") },
    });
  });
  await page.goto("/");
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  return {
    exclusions,
    state,
    project,
    commands,
    exports,
    button,
    choose: button("폴더 선택"),
    start: button("작업 기록 시작"),
    pause: button("작업 기록 일시 정지"),
    log: page.getByRole("main"),
  };
}

async function focusByKeyboard(
  page: Page,
  target: Locator,
  key: "Tab" | "Shift+Tab" = "Tab",
) {
  await expect(target).toBeVisible();
  for (
    let i = 0;
    i < 20 && !(await target.evaluate((el) => el.matches(":focus")));
    i++
  ) {
    await page.keyboard.press(key);
  }
  await expect(target).toBeFocused();
}

async function activateByKeyboard(page: Page, target: Locator) {
  await focusByKeyboard(page, target);
  await expect(target).toBeEnabled();
  await page.keyboard.press("Enter");
}

async function checkAccessibility(page: Page) {
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(
    violations.map(({ id, nodes }) => ({
      id,
      failures: nodes.map(({ target, failureSummary }) => ({
        target,
        failureSummary,
      })),
    })),
  ).toEqual([]);
}

test("keyboard-only start, pause and resume label the gap as a rescan", async ({
  page,
}, info) => {
  const { choose, start, pause, log, commands } = await desktop(page);
  await expect(choose).toBeVisible();
  await page.screenshot({ path: info.outputPath("empty.png") });
  await checkAccessibility(page);
  await activateByKeyboard(page, choose);
  await activateByKeyboard(page, start);
  // The host refreshes the controls asynchronously after the start command.
  await expect(pause).toBeEnabled();
  const help = page.getByRole("button", { name: "실행 중인 앱 도움말" });
  await focusByKeyboard(page, help, "Shift+Tab");
  await expect(page.getByRole("tooltip")).toContainText(
    "목록에 보여도 사용 시간이 자동으로 기록되지는 않아요.",
  );
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tooltip")).toBeHidden();
  await expect(help).toBeFocused();
  await expect(pause).toHaveAccessibleDescription(/프로젝트 전체/);
  await activateByKeyboard(page, pause);
  await expect(start).toBeEnabled();
  await expect(log).not.toContainText("재검사");
  await activateByKeyboard(page, start);
  await expect(log).toContainText("재검사");
  await expect(log).toContainText("본문 3자 추가");
  expect(commands).toEqual([
    "choose_folder",
    "start_tracking",
    "pause_tracking",
    "start_tracking",
  ]);
});

test("keyboard focus returning to help cancels the pending dismissal", async ({
  page,
}) => {
  await page.clock.install();
  const { choose, start, pause } = await desktop(page);
  await activateByKeyboard(page, choose);
  await activateByKeyboard(page, start);
  await expect(pause).toBeEnabled();
  const help = page.getByRole("button", { name: "실행 중인 앱 도움말" });
  const tip = page.getByRole("tooltip");
  await focusByKeyboard(page, help, "Shift+Tab");

  // Keep the round trip inside the dismissal delay even on a busy host.
  const now = await page.evaluate(() => Date.now());
  await page.clock.pauseAt(new Date(now + 5000));
  await page.keyboard.press("Tab");
  await expect(help).not.toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await expect(help).toBeFocused();
  await expect(tip).toBeVisible();
  await page.clock.runFor(250);
  await expect(help).toBeFocused();
  await expect(tip).toContainText(
    "목록에 보여도 사용 시간이 자동으로 기록되지는 않아요.",
  );

  await page.keyboard.press("Tab");
  await page.clock.runFor(250);
  await expect(tip).toBeHidden();
});

test("file selection filters the log while its sibling keeps receiving saves", async ({
  page,
}) => {
  const { choose, start, pause, button, log, project, commands } =
    await desktop(page);
  await choose.click();
  await start.click();
  await expect(pause).toBeVisible();
  await button("원고").click();
  await expect(log).toContainText("본문 변화 없음");
  await button(first).click();
  await expect(log).toContainText("본문 1자 추가");
  await expect(log).not.toContainText("본문 변화 없음");
  await expect(
    page.getByText("프로젝트 전체 기록 중 · 선택한 위치만 표시"),
  ).toBeVisible();
  project.rows.push(row(3, second, 4));
  await button(projectName).click();
  await expect(log).toContainText("본문 4자 추가");
  await expect(log).toContainText("본문 1자 추가");
  await expect(pause).toBeVisible();
  expect(commands).toEqual(["choose_folder", "start_tracking"]);
});

test("switching projects leaves the original folder tracking independently", async ({
  page,
}) => {
  const { choose, start, pause, project, state, log, commands, button } =
    await desktop(page);
  await choose.click();
  await start.click();
  await expect(pause).toBeVisible();
  const other = {
    ...project,
    id: "cd".repeat(32),
    name: "포스터",
    rows: [],
    tracking: false,
  };
  state.projects.push(other);
  await button(other.name).click();
  await expect(start).toBeVisible();
  await expect(log).not.toContainText("본문 1자 추가");
  project.rows.push(row(3, first, 7));
  await button(projectName).click();
  await expect(pause).toBeVisible();
  await expect(log).toContainText("본문 7자 추가");
  expect(commands).toEqual(["choose_folder", "start_tracking"]);
});

test("export targets the filtered record and autostart requires a separate opt-in", async ({
  page,
}) => {
  const { choose, button, log, commands, exports, state } = await desktop(page);
  await choose.click();
  await button(second).click();
  await log.getByRole("button", { name: "기록 내보내기" }).click();
  await expect.poll(() => exports).toEqual([2]);
  await button("설정").click();
  const autostart = page.getByRole("checkbox", { name: "로그인할 때 실행" });
  await expect(autostart).not.toBeChecked();
  expect(commands).toEqual(["choose_folder", "export_record"]);
  await autostart.check();
  await expect.poll(() => state.autostart).toBe(true);
  await autostart.uncheck();
  await expect.poll(() => state.autostart).toBe(false);
});

test("two completed analyses replace pending work without moving the reader", async ({
  page,
}) => {
  const { project, choose, start, pause, log } = await desktop(page);
  project.rows = Array.from({ length: 50 }, (_, i) =>
    row(i + 1, i % 2 ? first : second, i + 1),
  );
  await choose.click();
  await start.click();
  await expect(pause).toBeVisible();
  const history = log.getByLabel("작업 이력", { exact: true });
  const position = () => history.evaluate((el) => el.scrollTop);
  await history.evaluate((el) => {
    el.scrollTop = 200;
  });
  await expect.poll(position).toBe(200);
  project.pendingFiles = ["원고/temp1.docx", "원고/temp2.docx"];
  project.pending = 2;
  await expect(log).toContainText("분석 중");
  await log.getByRole("button", { name: "분석 중 · 2건" }).click();
  await expect(log).toContainText("temp1.docx");
  await expect(log).toContainText("temp2.docx");
  await page.keyboard.press("Escape");
  project.pendingFiles = [];
  project.rows.push(row(51, first, 51), row(52, second, 52));
  project.pending = 0;
  await expect(log).toContainText("새 기록 2건");
  await expect(log).not.toContainText("분석 중");
  await expect.poll(position).toBe(200);
  await log.getByText("새 기록 2건").click();
  await expect(
    log.getByText("본문 51자 추가", { exact: true }),
  ).toBeInViewport();
  await expect(
    log.getByText("본문 52자 추가", { exact: true }),
  ).toBeInViewport();
  project.rows.push(row(53, first, 53));
  await expect(
    log.getByText("본문 53자 추가", { exact: true }),
  ).toBeInViewport();
});

for (const width of [320, 390, 768, 1024, 1440]) {
  for (const colorScheme of ["light", "dark"] as const) {
    test(`work log at ${width}px in ${colorScheme} mode`, async ({
      page,
    }, info) => {
      await page.setViewportSize({ width, height: 800 });
      await page.emulateMedia({ colorScheme });
      const { choose, log, button } = await desktop(page);
      await choose.click();
      await expect(log).toContainText("본문 1자 추가");
      await expect(log).toContainText("본문 변화 없음");
      const overflow = () =>
        page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      expect(await overflow()).toBeLessThanOrEqual(0);
      await page.screenshot({ path: info.outputPath("log.png") });
      if (width === 1440 || width === 320) await checkAccessibility(page);
      if (width <= 850) {
        await expect(button(first)).toBeHidden();
        await button("파일 목록").click();
        await expect(button(first)).toBeVisible();
        await page.screenshot({ path: info.outputPath("tree.png") });
      }
      await expect(button(second)).toBeVisible();
      expect(await overflow()).toBeLessThanOrEqual(0);
      await button(second).click();
      await expect(log).not.toContainText("본문 1자 추가");
      await expect(log).toContainText("본문 변화 없음");
    });
  }
}

test("slow snapshots still reach the work log", async ({ page }) => {
  const { state, project, log } = await desktop(page, { delay: 850 });
  state.projects.push(project);
  await expect(log).toContainText("본문 1자 추가", { timeout: 4000 });
});

test("folder choice activates the new project and expanding another tree preserves selection", async ({
  page,
}) => {
  const { choose, start, log, button, state, project } = await desktop(page);
  await choose.click();
  await expect(start).toBeVisible();
  await choose.click();
  await expect(log.getByRole("heading", { name: "포스터" })).toBeVisible();
  await button(projectName + " 펼치기").click();
  await expect(log.getByRole("heading", { name: "포스터" })).toBeVisible();
  await start.click();
  await expect.poll(() => state.projects[1]?.tracking).toBe(true);
  expect(project.tracking).toBe(false);
});

test("widening the drawer restores access to the work log", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 800 });
  const { choose, button, start } = await desktop(page);
  await choose.click();
  await button("파일 목록").click();
  await expect(button(first)).toBeVisible();
  await page.setViewportSize({ width: 1024, height: 800 });
  await expect(page.locator("main")).toHaveJSProperty("inert", false);
  await start.click();
});

test("autostart rejection restores the saved choice", async ({ page }) => {
  const { button, state } = await desktop(page, { rejectLaunch: true });
  await button("설정").click();
  const launch = page.getByRole("checkbox");
  await launch.click();
  await expect(page.getByRole("alert")).toContainText("로그인할 때 실행");
  await expect(launch).not.toBeChecked();
  expect(state.autostart).toBe(false);
});
test("apply exclusions only when starting the selected project", async ({
  page,
}) => {
  const { choose, button, start, exclusions, pause } = await desktop(page);
  await choose.click();
  await button("설정").click();
  await page.getByLabel("제외 경로 추가").fill("개인\n초안/비공개.docx");
  expect(exclusions).toEqual([]);
  await start.click();
  await expect(pause).toBeVisible();
  expect(exclusions).toEqual([["개인", "초안/비공개.docx"]]);
});

test("restore the reading position after returning from a file filter", async ({
  page,
}) => {
  const { project, choose, log, button } = await desktop(page);
  project.rows = Array.from({ length: 50 }, (_, i) =>
    row(i + 1, i % 2 ? first : second, i + 1),
  );
  await choose.click();
  const history = log.getByLabel("작업 이력", { exact: true });
  const position = () => history.evaluate((el) => el.scrollTop);
  await history.evaluate((el) => {
    el.scrollTop = 315;
  });
  await expect.poll(position).toBe(315);
  await button(first).click();
  await expect(log).not.toContainText("본문 1자 추가");
  project.rows.push(row(51, second, 51));
  await button(projectName).click();
  await expect(log).toContainText("본문 51자 추가");
  await expect.poll(position).toBe(315);
  await expect(log).toContainText("새 기록 1건");
});
test("art_10 keeps local history separate from the comparison", async ({
  page,
}, info) => {
  const { project, choose, log } = await desktop(page);
  const art = project.rows[0];
  art.relative = "달의 정원.psd";
  Object.assign(art, { history: ["created", "saved"] });
  Object.assign(art.record.observation, {
    format: "psd",
    changes: { layers_net_change: 0, mask_changed: true },
  });
  await choose.click();
  await expect(log).toContainText("레이어 수 동일 · 마스크 변경");
  await log.getByText("파일 내 편집 이력 · 기기 전용").click();
  await expect(log).toContainText("생성 → 저장");
  await checkAccessibility(page);
  await page.screenshot({ path: info.outputPath("art.png") });
});
test("activity_12 diagnostics require a click and leave tracking unchanged", async ({
  page,
}) => {
  const { commands, button, choose, start } = await desktop(page);
  await choose.click();
  await button("설정").click();
  expect(commands).not.toContain("activity_support");
  await button("활동 시간 지원 확인").click();
  await expect(page.getByText(/잠금.*측정하지/)).toBeVisible();
  await expect(start).toBeVisible();
  expect(commands.filter((c) => c === "activity_support")).toHaveLength(1);
});

test("S58 shows scene counts and signed changes without inventing a damaged count", async ({
  page,
}) => {
  const { project, choose, log } = await desktop(page);
  project.rows = [
    { state: "baseline", metrics: { nodes: 1 } },
    { state: "changed", changes: { nodes_net_change: 1 } },
    { state: "changed", changes: { nodes_net_change: -1 } },
    { state: "changed", limits: ["damaged"] },
  ].map((observation, i) => {
    const item = row(i + 1, "game.tscn", 0);
    Object.assign(item.record, {
      observation: { format: "tscn", source: "local_snapshot", ...observation },
    });
    return item;
  });
  await choose.click();
  for (const label of ["노드 1개", "노드 +1개", "노드 -1개"])
    await expect(log).toContainText(label);
  await expect(log).not.toContainText("노드 0개");
});

test("damaged and limited files have distinct recovery guidance", async ({
  page,
}) => {
  const { project, choose, log } = await desktop(page);
  Object.assign(project, { error: "damaged" });
  await choose.click();
  await log.getByText("일부 파일이 불완전합니다.").click();
  await expect(log.getByText(/저장이 끝난 뒤/)).toBeVisible();
  Object.assign(project, { error: "limited" });
  await expect(
    log.getByText("일부 파일이 분석 한도를 넘었습니다."),
  ).toBeVisible();
  await expect(log).not.toContainText("권한을 확인하고 다시 시도하세요.");
});
