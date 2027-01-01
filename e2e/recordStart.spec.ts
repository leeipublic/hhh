import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures/test.js";
import type { RecordingOptions } from "../apps/desktop/src/recordOptions.js";

const button = (page: Page, name: string) =>
  page.getByRole("button", { name, exact: true });
const dialog = (page: Page) => page.getByRole("dialog");
const check = (page: Page, name: string) =>
  dialog(page).getByRole("checkbox", { name, exact: true });
const start = (page: Page) =>
  dialog(page).getByRole("button", { name: "기록 시작", exact: true });
const calls = (page: Page, name: string) =>
  page.evaluate(
    (name) =>
      Reflect.get(window, "startCalls")
        .filter((c: { cmd: string }) => c.cmd === name)
        .map((c: { args: unknown }) => c.args),
    name,
  );

test.beforeEach(async ({ page, host }) => {
  await host();
  await page.addInitScript(() => {
    const bridge = Reflect.get(window, "__TAURI_INTERNALS__");
    const invoke = bridge.invoke;
    const log: unknown[] = [];
    const defaults: RecordingOptions = {
      apps: false,
      other: false,
      files: false,
      images: false,
      video: false,
      mode: "smart",
      seconds: 1,
    };
    let saved: RecordingOptions | null = null,
      active: RecordingOptions | undefined;
    let revision = 0;
    let media:
      | {
          images: boolean;
          video: boolean;
          tracks: { images: boolean; video: boolean; [key: string]: unknown }[];
          [key: string]: unknown;
        }
      | undefined;
    let pending = false;
    const prefs = () => ({
      options: saved ?? defaults,
      active,
      saved: !!saved,
      owner: "local",
      revision,
    });
    Object.assign(window, { startCalls: log });
    bridge.invoke = async (cmd: string, args: Record<string, any> = {}) => {
      if (
        [
          "media_prepare",
          "media_discard",
          "media_pick",
          "media_start",
          "media_add",
          "media_stop",
          "start_tracking",
          "work_action",
          "recording_remember",
          "recording_preferences",
        ].includes(cmd)
      )
        log.push({ cmd, args });
      switch (cmd) {
        case "state": {
          if (Reflect.get(window, "failRefresh") && active) {
            Reflect.set(window, "failRefresh", false);
            throw "offline";
          }
          const state = await invoke(cmd, args);
          if (pending)
            state.projects[0].index = {
              state: "indexing",
              ticket: "ticket",
              remaining: 1,
            };
          state.projects[0].scopeRevision = Reflect.get(window, "scope") ?? 0;

          return {
            ...state,
            recordingChoices: true,
            scenes: true,
            media: media ? { p: media } : {},
          };
        }
        case "recording_preferences":
          return Reflect.get(window, "revoked")
            ? { ...prefs(), saved: true, limitedApps: true }
            : prefs();
        case "recording_remember":
          if (args.revision !== revision || args.owner !== "local")
            throw "stale";
          if (Reflect.get(window, "saveError")) throw "storage";
          revision++;
          saved = args.options;
          return prefs();
        case "index_report":
          return {
            local: { formats: [], candidates: [] },
            policy: { enabled: false, skip: true },
            rows: [],
            totals: {},
            net: "0",
            plus: "0",
            minus: "0",
          };
        case "scene_action":
          return { items: [], enabled: !!active?.files, warning: null };
        case "window_images":
          return [];
        case "media_support":
          return {
            available: true,
            built: true,
            maxWindows: 3,
            modes: ["smart", "interval", "normal"],
            intervals: [1, 2, 5, 10],
          };
        case "media_prepare":
        case "media_pick": {
          const failure = Reflect.get(window, "pickerError");
          if (failure) throw failure;
          return {
            token: "prepared",
            expiresAt: Date.now() + 60000,
            appDisplayName: "Krita",
          };
        }
        case "media_discard":
          return;
        case "start_tracking":
          if (Reflect.get(window, "queue")) {
            pending = true;
            return;
          }
          active = args.plan.options;
          break;
        case "media_start":
          if (Reflect.get(window, "missingTrack"))
            return { track: "gone", run: "r", generation: 1 };
          if (Reflect.get(window, "failConnect")) throw "expired";
          media = {
            run: "r",
            session: args.session,
            addImages: args.images,
            addVideo: args.video,
            images: args.images,
            video: args.video,
            imageCount: 0,
            tracks: [
              {
                id: "w",
                images: args.images,
                video: args.video,
                ordinal: 1,
                startedAt: Date.now(),
                appDisplayName: "Krita",
                bytes: 0,
                state: "recording",
              },
            ],
          };
          return { track: "w", run: "r", generation: 1 };
        case "media_stop":
          if (media && (args.output === "images" || args.output === "video")) {
            const output: "images" | "video" = args.output;
            media[output] = false;
            media.tracks[0][output] = false;
            return {};
          }
          media = undefined;
          return {};
        case "media_stop_all":
          media = undefined;
          return {};
        case "media_status":
          return media;
        case "pause_tracking":
          media = undefined;
          break;
        case "work_action":
          if (args.kind === "cancel_index") {
            pending = false;
            return;
          }
          if (args.kind === "stop") {
            active = undefined;
            media = undefined;
          }
          if (args.plan) active = args.plan.options;
          break;
      }
      return invoke(cmd, args);
    };
  });
  await page.goto("/");
  await expect(button(page, "기록하기")).toBeEnabled();
});
test("image-only review is explicit, one picker, no automatic video or timelapse", async ({
  page,
}) => {
  await button(page, "기록하기").click();
  await expect(dialog(page).getByRole("checkbox")).toHaveCount(6);
  await expect(
    dialog(page).getByRole("checkbox", { checked: true }),
  ).toHaveCount(0);
  await check(page, "화면 변화 시 이미지 보관").check();
  await check(page, "이 폴더에 내 선택 저장").check();
  await button(page, "창 선택").click();
  await expect(dialog(page)).toContainText("Krita");
  await expect(dialog(page)).toContainText("동영상 없이 화면 이미지만 남겨요");
  await expect(dialog(page).getByRole("combobox")).toHaveCount(0);
  expect(await calls(page, "start_tracking")).toHaveLength(0);
  expect(await calls(page, "recording_remember")).toHaveLength(0);
  await button(page, "보관 영역 지정").click();
  await dialog(page).getByRole("spinbutton").first().fill("16");
  await button(page, "적용").click();
  await start(page).click();
  await expect(page.locator(".windowCapture")).toContainText(
    "화면 이미지 대기 중",
  );
  await expect.poll(() => calls(page, "recording_remember")).toHaveLength(1);
  const prepared = await calls(page, "media_prepare");
  expect(prepared).toHaveLength(1);
  expect(await calls(page, "start_tracking")).toMatchObject([
    {
      apps: { enabled: false, remember: false },
      plan: { token: "prepared", request: prepared[0].request },
    },
  ]);
  expect(await calls(page, "media_start")).toMatchObject([
    {
      request: prepared[0].request,
      images: true,
      video: false,
      masks: [{ x: 0, y: 0, w: 1, h: 0.16 }],
      autoTimelapse: { enabled: false },
    },
  ]);
  const [remembered] = await calls(page, "recording_remember");
  expect(remembered.options).toEqual({
    ...prepared[0].options,
    images: true,
    video: false,
  });
  await button(page, "창 캡처 중지").click();
  await expect(button(page, "일시정지")).toBeVisible();
  await button(page, "일시정지").click();
  await button(page, "기록 재개").click();
  await expect(button(page, "일시정지")).toBeVisible();
  expect(await calls(page, "media_start")).toHaveLength(1);
  await button(page, "기록 종료").click();
  await button(page, "완료").click();
  await button(page, "창 선택 후 시작").click();
  await expect(dialog(page)).toContainText("이대로 시작할까요");
  await page.keyboard.press("Escape");
  await expect(check(page, "화면 변화 시 이미지 보관")).toBeChecked();
  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
  expect(await calls(page, "media_discard")).toHaveLength(1);
  expect(await calls(page, "start_tracking")).toHaveLength(1);
});
test("default start, saved folder shortcut, one-off override, forget and undo", async ({
  page,
}) => {
  await button(page, "기록하기").click();
  await check(page, "다른 파일 변경").check();
  await check(page, "이 폴더에 내 선택 저장").check();
  await start(page).click();
  await expect.poll(() => calls(page, "recording_remember")).toHaveLength(1);
  await button(page, "기록 종료").click();
  await button(page, "완료").click();
  const home = page.locator(".nowCard");
  await expect(home).toContainText("파일 저장 · 다른 파일");
  await home.getByRole("button", { name: "선택 변경" }).click();
  await check(page, "다른 파일 변경").uncheck();
  await expect(check(page, "내 선택 업데이트")).not.toBeChecked();
  await start(page).click();
  await button(page, "기록 종료").click();
  await button(page, "완료").click();
  await button(page, "기록 시작").click();
  await expect(button(page, "일시정지")).toBeVisible();
  expect(
    (await calls(page, "start_tracking")).map((x: any) => x.plan.options.other),
  ).toEqual([true, false, true]);
  expect(await calls(page, "recording_remember")).toHaveLength(1);
  await button(page, "기록 종료").click();
  await button(page, "완료").click();
  await home.getByRole("button", { name: "선택 변경" }).click();
  await button(page, "저장한 선택 지우기").click();
  await expect(button(page, "기록하기")).toBeVisible();
  await button(page, "되돌리기").click();
  await expect(home).toContainText("파일 저장 · 다른 파일");
});
test("cancel and denial preserve draft, starting without a window never remembers", async ({
  page,
}) => {
  await button(page, "기록하기").click();
  await check(page, "선택한 창 녹화").check();
  await check(page, "이 폴더에 내 선택 저장").check();
  await page.evaluate(() => Reflect.set(window, "pickerError", "cancelled"));
  await button(page, "창 선택").click();
  await expect(check(page, "선택한 창 녹화")).toBeChecked();
  await page.evaluate(() => Reflect.set(window, "pickerError", "permission"));
  await button(page, "창 선택").click();
  await expect(dialog(page)).toContainText("아직 시작하지 않았어요");
  await button(page, "창 없이 시작").click();
  await expect(button(page, "일시정지")).toBeVisible();
  expect(await calls(page, "start_tracking")).toMatchObject([
    { plan: { options: { images: false, video: false } } },
  ]);
  expect(await calls(page, "recording_remember")).toHaveLength(0);
});
test("partial failure retries just the window and respects video mode", async ({
  page,
}) => {
  await button(page, "기록하기").click();
  await check(page, "화면 변화 시 이미지 보관").check();
  await check(page, "선택한 창 녹화").check();
  await check(page, "이 폴더에 내 선택 저장").check();
  await button(page, "창 선택").click();
  await dialog(page).getByRole("combobox").first().selectOption("interval");
  await dialog(page).getByRole("combobox").nth(1).selectOption("5");
  await page.evaluate(() => Reflect.set(window, "failConnect", true));
  await start(page).click();
  await expect(page.locator(".nowCard")).toContainText(
    "파일 기록 중 · 창 연결 실패",
  );
  await page.evaluate(() => Reflect.set(window, "failConnect", false));
  await button(page, "창 다시 선택").click();
  await dialog(page).getByRole("button", { name: "창 추가" }).click();
  await expect(page.locator(".windowCapture")).toContainText("동영상 녹화 중");
  expect(await calls(page, "start_tracking")).toHaveLength(1);
  expect(await calls(page, "media_start")).toMatchObject(
    Array(2).fill({ images: true, video: true, mode: "interval", interval: 5 }),
  );
  expect(await calls(page, "recording_remember")).toHaveLength(0);
});
for (const [output, stop, remaining] of [
  ["images", "화면 이미지 보관 중지", "동영상 녹화 중"],
  ["video", "창 녹화 중지", "화면 이미지 대기 중"],
] as const) {
  test(`stopping ${output} keeps the other output and confirms both on add`, async ({
    page,
  }) => {
    await button(page, "기록하기").click();
    await check(page, "화면 변화 시 이미지 보관").check();
    await check(page, "선택한 창 녹화").check();
    await button(page, "창 선택").click();
    await start(page).click();
    const capture = page.locator(".windowCapture");
    await capture.locator(".windowList details summary").click();
    await capture.getByRole("button", { name: stop, exact: true }).click();
    await expect
      .poll(() => calls(page, "media_stop"))
      .toMatchObject([{ project: "p", run: "r", track: "w", output }]);
    await expect(capture.locator(".windowList details")).toHaveCount(0);
    await expect(capture).toContainText(remaining);
    await capture.getByRole("button", { name: "창 추가", exact: true }).click();
    await expect(dialog(page)).toContainText(
      "이미지와 무음 동영상을 함께 저장해요.",
    );
    await page.evaluate(() => Reflect.set(window, "scope", 1));
    await expect(dialog(page)).toHaveCount(0);
    await expect.poll(() => calls(page, "media_discard")).toHaveLength(1);
    expect(await calls(page, "media_add")).toHaveLength(0);
    expect(await calls(page, "media_start")).toHaveLength(1);
  });
}

test("preference retry does not start again", async ({ page }) => {
  await button(page, "기록하기").click();
  await check(page, "이 폴더에 내 선택 저장").check();
  await page.evaluate(() => Reflect.set(window, "saveError", true));
  await start(page).click();
  await expect(button(page, "저장 다시 시도")).toBeVisible();
  await page.evaluate(() => Reflect.set(window, "saveError", false));
  await button(page, "저장 다시 시도").click();
  await expect(button(page, "저장 다시 시도")).toHaveCount(0);
  expect(await calls(page, "start_tracking")).toHaveLength(1);
  expect(await calls(page, "recording_remember")).toHaveLength(2);
});
test("choices stay reachable in every language at narrow and wide sizes", async ({
  page,
}) => {
  const { LANGUAGE_KEY } = await import("../apps/desktop/src/edition.js");
  const { locales, catalog } =
    await import("../apps/desktop/src/catalogRuntime.js");
  test.setTimeout(60000);
  for (const [i, language] of locales.entries()) {
    const messages = catalog[language].messages;
    await page.emulateMedia({ colorScheme: i % 2 ? "dark" : "light" });
    await page.evaluate(
      ([key, value]) => localStorage.setItem(key, value),
      [LANGUAGE_KEY, language],
    );
    await page.reload();
    await page
      .locator(".nowCard")
      .getByRole("button", { name: messages["recordStart.start"], exact: true })
      .click();
    await check(page, messages["recordStart.images"]).check();
    for (const [width, height] of [
      [1120, 760],
      [390, 680],
      [320, 480],
    ]) {
      await page.setViewportSize({ width, height });
      const el = dialog(page);
      await expect(el.locator(".choiceActions .solid")).toBeInViewport({
        ratio: 1,
      });
      expect(
        await el.evaluate((d) =>
          [d, d.querySelector(".choiceBody")!].every(
            (n) => n.scrollWidth <= n.clientWidth + 1,
          ),
        ),
        language,
      ).toBeTruthy();
    }
    await button(page, messages["recordStart.pick"]).click();
    await expect(dialog(page).getByRole("heading").first()).toBeFocused();
    await expect(dialog(page).locator(".choiceActions .solid")).toBeInViewport({
      ratio: 1,
    });
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    await expect(dialog(page)).toHaveCount(0);
  }
});

test("invalidating the folder during review discards the window instead of starting", async ({
  page,
}) => {
  await button(page, "기록하기").click();
  await check(page, "화면 변화 시 이미지 보관").check();
  await button(page, "창 선택").click();
  await expect(dialog(page)).toContainText("Krita");
  await page.evaluate(() => Reflect.set(window, "scope", 1));
  await expect(dialog(page)).toHaveCount(0);
  expect(await calls(page, "media_discard")).toHaveLength(1);
  expect(await calls(page, "start_tracking")).toHaveLength(0);
});
test("canceling a queued start never activates capture or overwrites preferences", async ({
  page,
}) => {
  await page.evaluate(() => Reflect.set(window, "queue", true));
  await button(page, "기록하기").click();
  await check(page, "화면 변화 시 이미지 보관").check();
  await check(page, "이 폴더에 내 선택 저장").check();
  await button(page, "창 선택").click();
  await start(page).click();
  await button(page, "시작 대기 취소").click();
  await expect(button(page, "기록하기")).toBeVisible();
  await expect.poll(() => calls(page, "media_discard")).toHaveLength(1);
  expect(await calls(page, "media_start")).toHaveLength(0);
  expect(await calls(page, "recording_remember")).toHaveLength(0);
});

test("missing first frame track allows retry without a new file session", async ({
  page,
}) => {
  await page.evaluate(() => Reflect.set(window, "missingTrack", true));
  await button(page, "기록하기").click();
  await check(page, "화면 변화 시 이미지 보관").check();
  await check(page, "이 폴더에 내 선택 저장").check();
  await button(page, "창 선택").click();
  await start(page).click();
  await expect(button(page, "창 다시 선택")).toBeVisible({ timeout: 7000 });
  expect(await calls(page, "recording_remember")).toHaveLength(0);
  expect(await calls(page, "start_tracking")).toHaveLength(1);
});
test("failed first state refresh still confirms activation on the next poll and shows an empty session count", async ({
  page,
}) => {
  await page.evaluate(() => Reflect.set(window, "failRefresh", true));
  await button(page, "기록하기").click();
  await check(page, "이 폴더에 내 선택 저장").check();
  await start(page).click();
  await expect.poll(() => calls(page, "recording_remember")).toHaveLength(1);
  await button(page, "기록 종료").click();
  await expect(page.locator(".resultPage")).toContainText("작업 화면 0장");
});
test("fresh folder can configure detailed formats and revoked app consent requires review", async ({
  page,
}) => {
  await page
    .locator(".otherFiles details summary")
    .filter({ hasText: "변경 내역과 제외 폴더" })
    .click();
  await button(page, "전체 보기").click();
  await expect(page.getByRole("checkbox", { name: /^\.txt/ })).toBeEnabled();
  await page.evaluate(() => {
    Reflect.set(window, "revoked", true);
    Reflect.set(window, "scope", 1);
  });
  await expect.poll(() => calls(page, "recording_preferences")).toHaveLength(2);
  await button(page, "기록하기").click();
  await expect(dialog(page)).toContainText("앱 기록 권한이 바뀌었어요");
  expect(await calls(page, "start_tracking")).toHaveLength(0);
});
