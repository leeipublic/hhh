import type { Page } from "@playwright/test";
import { expect, installHost, openSettings, test } from "./fixtures/test.js";

// The work journal on the shared synthetic fixture. Settings open through
// openSettings, which works whichever control the rail ends with.
const button = (p: Page, name: string) =>
  p.getByRole("button", { name, exact: true });
async function load(p: Page, sharing: boolean, large = false) {
  await p.setViewportSize({ width: 1100, height: 740 });
  await installHost(p, { sharing });
  await p.goto(large ? "/?large" : "/");
  await expect(p.locator(".sessionRow")).toHaveCount(0);
  await expect(p.locator(".nowCard")).toContainText("지원 파일 2개");
}
// Waits until fonts and three frames have settled, with the pointer parked.
async function settled(p: Page) {
  await p.bringToFront();
  await p.mouse.move(1, 1);
  await p.evaluate(async () => {
    await document.fonts.ready;
    for (let i = 0; i < 3; i++)
      await new Promise((done) => requestAnimationFrame(done));
  });
}
// Share of pixels whose RGB differs between two PNG screenshots, computed in
// the page so no image library is needed.
function sameShare(p: Page, a: Buffer, b: Buffer) {
  return p.evaluate(
    async ([first, second]) => {
      const canvas = document.createElement("canvas");
      const g = canvas.getContext("2d")!;
      const pixels = async (data: string) => {
        const image = new Image();
        image.src = "data:image/png;base64," + data;
        await image.decode();
        canvas.width = image.width;
        canvas.height = image.height;
        g.drawImage(image, 0, 0);
        return g.getImageData(0, 0, canvas.width, canvas.height).data;
      };
      const x = await pixels(first);
      const y = await pixels(second);
      let differ = 0;
      for (let i = 0; i < x.length; i += 4)
        if (x[i] !== y[i] || x[i + 1] !== y[i + 1] || x[i + 2] !== y[i + 2])
          differ++;
      return 1 - (4 * differ) / x.length;
    },
    [a.toString("base64"), b.toString("base64")],
  );
}
test("local session, pause, resume, stop, inspect and export", async ({
  page,
  host,
  sharing,
}) => {
  const exported: { id: string; rowId: number }[] = [];
  await page.exposeFunction("savedRow", (r: { id: string; rowId: number }) =>
    exported.push(r),
  );
  await host();
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await page.goto("/");
  await button("기록 시작").click();
  await button("파일만 기록").click();
  await button("탐색").click();
  await button("기록으로 돌아가기").click();
  await button("일시정지").click();
  await expect(page.locator(".nowCard")).toContainText("일시정지");
  await button("재개").click();
  await button("기록 중지").click();
  await expect(
    page.getByRole("status").filter({ hasText: "이 기기에 저장됨" }),
  ).toBeVisible();
  await expect(page.locator(".resultPage")).toContainText("파일 저장 0건");
  await expect(button("타임라인")).toHaveAttribute("aria-pressed", "true");
  const help = page.locator(".noSessionSaves details");
  await expect(help.locator("p")).toBeHidden();
  await help.locator("summary").click();
  await expect(help.locator("p")).toBeVisible();
  await expect(help).toContainText("이 프로젝트의 지원 형식 파일(AI, BLEND");
  await button("타임라인").click();
  await expect(page.locator(".trace")).toContainText("일시정지");
  // Without sharing, nothing on the result offers to send it anywhere.
  if (!sharing)
    await expect(page.getByRole("button", { name: /게시|공유/ })).toHaveCount(
      0,
    );
  await button("완료").click();
  await expect(button("기록 시작")).toBeVisible();
  await button("탐색").click();
  await button("파일별").click();
  // The local label is checked only without sharing; with it, it may differ.
  await (
    sharing
      ? page.getByRole("button", { name: /^저장본 분석/ })
      : button("저장본 분석")
  ).click();
  await expect(button("기록 내보내기")).toHaveCount(4);
  await page
    .locator('[data-observation="4"]')
    .getByRole("button", { name: "기록 내보내기" })
    .click();
  await expect.poll(() => exported).toEqual([{ id: "p", rowId: 4 }]);
});

test("work period controls, a manual pause, rename and search", async ({
  page: p,
  sharing,
}) => {
  await load(p, sharing);
  await button(p, "기록 시작").click();
  await button(p, "파일만 기록").click();
  await button(p, "일시정지").click();
  await expect(p.locator(".nowCard")).toContainText("일시정지");
  await button(p, "재개").click();
  await button(p, "기록 중지").click();
  await expect(button(p, "완료")).toBeVisible();
  await expect(button(p, "완료")).toHaveClass(/solid/);
  await expect(p.locator(".resultPage")).toContainText(
    "이 프로젝트의 지원 형식 파일(AI, BLEND",
  );
  await button(p, "타임라인").click();
  await expect(p.locator(".trace")).toContainText("일시정지");
  await button(p, "이름 변경").click();
  await p.getByLabel("세션 이름").fill("시안 두 번째");
  await button(p, "이름 저장").click();
  await expect(p.locator(".sheetDetail h2")).toHaveText("시안 두 번째");
  await p.keyboard.press("Escape");
  await button(p, "탐색").click();
  await p.getByLabel("기록 검색").fill("두 번째");
  await expect(p.locator(".sessionRow")).toHaveCount(1);
});

test("help tip, idle settings, stopping apps and the stats calendar", async ({
  page: p,
  sharing,
}) => {
  await load(p, sharing);
  const help = button(p, "실행 중인 앱 도움말");
  const tip = p.getByRole("tooltip");
  await help.hover();
  await expect(tip).toBeVisible();
  // The tip's own corner is on top, so it can be hovered and read.
  expect(
    await tip.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(r.right - 10, r.top + 10));
    }),
  ).toBe(true);
  await help.click();
  await p.keyboard.press("Escape");
  await expect(tip).toBeHidden();
  await openSettings(p);
  await button(p, "자동 일시정지 설정").click();
  await p.getByRole("checkbox", { name: "자동 일시정지" }).check();
  await button(p, "1분").click();
  await expect(p.getByLabel("대기 시간")).toHaveValue("1");
  await button(p, "설정 닫기").click();
  await button(p, "기록 시작").click();
  await button(p, "파일과 앱 기록").click();
  await button(p, "앱 기록만 중단").click();
  await expect(p.locator(".nowCard")).toContainText("파일만 기록");
  await button(p, "기록 중지").click();
  await button(p, "탐색").click();
  await button(p, "통계").click();
  await p.locator(".daybar").first().click();
  await expect(p.locator(".sessionRow").first()).toBeVisible();
});

test("from a session to a file version and back, and its apps", async ({
  page: p,
  sharing,
}) => {
  await load(p, sharing);
  await button(p, "탐색").click();
  await p.locator(".sessionRow").first().click();
  // Four saves of two distinct files.
  await expect(p.locator(".summaryLine")).toContainText("파일 2개");
  await expect(p.locator(".summaryLine")).toContainText("파일 저장 4건");
  await button(p, "앱").click();
  await expect(p.locator(".rank")).toContainText("활성 조작 시간");
  await button(p, "파일").click();
  await p.locator(".trace .entry").first().click();
  await expect(p.locator(".trace")).toContainText("−1자 삭제");
  await expect(p.locator(".plot")).toBeVisible();
  await button(p, "이 세션 보기").first().click();
  await expect(p.locator(".sheetDetail h2")).toHaveText("봄 여행 원고 다듬기");
  for (let i = 0; i < 2; i++) await button(p, "돌아가기").click();
  await button(p, "타임라인").click();
  const entry = p.locator(".trace .entry").first();
  await entry.click();
  await button(p, "돌아가기").click();
  await expect(button(p, "타임라인")).toHaveAttribute("aria-pressed", "true");
  await expect(entry).toBeFocused();
  await button(p, "탐색으로").click();
  await button(p, "파일별").click();
  await p.getByLabel("파일 형식").selectOption("PSD");
  await expect(p.locator(".journal .entry")).toHaveCount(1);
});

test("a large project renders only the first files", async ({
  page: p,
  sharing,
}) => {
  await load(p, sharing, true);
  await button(p, "탐색").click();
  await button(p, "파일별").click();
  await expect(p.locator(".journal .entry")).toHaveCount(8);
});

test("the record view looks the same after a round trip through explore", async ({
  page: p,
  sharing,
}) => {
  test.setTimeout(120000);
  await load(p, sharing);
  const sizes = [
    [1100, 740],
    [1280, 800],
    [1440, 900],
    [1024, 768],
    [768, 800],
    [390, 844],
    [320, 740],
  ];
  const results = [];
  for (const [width, height] of sizes)
    for (const colorScheme of ["light", "dark"] as const) {
      const shots: Buffer[] = [];
      for (const returned of [false, true]) {
        if (returned) {
          await button(p, "탐색").click();
          await button(p, "기록").click();
        }
        await p.setViewportSize({ width, height });
        await p.emulateMedia({ colorScheme, reducedMotion: "reduce" });
        await settled(p);
        shots.push(await p.screenshot({ animations: "disabled" }));
        expect(
          await p
            .locator(".deskBody")
            .evaluate((el) => el.scrollWidth - el.clientWidth),
        ).toBeLessThanOrEqual(1);
      }
      results.push({
        width,
        height,
        colorScheme,
        match: await sameShare(p, shots[0], shots[1]),
      });
    }
  // 0.1% of 1100x740 is about 800 pixels, less than one button.
  expect(
    Math.min(...results.map((r) => r.match)),
    JSON.stringify(results),
  ).toBeGreaterThan(0.999);
});

test("the same steps render the same details, paused state and settings in two windows", async ({
  page: p,
  context,
  sharing,
}) => {
  test.setTimeout(90000);
  const other = await context.newPage();
  const time = new Date();
  time.setHours(15, 30, 0, 0);
  const shots: Record<string, Buffer[]> = {};
  for (const t of [other, p]) {
    await t.clock.setFixedTime(time);
    await load(t, sharing);
    await t.emulateMedia({ reducedMotion: "reduce" });
    const capture = async (key: string) => {
      await settled(t);
      (shots[key] ??= []).push(await t.screenshot({ animations: "disabled" }));
    };
    await openSettings(t);
    await button(t, "자동 일시정지 설정").click();
    await capture("settings");
    await button(t, "설정 닫기").click();
    await button(t, "탐색").click();
    await t.locator(".sessionRow").first().click();
    await button(t, "타임라인").click();
    await capture("timeline");
    await button(t, "파일").click();
    await t.locator(".trace .entry").first().click();
    await capture("versions");
    await button(t, "돌아가기").click();
    await button(t, "탐색으로").click();
    await button(t, "파일별").click();
    await capture("files");
    await button(t, "통계").click();
    await capture("stats");
    await button(t, "세션별").click();
    await button(t, "기록").click();
    await button(t, "기록 시작").click();
    await button(t, "파일만 기록").click();
    await expect(button(t, "일시정지")).toBeVisible();
    await capture("running");
    await button(t, "일시정지").click();
    await expect(button(t, "재개")).toBeVisible();
    await capture("paused");
  }
  const match: Record<string, number> = {};
  for (const [key, [a, b]] of Object.entries(shots))
    match[key] = await sameShare(p, a, b);
  expect(
    Math.min(...Object.values(match)),
    JSON.stringify(match),
  ).toBeGreaterThan(0.999);
});

test("local changes survive a neutral public summary in session and file views", async ({
  page: p,
  sharing,
}) => {
  await p.setViewportSize({ width: 1100, height: 740 });
  await installHost(p, { sharing });
  await p.goto("/?regions");
  await button(p, "탐색").click();
  await p.locator(".sessionRow").first().click();
  await button(p, "파일").click();
  const changes = p
    .locator(".trace .chips")
    .filter({ hasText: "4개 구역 중 1개 변경" });
  await expect(changes).toBeVisible();
  await changes.click();
  await expect(
    p.locator(".versionRow .chips").filter({ hasText: "4개 구역 중 1개 변경" }),
  ).toBeVisible();
});

test("verified optional changes qualify only the row with a matching basis", async ({
  page: p,
  sharing,
}) => {
  await installHost(p, { sharing });
  await p.goto("/?optional");
  await button(p, "탐색").click();
  await p.locator(".sessionRow").first().click();
  await button(p, "파일").click();
  const chips = p.locator(".trace .chips");
  await expect(
    chips.filter({ hasText: "기기 전용 · 내부 블록 데이터 변경" }),
  ).toBeVisible();
  await expect(chips.filter({ hasText: "내부 구조 미확인" })).toHaveCount(2);
});

for (const source of ["local_snapshot", "rescan"])
  test(
    "a verified local baseline belongs to its own source " + source,
    async ({ page: p, sharing }) => {
      await installHost(p, { sharing });
      await p.addInitScript((source) => {
        const ipc = Reflect.get(window, "__TAURI_INTERNALS__"),
          original = ipc.invoke;
        ipc.invoke = async (cmd: string, args: any) => {
          const data = await original(cmd, args);
          if (cmd === "state") {
            const row = data.projects[0].rows[1];
            row.record.observation.source = source;
            row.record.observation.limits = [
              "baseline",
              "unsupported",
              "format_unconfirmed",
            ];
            row.detail_v2 = {
              state: "baseline",
              basis: null,
              source: source === "rescan" ? "rescan" : "live",
              revision: 0,
              facts: {
                optional_format_blend: 1,
                optional_baseline: 1,
                optional_object_blocks: 4,
              },
            };
          }
          return data;
        };
      }, source);
      await p.goto("/?optional");
      await button(p, "탐색").click();
      await p.locator(".sessionRow").first().click();
      await button(p, "파일").click();
      const chips = p.locator(".trace .chips");
      const first = chips.filter({
        hasText: source === "rescan" ? "재검사" : "첫 저장본",
      });
      await expect(
        first.filter({ hasText: "기기 전용 · 기준 저장" }),
      ).toHaveCount(1);
      await expect(chips.filter({ hasText: "내부 구조 미확인" })).toHaveCount(
        1,
      );
    },
  );
