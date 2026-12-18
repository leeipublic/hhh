import { test, expect, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";

// The recording screen with a synthetic host: a running session with apps,
// a folder of unsupported files, and a folder ready to import.
type Scenario = "active" | "unsupported" | "ready";

async function launch(page: Page, scenario: Scenario) {
  await page.addInitScript((scenario) => {
    const startedAt = new Date(2026, 11, 16, 14, 10).getTime();
    const elapsed = 1458000;
    const names = ["Photoshop", "Word", "메모"];
    const unsupported = scenario === "unsupported";
    const counts = {
      checked: unsupported ? 2 : 3,
      candidates: unsupported ? 0 : 2,
      formats: ["PSD", "DOCX"],
      unsupported: unsupported ? 2 : 1,
      excluded: 0,
      excludedFolders: 0,
    };
    const rows = [
      {
        id: 1,
        relative: "작업 파일/원고.docx",
        record: {
          observed_at: "2026-12-16T14:25:00Z",
          observation: {
            format: "docx",
            source: "local_snapshot",
            state: "changed",
            changes: { characters_added: 24, characters_removed: 0 },
          },
        },
      },
      {
        id: 2,
        relative: "작업 파일/표지.psd",
        record: {
          observed_at: "2026-12-16T14:32:00Z",
          observation: {
            format: "psd",
            source: "local_snapshot",
            state: "changed",
            changes: { layers_net_change: 2 },
          },
        },
      },
    ];
    const emptyReport = {
      total: 0,
      processed: 0,
      new_versions: 0,
      duplicates: 0,
      failed: 0,
      undated: 0,
      conflicts: 0,
      reasons: {},
    };
    const host = {
      tracking: scenario === "active",
      apps: scenario === "active",
      appsStopped: false,
      paused: false,
      imported: false,
    };
    // Per-app totals are sent only when the live detail is asked for.
    const live = (detail: unknown) => ({
      stopped: host.appsStopped,
      startedAt,
      end: elapsed,
      lastGood: elapsed,
      age: 0,
      count: 3,
      event: [1, "focus"],
      apps:
        detail === "p"
          ? names.map((name, i) => ({
              name,
              id: i + 1,
              running: [1458000, 1138000, 548000][i],
              foreground: [1138000, 320000, 0][i],
              front: i === 0,
              open: true,
            }))
          : undefined,
    });
    const invoke = async (cmd: string, args: any) => {
      switch (cmd) {
        case "state":
          return {
            apps: names,
            autostart: false,
            projects: [
              {
                id: "p",
                name: "여름의 모양",
                tracking: host.tracking,
                pending: 0,
                rows: scenario === "active" ? rows : [],
                scopeRevision: 0,
                startedAt: host.tracking || host.paused ? startedAt : null,
                elapsedMs: elapsed,
              },
            ],
            appRecording: {
              available: true,
              mode: "ask",
              active: host.apps ? ["p"] : [],
              live:
                host.apps || host.appsStopped ? { p: live(args?.detail) } : {},
            },
          };
        case "project_files":
          if (args.folder === undefined) return counts;
          return {
            entries: args.folder
              ? (unsupported
                  ? ["main.swift", "build.kt"]
                  : ["표지.psd", "원고.docx", "자료.jpg"]
                ).map((name) => ({
                  name,
                  folder: false,
                  supported: /psd|docx/.test(name),
                }))
              : [{ name: "작업 파일", folder: true }],
            more: false,
          };
        case "list_app_sessions":
          return [];
        case "import_history":
          if (args.input.kind === "start") host.imported = true;
          return {
            running: false,
            report: host.imported
              ? {
                  ...emptyReport,
                  counts,
                  total: 2,
                  processed: 2,
                  new_versions: 2,
                }
              : emptyReport,
          };
        case "start_tracking":
          Object.assign(host, {
            tracking: true,
            apps: args.apps.enabled,
            appsStopped: false,
          });
          return null;
        case "stop_session_apps":
          Object.assign(host, { apps: false, appsStopped: true });
          return null;
        case "pause_tracking":
          Object.assign(host, {
            tracking: false,
            apps: false,
            appsStopped: false,
            paused: true,
          });
          return null;
        default:
          return null;
      }
    };
    Object.assign(window, { __TAURI_INTERNALS__: { invoke } });
  }, scenario);
  await page.goto("/");
}

const front = (page: Page) =>
  page.getByText("지금 맨 앞에 있는 앱 · Photoshop");

test("live controls: help tip, app list fold, stopping apps and a files-only restart", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1100, height: 740 });
  await launch(page, "active");
  await page.getByRole("button", { name: "작업 파일 펼치기" }).click();
  await expect(front(page)).toBeVisible();

  const help = page.getByRole("button", { name: "실행 중인 앱 도움말" });
  const tip = page.getByRole("tooltip");
  await help.hover();
  await expect(tip).toContainText("이번 작업에서");
  await help.click();
  await page.mouse.move(0, 0);
  await page.keyboard.press("Escape");
  await expect(tip).toBeHidden();

  const fold = page.getByRole("button", { name: /작업 중 열려 있던 앱/ });
  await fold.press("Space");
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await fold.press("Enter");
  await expect(fold).toHaveAttribute("aria-expanded", "true");

  const filesOnly = page.getByText("파일만 기록 중", { exact: true });
  await page.getByRole("button", { name: "앱 기록만 중단" }).click();
  await expect(filesOnly).toBeVisible();
  await page.getByRole("button", { name: "작업 기록 일시 정지" }).click();
  await page.getByRole("button", { name: "작업 기록 다시 시작" }).click();
  await page.getByRole("button", { name: "파일만 기록", exact: true }).click();
  await expect(filesOnly).toBeVisible();
  // The file tree stays open through the restart.
  await expect(
    page.getByRole("button", { name: "작업 파일 접기" }),
  ).toBeVisible();
});

test("a folder without supported files says why in the tree and in the import", async ({
  page,
}) => {
  await launch(page, "unsupported");
  await page.getByRole("button", { name: "작업 파일 펼치기" }).click();
  await expect(page.getByText("미지원", { exact: true })).toHaveCount(2);
  await page
    .getByRole("main")
    .getByRole("button", { name: "과거 작업 가져오기" })
    .click();
  const dialog = page.getByRole("dialog");
  const reason = "2개 모두 지원하지 않는 형식";
  await expect(
    dialog.getByRole("button", { name: "파일 0개 가져오기" }),
  ).toHaveCount(0);
  await expect(dialog).toContainText(reason);
  await expect(
    dialog.getByRole("button", { name: "다른 폴더 선택" }),
  ).toBeVisible();
  await dialog.getByRole("button", { name: "지원 형식 보기" }).click();
  await expect(
    page
      .getByRole("dialog", { name: "지원하는 파일 형식" })
      .getByText("문서 · HWPX", { exact: false }),
  ).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toContainText(reason);
});

test("the import offers the counted files and reports what it added", async ({
  page,
}) => {
  await launch(page, "ready");
  await page
    .getByRole("main")
    .getByRole("button", { name: "과거 작업 가져오기" })
    .click();
  await page.getByRole("button", { name: "파일 2개 가져오기" }).click();
  await expect(
    page.getByText("새 기록 2건을 추가했어요.", { exact: false }),
  ).toBeVisible();
});

test("live time moves only with confirmed samples and fits a narrow dark window", async ({
  page,
}) => {
  await page.setViewportSize({ width: 320, height: 740 });
  await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  await launch(page, "active");
  await expect(front(page)).toBeVisible();
  const meter = page.locator(".grid .meter i").nth(1);
  const width = () => meter.evaluate((el) => (el as HTMLElement).style.width);
  const before = await width();
  // Each state reply now reports five more confirmed seconds; with
  // `sampleLost` the extra five seconds are a gap instead.
  await page.evaluate(() => {
    const bridge = Reflect.get(window, "__TAURI_INTERNALS__");
    const original = bridge.invoke;
    bridge.invoke = async (cmd: string, args: unknown) => {
      const reply = await original(cmd, args);
      if (cmd !== "state") return reply;
      const project = reply.projects[0];
      const live = reply.appRecording.live.p;
      project.elapsedMs += 5000;
      live.end += 5000;
      live.lastGood += 5000;
      if (live.apps) {
        live.apps[0].running += 5000;
        live.apps[0].foreground += 5000;
      }
      if (Reflect.get(window, "sampleLost")) {
        project.elapsedMs += 5000;
        live.end += 5000;
        Object.assign(live, {
          reason: "lost",
          age: 5000,
          gapCount: 1,
          gaps: [
            { channel: "both", reason: "lost", fromMs: 1463000, toMs: 1468000 },
          ],
        });
      }
      return reply;
    };
  });
  const clock = page.locator(".clock");
  const foreground = page.getByText("19분 3초", { exact: true });
  await expect(clock).toHaveText("00:24:23");
  await expect.poll(width).not.toBe(before);
  await expect(foreground).toBeVisible();
  await page.evaluate(() => Reflect.set(window, "sampleLost", true));
  await expect(page.getByText("파일 기록 중 · 앱 확인 필요")).toBeVisible();
  await expect(page.getByText(/확인하지 못한 구간 1개/)).toBeVisible();
  // Wall time goes on; app time stays at the last confirmed sample.
  await expect(clock).toHaveText("00:24:28");
  await expect(foreground).toBeVisible();
  await expect(front(page)).toBeHidden();
  expect(
    await page
      .locator("main")
      .evaluate((el) => el.scrollWidth - el.clientWidth),
  ).toBeLessThanOrEqual(0);
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa"])
    .analyze();
  expect(
    violations.map((v) => [
      v.id,
      v.nodes.map((n) => [n.target, n.failureSummary]),
    ]),
  ).toEqual([]);
});
