import { expect, test, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";

// Running app icons fall back to a tile when the host has none, a finished
// app session opens its timeline with the gap it recorded, and opening a
// file's details keeps the scroll position and focus. The host replies
// follow the local commands in app_sessions/projection.rs: list_app_sessions
// with a cursor, and preview_session_apps without any destination. Both
// sessions were saved without app icons, so the host marks them legacy; the
// second is an older record saved without a start time, which the host sends
// as startedAt: null.

async function launch(page: Page) {
  await page.addInitScript(() => {
    const start = new Date();
    start.setHours(14, 10, 0, 0);
    const top = [
      { name: "Photoshop", iconKey: null },
      { name: "Word", iconKey: null },
    ];
    const started: Record<string, number | null> = {
      one: start.getTime(),
      two: null,
    };
    const save = (
      id: number,
      file: string,
      minute: string,
      changes: object,
    ) => ({
      id,
      epoch: 1,
      relative: "작업 파일/" + file,
      record: {
        observed_at: `2026-12-16T14:${minute}:00Z`,
        observation: {
          format: file.split(".").at(-1),
          source: "local_snapshot",
          state: "changed",
          changes,
        },
      },
    });
    const rows = [
      save(1, "원고.docx", "25", {
        characters_added: 24,
        characters_removed: 0,
      }),
      save(2, "표지.psd", "32", { layers_net_change: 2 }),
    ];
    // One pixel PNG for the first app; the second has no icon.
    const icon =
      "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const invoke = async (cmd: string, args: any) => {
      switch (cmd) {
        case "state":
          return {
            autostart: false,
            apps: [
              { name: "Editor", iconKey: "one" },
              { name: "Unknown", iconKey: "two" },
            ],
            projects: [
              {
                id: "p",
                name: "봄의 기록",
                rows,
                tracking: false,
                pending: 0,
                scopeRevision: 0,
              },
            ],
            appRecording: { mode: "ask", available: true, active: [] },
          };
        case "app_icon":
          return args.key === "one" ? icon : null;
        case "list_app_sessions":
          return Object.entries(started).map(([id, startedAt]) => ({
            id,
            count: 2,
            top,
            legacy: true,
            reason: "locked",
            end: 1200000,
            startedAt,
            interrupted: false,
            links: {},
          }));
        case "preview_session_apps":
          // Twelve minutes in front, two minutes locked, then six more.
          // A session recorded without input activity has no active map.
          return {
            startedAt: started[args.sessionId],
            active: null,
            icons: {},
            payload: {
              scope: "local",
              catalogRevision: 1,
              observedUntilMs: 1200000,
              apps: top.map((app, i) => ({
                ...app,
                id: i + 1,
                category: "general",
                running: i
                  ? [[840000, 1200000]]
                  : [
                      [0, 720000],
                      [840000, 1200000],
                    ],
                foreground: i ? [[840000, 1200000]] : [[0, 720000]],
              })),
              gaps: [
                {
                  fromMs: 720000,
                  toMs: 840000,
                  reason: "locked",
                  channel: "both",
                },
              ],
            },
          };
        case "project_files":
          return {
            entries: [],
            more: false,
            checked: 2,
            candidates: 2,
            formats: ["PSD", "DOCX"],
            unsupported: 0,
            excluded: 0,
            excludedFolders: 0,
          };
        default:
          return null;
      }
    };
    Object.assign(window, { __TAURI_INTERNALS__: { invoke } });
  });
  await page.goto("/");
  await page.locator(".fold").click();
  await expect(page.locator(".sessionLine")).toHaveCount(2);
}

test("icon fallback, a session timeline and file details keep the reader's place", async ({
  page,
}) => {
  await launch(page);
  await expect(page.locator(".appname img")).toHaveCount(1);
  await expect(page.locator(".appname .tile svg")).toHaveCount(1);

  // A record saved without icons names its apps in the summary line.
  const [timed, untimed] = [0, 1].map((i) =>
    page.locator(".sessionLine").nth(i),
  );
  await expect(timed).toContainText("Photoshop, Word");
  await timed.click();
  await expect(page.locator(".breakdown .gap").first()).toBeVisible();
  await expect(page.locator(".rank").first()).toContainText("전면 시간 12분");
  await expect(page.locator(".breakdown")).toContainText("이전 버전의 기록");

  // Without a start time the record has no clock times, so the timeline
  // labels the time only as foreground time.
  await expect(untimed).toContainText("기록 1");
  await untimed.click();
  await expect(page.locator(".rank").first()).toContainText("앞에 12분");
  await expect(page.locator(".rank").first()).not.toContainText("전면 시간");

  const file = page.locator(".fileLine").first();
  const detail = page.locator(".fileDetail");
  const history = page.locator('[aria-label="작업 이력"]');
  await file.scrollIntoViewIfNeeded();
  const scrollTop = () =>
    page.locator(".layout main").evaluate((el) => el.scrollTop);
  const before = await scrollTop();
  await file.press("Enter");
  await expect(file).toBeFocused();
  await expect(detail).toContainText("작업 파일/표지.psd");
  expect(await scrollTop()).toEqual(before);
  await expect(history).toHaveCount(0);
  await detail.locator("summary").click();
  await expect(detail.locator("li")).toHaveCount(1);

  // Stats and the full history replace the details; recent brings them back.
  const tab = (name: string) =>
    page.getByRole("button", { name, exact: true }).click();
  await tab("통계");
  await expect(page.locator('[aria-label="기기 작업 현황"]')).toBeVisible();
  await tab("전체 기록");
  await expect(history).toBeVisible();
  await tab("최근 기록");
  await expect(detail.locator("li")).toBeVisible();

  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa"])
    .analyze();
  expect(violations.map((v) => [v.id, v.nodes.map((n) => n.target)])).toEqual(
    [],
  );
});
