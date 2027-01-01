import { AxeBuilder } from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures/test.js";

// Window recording, the work timeline and timelapses on the synthetic host,
// with the media commands answered here. Nothing is captured: the host only
// keeps the states the native side would report.
const button = (page: Page, name: string) =>
  page.getByRole("button", { name, exact: true });

async function checkAccessibility(page: Page, include: string) {
  const { violations } = await new AxeBuilder({ page })
    .include(include)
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

/** Opens the synthetic history's first session, which recorded windows. */
async function openSession(page: Page) {
  await button(page, "탐색").click();
  await page
    .locator(".sessionRow")
    .filter({ hasText: "봄 여행 원고 다듬기" })
    .click();
}

/** Installs a media host. `available: false` reports a build whose capture
 * is not connected; `built: false` leaves every media command unanswered.
 * `paged` splits the timeline in two pages, the second holding row 3.
 * `forget` drops a finished render from the status, as the native side may.
 * Setting `__media.hold` keeps media_pick, media_start and timeline_page waiting until
 * `__media.release()` is called; `__media.stall` keeps renders from
 * advancing; `__media.refuse` fails a start with that code. A per-window build queues one job per window; the first job
 * advances fastest. */
async function mediaHost(
  page: Page,
  options: {
    built: boolean;
    available: boolean;
    reason?: string;
    paged?: boolean;
    forget?: boolean;
    busyHistory?: number;
    products?: string[];
  },
) {
  await page.addInitScript((options) => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
    const orig = ipc.invoke;
    const base = new Date().setHours(15, 30, 0, 0);
    const at = base - 3600000;
    const media: any = {
      calls: [] as string[],
      deny: false,
      status: undefined as any,
      jobs: [] as any[],
      last: undefined as any,
      next: 1,
      stall: false,
      cancelled: [] as string[],
      linked: null as string | null,
      revision: 1,
      deleted: false,
      hold: false,
      release: () => {},
    };
    const held = () =>
      media.hold
        ? new Promise<void>((r) => {
            media.release = () => {
              media.hold = false;
              r();
            };
          })
        : undefined;
    Reflect.set(window, "__media", media);
    const page = () => ({
      markers: [
        {
          row: 1,
          at,
          source: "local_snapshot",
          candidates: ["t1"],
          revision: 1,
        },
        {
          row: 2,
          at: at + 80000,
          source: "local_snapshot",
          candidates: ["t1", "t2"],
          linked: media.linked,
          revision: media.revision,
        },
        {
          row: 4,
          at: at + 240000,
          source: "rescan",
          // A rescan never makes candidates, whatever the host says.
          candidates: ["t1"],
          revision: 1,
        },
      ],
      tracks: media.deleted
        ? []
        : [
            {
              id: "t1",
              alias: "창 1",
              run: "run1",
              spans: [{ start: at, end: at + 920000 }],
              gaps: [
                { start: at + 100000, end: at + 130000, reason: "signal" },
              ],
            },
            {
              id: "t2",
              alias: "창 2",
              run: "run1",
              spans: [{ start: at + 60000, end: at + 300000 }],
              gaps: [],
            },
          ],
      renders: media.deleted
        ? []
        : media.jobs.map((j: any) => ({
            job: j.job,
            state: j.state,
            seconds: 60,
            layout: j.layout,
            ...(j.state === "ready" && {
              version: "17",
              frames: [0, 30000, 60000, 90000, 600000, 630000].map((d, i) => ({
                output: i * 300,
                at: at + d + (media.lead ?? 0),
                track: j.track,
              })),
            }),
          })),
    });
    const track = (n: number) => ({
      id: "w" + n,
      alias: "창 " + n,
      appDisplayName: options.products?.[n - 1],
      ordinal: n,
      state: "recording",
      startedAt: Date.now(),
      frames: 0,
      bytes: 1500000,
      masks: n === 1 ? 1 : 0,
    });
    ipc.invoke = async (cmd: string, args: any = {}) => {
      if (cmd.startsWith("media_") || cmd.startsWith("timel")) {
        if (!options.built) throw "offline";
        media.calls.push(cmd);
      }
      if (cmd === "media_support")
        return {
          built: true,
          available: options.available,
          ...(options.available
            ? {}
            : { reason: options.reason ?? "not_connected" }),
          modes: ["smart", "interval", "normal"],
          maxWindows: 4,
          intervals: [1, 2, 5, 10],
        };
      if (cmd === "media_pick") {
        await held();
        if (media.deny) throw "permission";
        const n = (media.status?.tracks.length ?? 0) + 1;
        return {
          token: "token" + n,
          alias: "창 " + n,
          appDisplayName: options.products?.[n - 1],
          expiresAt: Date.now() + 60000,
        };
      }
      if (cmd === "media_start") {
        await held();
        if (media.refuse) throw media.refuse;
        media.started = args;
        media.status = {
          project: args.project,
          session: args.session,
          run: "run1",
          mode: args.mode,
          state: "recording",
          tracks: [track(1)],
          usedBytes: 1500000,
          limitBytes: 10000000000,
          remainingBytes: 9998500000,
          autoTimelapse: args.autoTimelapse,
        };
        return { run: "run1", track: "w1", generation: 1 };
      }
      if (cmd === "media_add") {
        media.status.tracks.push(track(media.status.tracks.length + 1));
        return { run: "run1", track: "w2", generation: 2 };
      }
      if (cmd === "media_stop" || cmd === "media_stop_all") {
        for (const t of media.status?.tracks ?? [])
          if (!args.track || t.id === args.track) {
            t.state = "stopped";
            t.endedAt = Date.now();
          }
        return cmd === "media_stop"
          ? { stoppedAt: Date.now(), state: "stopped" }
          : {};
      }
      if (cmd === "media_status") {
        const open = (j: any) =>
          j.state === "queued" || j.state === "rendering";
        if (!media.stall)
          media.jobs.filter(open).forEach((j: any, i: number) => {
            j.progress = Math.min(1, j.progress + (i ? 0.25 : 0.5));
            j.state = j.progress >= 1 ? "ready" : "rendering";
            if (j.state === "ready") media.last = j;
          });
        const status = (j: any) => ({
          job: j.job,
          state: j.state,
          progress: j.progress,
        });
        const running = media.jobs.filter(open).map(status);
        const last = media.last && status(media.last);
        return {
          ...(media.status ?? {
            project: args.project,
            mode: "smart",
            state: "off",
            tracks: [],
            usedBytes: 0,
            limitBytes: 10000000000,
            autoTimelapse: { enabled: true, seconds: 60 },
          }),
          // As natively, `render` names the latest running job, else the
          // last one that ended.
          render:
            running.at(-1) ??
            (options.forget && last?.state === "ready" ? undefined : last),
          renders: running,
        };
      }
      if (cmd === "timeline_page") {
        await held();
        if (!options.paged) return page();
        if (args.cursor === "c2")
          return {
            markers: [
              {
                row: 3,
                at: at + 160000,
                source: "local_snapshot",
                candidates: ["t1", "t2"],
                revision: 1,
              },
            ],
            tracks: [],
            renders: [],
          };
        return { ...page(), next: "c2" };
      }
      if (cmd === "timeline_link") {
        media.linked = args.track;
        media.revision++;
        return { revision: media.revision };
      }
      if (cmd === "media_seek") {
        if (media.failSeek) throw "player";
        media.viewer = { ...args, playing: false };
        return { at: args.at, seq: args.seq, state: "paused" };
      }
      if (cmd === "media_play") {
        const v = media.viewer;
        if (v?.seq !== args.owner) throw "stale";
        if (args.close) media.viewer = undefined;
        if (args.bounds) v.bounds = args.bounds;
        if (args.playing != null) v.playing = args.playing;
        if (v.playing) v.at += 1000;
        return {
          at: v.at,
          state: v.playing ? "playing" : "paused",
          seq: args.seq,
        };
      }
      if (cmd === "timelapse_build") {
        media.build = args;
        const tracks =
          args.layout === "single" ? (args.tracks ?? ["t1", "t2"]) : ["t1"];
        const jobs = tracks.map((track: string) => ({
          job: "job" + media.next++,
          state: "queued",
          progress: 0,
          layout: args.layout,
          track,
        }));
        media.jobs.push(...jobs);
        const ids = jobs.map((j: any) => j.job);
        return { job: ids[0], jobs: ids };
      }
      if (cmd === "timelapse_cancel") {
        media.cancelled.push(args.job);
        for (const j of media.jobs)
          if (j.job === args.job && j.state !== "ready") {
            j.state = "cancelled";
            media.last = j;
          }
        return {};
      }
      if (cmd === "media_export") {
        if (args.version !== "17") throw "stale";
        return { state: "saved" };
      }
      if (cmd === "media_delete") {
        if (args.confirm !== undefined && args.confirm !== "v1") throw "stale";
        if (args.confirm) media.deleted = true;
        return {
          affected: { tracks: 2, renders: 1, bytes: 3000000, version: "v1" },
          done: !!args.confirm,
        };
      }
      const v = await orig(cmd, args);
      if (cmd === "state" && media.status)
        v.media = { [media.status.project]: media.status };
      if (cmd === "work_history" && options.built)
        for (const s of v) {
          if (s.id !== "s0") continue;
          if (options.busyHistory != null)
            (media.historyAttempts ??= []).push(!!args.retryMedia);
          if (options.busyHistory && options.busyHistory > 0) {
            options.busyHistory--;
            s.media = [];
            s.mediaPending = true;
          } else s.media = ["run1"];
        }
      return v;
    };
  }, options);
}

test("a build without window recording shows nothing extra", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: false, available: false });
  await page.goto("/");
  await button(page, "기록 시작").click();
  await button(page, "파일만 기록").click();
  await expect(page.locator(".nowCard")).toContainText("기록 중");
  await expect(page.locator(".windowCapture")).toHaveCount(0);
  await button(page, "기록 중지").click();
  await expect(page.locator(".resultPage")).toBeVisible();
  await button(page, "완료").click();
  await openSession(page);
  await expect(page.locator(".resultPage")).toContainText(
    "봄 여행 원고 다듬기",
  );
  await expect(page.locator(".workTimeline")).toHaveCount(0);
});

test("a build whose capture is not connected explains why", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: false });
  await page.goto("/");
  const panel = page.locator(".windowCapture");
  await expect(panel).toContainText("창 녹화가 아직 준비되지 않았어요");
  await expect(button(page, "창 추가")).toBeDisabled();
});

test("window selection keeps the pending state and start action visible until explicit consent", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true, products: ["Canvas"] });
  await page.goto("/");
  await button(page, "기록 시작").click();
  await button(page, "파일만 기록").click();
  await button(page, "창 추가").click();
  const dialog = page.getByRole("dialog", { name: "이 창을 녹화할까요?" });
  await expect(dialog).toBeVisible();
  await page.setViewportSize({ width: 390, height: 520 });
  const start = button(page, "선택한 창 녹화 시작");
  await expect(start).toBeInViewport({ ratio: 1 });
  await expect(dialog.getByRole("heading")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog).toHaveAccessibleDescription(/아직 녹화되지/);
  await dialog.getByRole("checkbox", { name: /종료 후 자동 생성/ }).focus();
  await expect(dialog.getByText(/아직 녹화되지/)).toBeInViewport({ ratio: 1 });
  await expect(start).toBeInViewport({ ratio: 1 });
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(
    await page.evaluate(() => Reflect.get(window, "__media").calls),
  ).not.toContain("media_start");
});

test("windows are added, stopped one by one and all at once", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.goto("/");
  const panel = page.locator(".windowCapture");
  await expect(panel).toContainText(
    "파일 기록을 시작하면 창을 추가할 수 있어요",
  );
  await expect(button(page, "창 추가")).toBeDisabled();
  await button(page, "기록 시작").click();
  await button(page, "파일만 기록").click();
  await button(page, "창 추가").click();
  const dialog = page.getByRole("dialog", { name: "이 창을 녹화할까요?" });
  await expect(dialog).toContainText("창 1");
  await expect(dialog).toContainText(
    "이 창에서 다른 문서를 열면 그 내용도 함께 녹화돼요",
  );
  // The app-recording promise is not reused for window recording.
  await expect(dialog).not.toContainText("화면과 창 제목");
  await expect(dialog.getByRole("radio", { name: /스마트/ })).toBeChecked();
  await expect(dialog).toContainText("종료 후 자동 생성 · 60초");
  await expect(dialog).toContainText("예상 저장량");
  await dialog.getByRole("checkbox", { name: /위쪽 띠/ }).check();
  await checkAccessibility(page, ".windowConfirm");
  await button(page, "선택한 창 녹화 시작").click();
  await expect(dialog).toHaveCount(0);
  await expect(panel).toContainText("창 1개 녹화 중");
  await expect(panel).toContainText("제외 영역 1");
  await expect(panel).toContainText("남은 공간");
  const started = await page.evaluate(
    () => Reflect.get(window, "__media").started,
  );
  expect(started).toMatchObject({
    mode: "smart",
    consent: 1,
    masks: [{ x: 0, y: 0, w: 1, h: 0.1 }],
    autoTimelapse: { enabled: true, seconds: 60 },
  });
  // A second window joins the run: no mode choice, same consent text.
  await button(page, "창 추가").click();
  await expect(dialog).toContainText("창 2");
  await expect(dialog).toHaveAccessibleDescription(/이 창은 아직 녹화되지/);
  await expect(dialog.getByRole("radio")).toHaveCount(0);
  await button(page, "선택한 창 녹화 시작").click();
  await expect(panel).toContainText("창 2개 녹화 중");
  await checkAccessibility(page, ".windowCapture");
  // Stopping one window leaves the other recording.
  await button(page, "창 1 중지").click();
  await expect(panel.locator("li").first()).toContainText("중지됨");
  await expect(panel.locator("li").nth(1)).toContainText("녹화 중");
  await expect(panel).toContainText("창 1개 녹화 중");
  // A denied pick keeps what is recording.
  await page.evaluate(() => (Reflect.get(window, "__media").deny = true));
  await button(page, "창 추가").click();
  await expect(panel.getByRole("alert")).toContainText(
    "화면 기록 권한이 없어요",
  );
  await expect(panel.locator("li").nth(1)).toContainText("녹화 중");
  await button(page, "모든 창 녹화 즉시 정지").click();
  await expect(panel).toContainText("꺼짐");
  // File recording goes on.
  await expect(page.locator(".nowCard")).toContainText("기록 중");
  const calls = await page.evaluate(() => Reflect.get(window, "__media").calls);
  expect(calls).toContain("media_stop_all");
});

test("connecting, gaps and failure are distinct from recording", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.setViewportSize({ width: 780, height: 620 });
  await page.goto("/");
  const panel = page.locator(".windowCapture");
  await button(page, "기록 시작").click();
  await button(page, "파일만 기록").click();
  await button(page, "창 추가").press("Enter");
  await button(page, "선택한 창 녹화 시작").press("Enter");
  await expect(panel).toContainText("창 1개 녹화 중");
  const state = async (state: string, reason?: string) =>
    page.evaluate(
      ({ state, reason }) => {
        const media = Reflect.get(window, "__media");
        media.status = {
          ...media.status,
          tracks: [{ ...media.status.tracks[0], state, reason }],
          warning: state === "gap" ? "overload" : undefined,
        };
      },
      { state, reason },
    );
  const announced = panel.getByRole("listitem").getByRole("status");
  await state("connecting");
  await expect(announced).toContainText("창 1 · 연결 중");
  await expect(panel).not.toContainText("창 1개 녹화 중");
  await state("gap", "signal");
  await expect(announced).toContainText("최소화");
  await expect(panel).not.toContainText("꺼짐");
  await expect(panel.getByRole("alert")).toContainText("창 수를 줄이");
  await checkAccessibility(page, ".windowCapture");
  await state("stopped", "permission");
  await expect(announced).toContainText("권한 철회");
  await expect(panel).toContainText("창을 다시 선택");
  // The native session stays open when its last window has stopped.
  await button(page, "창 추가").click();
  await expect(page.getByRole("dialog").getByRole("radio")).toHaveCount(0);
  await button(page, "선택한 창 녹화 시작").click();
  await expect(panel.locator("li").nth(1)).toContainText("녹화 중");
  const commands = await page.evaluate(
    () => Reflect.get(window, "__media").calls,
  );
  expect(commands.filter((c: string) => c === "media_start")).toHaveLength(1);
  expect(commands).toContain("media_add");
});

test("an emergency stop reaches the host even during a pending start", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.goto("/");
  await button(page, "기록 시작").click();
  await button(page, "파일만 기록").click();
  await button(page, "창 추가").click();
  await page.evaluate(() => (Reflect.get(window, "__media").hold = true));
  await button(page, "선택한 창 녹화 시작").click();
  const modal = page.getByRole("dialog", { name: "이 창을 녹화할까요?" });
  await modal
    .getByRole("button", { name: "모든 창 녹화 즉시 정지" })
    .press("Enter");
  await expect
    .poll(() => page.evaluate(() => Reflect.get(window, "__media").calls))
    .toContain("media_stop_all");
  await page.evaluate(() => Reflect.get(window, "__media").release());
  await expect(modal).toHaveCount(0);
  await expect(page.locator(".windowCapture li")).toContainText("중지됨");
  await expect(page.locator(".nowCard")).toContainText("기록 중");
});

test.describe("window capture in English", () => {
  test.use({ locale: "en-US", colorScheme: "dark" });

  test("labels use just the selected product, or the localized fallback", async ({
    page,
    host,
  }) => {
    await host();
    await mediaHost(page, {
      built: true,
      available: true,
      products: ["Google Chrome"],
    });
    await page.goto("/");
    const panel = page.getByRole("region", { name: "Window recording" });
    await button(page, "Start recording").click();
    await button(page, "Record files only").click();
    for (const label of ["Google Chrome", "Window 2"]) {
      await button(page, "Add window").click();
      const dialog = page.getByRole("dialog", { name: "Record this window?" });
      await expect(dialog).toContainText(label);
      await expect(dialog).not.toContainText(/창 [0-9]/);
      await button(page, "Start recording chosen window").click();
      await expect(button(page, "Stop " + label)).toBeVisible();
    }
    await expect(panel).not.toContainText(/창 [0-9]/);
    await button(page, "Stop Google Chrome").click();
    await expect(button(page, "Stop Google Chrome")).toHaveCount(0);
    await expect(button(page, "Stop Window 2")).toBeVisible();
  });

  test("an unsupported device still offers file recording", async ({
    page,
    host,
  }) => {
    await host();
    await mediaHost(page, {
      built: true,
      available: false,
      reason: "unsupported",
    });
    await page.goto("/");
    const panel = page.getByRole("region", { name: "Window recording" });
    await expect(panel.getByRole("status")).toContainText("this device");
    await expect(button(page, "Add window")).toBeDisabled();
    await checkAccessibility(page, ".windowCapture");
  });
});

test("an automatic timelapse becomes available on the open timeline without rebuilding", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true, forget: true });
  await page.goto("/");
  await openSession(page);
  // The recording worker, not the build button, queued this render.
  await page.evaluate(() => {
    const m = Reflect.get(window, "__media");
    m.stall = true;
    m.jobs.push({
      job: "automatic",
      state: "rendering",
      layout: "split",
      progress: 0.5,
      track: "t1",
    });
  });
  await page.getByRole("button", { name: /작업 타임라인/ }).click();
  const panel = page.locator(".workTimeline");
  await panel.locator(".mediaTools > summary").first().click();
  const lapse = panel.getByRole("region", { name: "타임랩스" });
  await expect(lapse.locator(".renders")).toContainText("만드는 중");
  await page.evaluate(() => {
    const m = Reflect.get(window, "__media");
    m.jobs[0].state = "ready";
    m.jobs[0].progress = 1;
    m.last = m.jobs[0];
  });
  await expect(lapse.locator(".renders")).toContainText("준비됨");
  await expect(button(page, "MP4로 내보내기…")).toBeVisible();
  expect(
    await page.evaluate(() => Reflect.get(window, "__media").build),
  ).toBeUndefined();
});

test("the first scene of the split view plays the timelapse, not one window", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.goto("/");
  await openSession(page);
  // A recording starts a moment before Windows delivers its first picture.
  await page.evaluate(() => {
    const m = Reflect.get(window, "__media");
    m.lead = 448;
    m.jobs.push({
      job: "automatic",
      state: "ready",
      layout: "split",
      progress: 1,
      track: "t1",
    });
  });
  await page.getByRole("button", { name: /작업 타임라인/ }).click();
  const viewer = page
    .locator(".workTimeline")
    .getByRole("group", { name: "녹화 보기" });
  await viewer.getByRole("button", { name: "첫 장면 보기" }).click();
  await expect(viewer).toContainText("타임랩스 · 분할");
  await expect
    .poll(() =>
      page.evaluate(() => Reflect.get(window, "__media").viewer?.target),
    )
    .toEqual({ render: "automatic" });
});

test("the work timeline links saves and windows and builds a timelapse", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.setViewportSize({ width: 1100, height: 900 });
  await page.goto("/");
  await openSession(page);
  const fold = page.getByRole("button", { name: /작업 타임라인/ });
  await expect(fold).toHaveAttribute("aria-pressed", "false");
  // Recording events, work and saves now share one timeline.
  await expect(button(page, "타임라인")).toHaveCount(0);
  await fold.click();
  const panel = page.locator(".workTimeline");
  // App activity shows because this session recorded apps.
  await expect(panel.locator(".laneName")).toHaveText([
    "작업 상태",
    "저장",
    "실행 앱",
    "창 1",
    "창 2",
  ]);
  await expect(panel.locator(".laneRail .gap")).toHaveCount(1);
  // Work time stays the union of running parts, not the sum of windows.
  await expect(fold).toHaveAttribute("aria-pressed", "true");
  await expect(panel).toContainText("작업 시간 43:40");
  await expect(panel).toContainText("창 녹화 15:20");
  const list = panel.getByRole("list", { name: "시간순 목록" });
  await expect(list).toContainText("창 1 · 공백");
  await expect(list).toContainText("최소화됐거나 신호가 끊김");
  // Keyboard: arrows move between saves; Escape clears and stays here.
  const lanes = panel.getByRole("group", { name: /작업 타임라인/ });
  await lanes.focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  const viewer = panel.getByRole("group", { name: "녹화 보기" });
  const play = viewer.getByRole("button", { name: "녹화 재생" });
  await expect(play).toBeEnabled();
  const readViewer = () =>
    page.evaluate(() => Reflect.get(window, "__media").viewer);
  expect((await readViewer()).target).toEqual({ track: "t1" });
  await expect
    .poll(async () => (await readViewer()).bounds[6])
    .toBeGreaterThan(0);
  await page.setViewportSize({ width: 1100, height: 740 });
  await viewer.scrollIntoViewIfNeeded();
  await expect
    .poll(async () => (await readViewer()).bounds[7])
    .toBeGreaterThan(0);
  const slider = viewer.getByRole("slider");
  const before = Number(await slider.inputValue());
  await page.keyboard.press("Space");
  await expect
    .poll(async () => Number(await slider.inputValue()))
    .toBeGreaterThan(before);
  await viewer.getByRole("button", { name: "녹화 일시정지" }).click();
  await page.evaluate(() =>
    document.body.appendChild(document.createElement("dialog")).showModal(),
  );
  await expect.poll(async () => (await readViewer()).bounds[6]).toBe(0);
  await page.keyboard.press("Escape");
  await expect
    .poll(async () => (await readViewer()).bounds[6])
    .toBeGreaterThan(0);
  await expect(play).toBeEnabled();
  const moment = panel.getByRole("region", { name: "선택한 시각" });
  await expect(moment).toContainText("봄의 표지.psd");
  await expect(moment.locator(".chips")).toContainText("레이어 4개");
  await expect(moment).toContainText("이 창에서 저장했다는 뜻은 아니에요");
  await expect(moment.getByRole("button", { name: "창 1 연결" })).toBeVisible();
  await expect(moment.getByRole("button", { name: "창 2 연결" })).toBeVisible();
  await moment.getByRole("button", { name: "창 2 연결" }).click();
  await expect(moment).toContainText("직접 연결한 창: 창 2");
  await moment.getByRole("button", { name: "창 2 연결 해제" }).click();
  await expect(moment).not.toContainText("직접 연결한 창");
  await lanes.focus();
  await page.keyboard.press("End");
  await expect(moment).toContainText("직접 연결만 할 수 있어요");
  await expect(moment.getByRole("button", { name: "창 1 연결" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(moment).toHaveCount(0);
  await expect.poll(readViewer).toBeUndefined();
  await page.evaluate(() => (Reflect.get(window, "__media").failSeek = true));
  await viewer.getByRole("button", { name: "첫 장면 보기" }).click();
  await expect(viewer.getByRole("alert")).toBeVisible();
  await page.evaluate(() => (Reflect.get(window, "__media").failSeek = false));
  await viewer.getByRole("button", { name: "다시 시도" }).click();
  await expect(play).toBeEnabled();
  await expect(page.locator(".resultPage")).toBeVisible();
  // A moment in a video finds the saves around it.
  await list.getByRole("button", { name: /창 1 · 공백/ }).click();
  await expect(moment).toContainText("창 2");
  await expect(moment).toContainText(/이전 저장 · .* 전/);
  const seeks = await page.evaluate(() =>
    Reflect.get(window, "__media").calls.filter(
      (c: string) => c === "media_seek",
    ),
  );
  expect(seeks.length).toBeGreaterThan(0);
  await checkAccessibility(page, ".workTimeline");

  // Timelapse: estimate, build with progress, then export.
  await panel.locator(".mediaTools > summary").first().click();
  const lapse = panel.getByRole("region", { name: "타임랩스" });
  await button(page, "30초").click();
  await expect(lapse).toContainText("예상 길이 약 0:30");
  await expect(lapse).toContainText("창 1에는 녹화 공백이 있어요");
  await button(page, "타임랩스 만들기").click();
  await expect(lapse.locator("progress")).toBeVisible();
  await expect(lapse).toContainText("준비됨");
  const build = await page.evaluate(() => Reflect.get(window, "__media").build);
  expect(build).toMatchObject({ seconds: 30, layout: "split", aspect: "16:9" });
  await expect(panel.locator(".laneRail .kept").first()).toBeVisible();
  await lapse.getByRole("slider", { name: "결과 위치" }).fill("900");
  await expect(lapse).toContainText("원래 시각");
  await lapse.getByRole("button", { name: "타임라인에서 보기" }).click();
  await expect
    .poll(async () => (await readViewer())?.target?.render)
    .toBeTruthy();
  await button(page, "MP4로 내보내기…").click();
  await expect(lapse).toContainText("MP4로 내보냈어요");
  // Selecting a skipped moment says it is not in the timelapse.
  await list.getByRole("button", { name: /창 2 · 녹화 끝/ }).click();
  await expect(moment).toContainText("타임랩스에 포함되지 않음");
  await slider.fill((await slider.getAttribute("max")) as string);
  await expect(viewer).toContainText("이 시각에는 녹화가 없어요");
  await expect.poll(readViewer).toBeUndefined();
  await checkAccessibility(page, ".workTimeline");

  // Delete shows what goes with it before anything is removed.
  await button(page, "타임랩스 삭제").click();
  await expect(lapse).toContainText("창 녹화 2개와 타임랩스 1개");
  await expect(lapse).toContainText("내보낸 MP4 파일은 앱 밖에 남아요");
  let deleted = await page.evaluate(
    () => Reflect.get(window, "__media").deleted,
  );
  expect(deleted).toBe(false);
  await lapse.getByRole("button", { name: "삭제", exact: true }).click();
  deleted = await page.evaluate(() => Reflect.get(window, "__media").deleted);
  expect(deleted).toBe(true);
  await expect(panel.locator(".laneName")).toHaveText([
    "작업 상태",
    "저장",
    "실행 앱",
  ]);
});

test("a narrow window keeps the time list without the lanes", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.setViewportSize({ width: 420, height: 900 });
  await page.goto("/");
  await openSession(page);
  await page.getByRole("button", { name: /작업 타임라인/ }).click();
  const panel = page.locator(".workTimeline");
  await expect(panel.locator(".lanes")).toBeHidden();
  const list = panel.getByRole("list", { name: "시간순 목록" });
  await expect(list).toBeVisible();
  await expect(panel.getByRole("slider", { name: "재생 위치" })).toBeVisible();
  await list
    .getByRole("button", { name: /여행 원고/ })
    .first()
    .click();
  await expect(
    panel.getByRole("region", { name: "선택한 시각" }),
  ).toBeVisible();
});

test("a capture that does not answer is explained where the person looks", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.setViewportSize({ width: 1102, height: 772 });
  await page.goto("/");
  await button(page, "기록 시작").click();
  await button(page, "파일만 기록").click();
  await button(page, "창 추가").click();
  await page.evaluate(
    () => (Reflect.get(window, "__media").refuse = "blocked"),
  );
  await button(page, "선택한 창 녹화 시작").click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  const reason = page
    .locator(".windowCapture")
    .getByRole("alert")
    .filter({ hasText: "화면 캡처가 응답하지 않아" });
  await expect(reason).toBeInViewport({ ratio: 1 });
  await expect(button(page, "창 추가")).toBeEnabled();
});

test("a sent start can't be cancelled, and a pause discards the chosen window", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.goto("/");
  await button(page, "기록 시작").click();
  await button(page, "파일만 기록").click();
  const panel = page.locator(".windowCapture");
  const dialog = page.getByRole("dialog", { name: "이 창을 녹화할까요?" });
  // The modal keeps the pause button out of reach; an automatic pause or
  // the tray does the same as this click.
  await button(page, "창 추가").click();
  await expect(dialog).toBeVisible();
  await page
    .locator(".nowCard button", { hasText: "일시정지" })
    .dispatchEvent("click");
  await expect(dialog).toHaveCount(0);
  await button(page, "재개").click();
  await expect(button(page, "창 추가")).toBeEnabled();
  await expect(dialog).toHaveCount(0);
  // The picker may also finish after the original session paused and resumed.
  await page.evaluate(() => (Reflect.get(window, "__media").hold = true));
  await button(page, "창 추가").click();
  await button(page, "일시정지").click();
  await button(page, "재개").click();
  await page.evaluate(() => Reflect.get(window, "__media").release());
  await expect(button(page, "창 추가")).toBeEnabled();
  await expect(dialog).toHaveCount(0);
  // Once the start is sent, the dialog stays until the answer arrives.
  await button(page, "창 추가").click();
  await page.evaluate(() => (Reflect.get(window, "__media").hold = true));
  await button(page, "선택한 창 녹화 시작").click();
  await expect(dialog.getByRole("button", { name: "취소" })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "닫기" })).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();
  await page.evaluate(() => Reflect.get(window, "__media").release());
  await expect(dialog).toHaveCount(0);
  await expect(panel).toContainText("창 1개 녹화 중");
});

test("a save on a later page loads before linking, and paging waits for a reload", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true, paged: true });
  await page.setViewportSize({ width: 1100, height: 900 });
  await page.goto("/");
  await openSession(page);
  await page.getByRole("button", { name: /작업 타임라인/ }).click();
  const panel = page.locator(".workTimeline");
  const lanes = panel.getByRole("group", { name: /작업 타임라인/ });
  const moment = panel.getByRole("region", { name: "선택한 시각" });
  const more = panel.getByRole("button", { name: "이전 기록 더 보기" });
  await expect(more).toBeEnabled();
  await lanes.focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  await expect(moment).toContainText("봄의 표지.psd");
  // Linking reloads the first page; paging waits so that answer is kept.
  await page.evaluate(() => (Reflect.get(window, "__media").hold = true));
  await moment.getByRole("button", { name: "창 2 연결" }).click();
  await expect(more).toBeDisabled();
  await page.evaluate(() => Reflect.get(window, "__media").release());
  await expect(more).toBeEnabled();
  await expect(moment).toContainText("직접 연결한 창: 창 2");
  // Row 3 is on the second page: no claim that nothing was recording.
  await lanes.focus();
  await page.keyboard.press("ArrowRight");
  await expect(moment).toContainText("아직 불러오지 않았어요");
  await expect(moment).not.toContainText("녹화 중이던 창이 없어요");
  await moment.getByRole("button", { name: "이전 기록 더 보기" }).click();
  await expect(moment).toContainText("이 창에서 저장했다는 뜻은 아니에요");
  await expect(moment.getByRole("button", { name: "창 1 연결" })).toBeVisible();
  await expect(more).toHaveCount(0);
});

test("a typed length is kept and a render the status drops still finishes", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true, forget: true });
  await page.setViewportSize({ width: 1100, height: 900 });
  await page.goto("/");
  await openSession(page);
  await page.getByRole("button", { name: /작업 타임라인/ }).click();
  await page.locator(".mediaTools > summary").first().click();
  const lapse = page
    .locator(".workTimeline")
    .getByRole("region", { name: "타임랩스" });
  await button(page, "직접 입력").click();
  const field = lapse.getByRole("spinbutton", { name: "길이(초)" });
  await field.fill("");
  await field.pressSequentially("120");
  await expect(field).toHaveValue("120");
  await expect(lapse).toContainText("예상 길이 약 2:00");
  await button(page, "타임랩스 만들기").click();
  const build = await page.evaluate(() => Reflect.get(window, "__media").build);
  expect(build).toMatchObject({ seconds: 120 });
  // The status forgets the finished job; the reloaded page reports it.
  await expect(lapse).toContainText("준비됨");
  await expect(lapse.locator("progress")).toHaveCount(0);
  await expect(button(page, "타임랩스 만들기")).toBeEnabled();
});

test("a per-window build follows every window's job until all are done", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.setViewportSize({ width: 1100, height: 900 });
  await page.goto("/");
  await openSession(page);
  await page.getByRole("button", { name: /작업 타임라인/ }).click();
  await page.locator(".mediaTools > summary").first().click();
  const lapse = page
    .locator(".workTimeline")
    .getByRole("region", { name: "타임랩스" });
  const progress = lapse.locator(".jobProgress progress");
  await lapse.getByRole("button", { name: "창별", exact: true }).click();

  // Cancel stops every window's job, not only the first.
  await page.evaluate(() => (Reflect.get(window, "__media").stall = true));
  await button(page, "타임랩스 만들기").click();
  await expect(progress).toHaveCount(2);
  await expect(lapse.locator(".jobProgress")).toContainText("1/2");
  await expect(lapse.locator(".jobProgress")).toContainText("2/2");
  await expect(button(page, "타임랩스 만들기")).toBeDisabled();
  await button(page, "만들기 취소").click();
  await expect(lapse).toContainText("만들기를 취소했어요");
  await expect(progress).toHaveCount(0);
  const cancelled = await page.evaluate(
    () => Reflect.get(window, "__media").cancelled,
  );
  expect(cancelled).toEqual(["job1", "job2"]);
  await expect(lapse.locator(".renders li", { hasText: "취소됨" })).toHaveCount(
    2,
  );

  // Polling goes on after the first job ends, until the second ends too.
  await page.evaluate(() => (Reflect.get(window, "__media").stall = false));
  await button(page, "타임랩스 만들기").click();
  const build = await page.evaluate(() => Reflect.get(window, "__media").build);
  expect(build).toMatchObject({ layout: "single" });
  await expect(progress).toHaveCount(2);
  await expect(progress).toHaveCount(1);
  await expect(lapse.locator(".renders li", { hasText: "준비됨" })).toHaveCount(
    1,
  );
  await expect(progress).toHaveCount(0);
  await expect(lapse.locator(".renders li", { hasText: "준비됨" })).toHaveCount(
    2,
  );
  await expect(button(page, "MP4로 내보내기…")).toHaveCount(2);
  await expect(button(page, "타임랩스 만들기")).toBeEnabled();
  const polls = await page.evaluate(
    () =>
      Reflect.get(window, "__media").calls.filter(
        (c: string) => c === "media_status",
      ).length,
  );
  await page.waitForTimeout(1200);
  const after = await page.evaluate(
    () =>
      Reflect.get(window, "__media").calls.filter(
        (c: string) => c === "media_status",
      ).length,
  );
  // Polling has stopped once every job ended.
  expect(after - polls).toBeLessThanOrEqual(1);
});

test("reviewing a save keeps the list still and returns from the file to that moment", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.goto("/");
  await openSession(page);
  await button(page, "작업 타임라인").click();
  const list = page.locator(".timeList"),
    filter = page.getByRole("combobox", { name: "기록 종류" });
  await expect(list.locator('[data-kind="running"]').first()).toBeVisible();
  await filter.selectOption("recording");
  await expect(list.locator('[data-kind="save"]')).toHaveCount(0);
  await expect(list).toContainText("창 1");
  await filter.selectOption("save");
  await expect(list.locator("li")).toHaveCount(4);
  const save = list.locator("button").first();
  await save.scrollIntoViewIfNeeded();
  const top = () => save.evaluate((el) => el.getBoundingClientRect().top);
  const before = await top();
  await save.click();
  const file = button(page, "파일 보기");
  await expect(file).toBeVisible();
  expect(await top()).toBeCloseTo(before, 0);
  const current = list.locator('[aria-current="true"]');
  const text = await current.innerText();
  await file.click();
  await button(page, "돌아가기").click();
  await expect(current).toHaveText(text);
  await expect(file).toBeFocused();
  await expect(filter).toHaveValue("save");
});

test("play brings a scrolled-out recording back into view after resizing", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true });
  await page.setViewportSize({ width: 1100, height: 740 });
  await page.goto("/");
  await openSession(page);
  await button(page, "작업 타임라인").click();
  const panel = page.locator(".workTimeline");
  const viewer = panel.locator(".inlineRecording");
  const play = button(page, "녹화 재생");
  const slider = viewer.getByRole("slider");
  await panel
    .locator(".timeList")
    .getByRole("button", { name: /여행 원고/ })
    .first()
    .click();
  await expect(play).toBeEnabled();
  const picture = viewer.locator(".recordingSurface");
  const pause = button(page, "녹화 일시정지");
  const position = async () => Number(await slider.inputValue());
  for (const [width, height] of [
    [320, 480],
    [420, 640],
    [1100, 740],
    [1440, 900],
  ]) {
    await page.setViewportSize({ width, height });
    await play.evaluate((el) => el.scrollIntoView({ block: "start" }));
    await expect(play).toBeInViewport();
    if (width === 320) {
      await expect(picture).not.toBeInViewport();
      await expect
        .poll(() =>
          page.evaluate(() => Reflect.get(window, "__media").viewer.bounds[7]),
        )
        .toBe(0);
    }
    const before = await position();
    await play.click();
    await expect.poll(position).toBeGreaterThan(before);
    await expect(picture).toBeInViewport({ ratio: 0.95 });
    await expect(pause).toBeInViewport();
    await pause.click();
  }
  // Hiding the video still pauses playback. Resizing alone must not start it.
  await page.setViewportSize({ width: 420, height: 480 });
  await play.click();
  await expect(pause).toBeVisible();
  await pause.evaluate((el) => el.scrollIntoView({ block: "start" }));
  await expect(play).toBeEnabled();
  await page.setViewportSize({ width: 720, height: 540 });
  await play.press("Space");
  await expect(pause).toBeVisible();
  await expect(picture).toBeInViewport({ ratio: 0.95 });
  await page.setViewportSize({ width: 900, height: 680 });
  const resized = await position();
  await expect.poll(position).toBeGreaterThan(resized);
});

test("busy recording history recovers in place and repeated seeks play", async ({
  page,
  host,
}) => {
  await host();
  await mediaHost(page, { built: true, available: true, busyHistory: 2 });
  await page.goto("/");
  await openSession(page);
  await button(page, "작업 타임라인").click();
  await expect
    .poll(() =>
      page.evaluate(() => Reflect.get(window, "__media").historyAttempts),
    )
    .toEqual([false, true, true]);
  const panel = page.locator(".workTimeline");
  const saves = panel
    .locator(".timeList")
    .getByRole("button", { name: /여행 원고/ });
  const position = async () =>
    Number(
      await panel.locator(".inlineRecording").getByRole("slider").inputValue(),
    );
  for (let i = 0; i < 6; i++) {
    await page.setViewportSize(
      i % 2 ? { width: 420, height: 480 } : { width: 1100, height: 740 },
    );
    await (i % 2 ? saves.last() : saves.first()).click();
    const play = button(page, "녹화 재생");
    await expect(play).toBeEnabled();
    const before = await position();
    await play.click();
    await expect.poll(position).toBeGreaterThan(before);
    await button(page, "녹화 일시정지").click();
  }
});
