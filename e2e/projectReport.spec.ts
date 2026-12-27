import { test, expect } from "./fixtures/test.js";
import type { Page } from "@playwright/test";
import { LANGUAGE_KEY } from "../apps/desktop/src/edition.js";

async function reportHost(page: Page, empty = false) {
  await page.addInitScript((empty) => {
    const api = Reflect.get(window, "__TAURI_INTERNALS__");
    const previous = api.invoke;
    const commands: unknown[] = [];
    Reflect.set(window, "reportCalls", commands);
    const receipt = {
      reportId: "abcdefghijk12345678901",
      issuedMs: 10000,
      cutoffMs: 9000,
      sha256: "a".repeat(64),
      pages: 2,
      byteLength: 6000,
    };
    let history: (typeof receipt)[] = [];
    let attempts = 0;
    api.invoke = async (cmd: string, args: Record<string, unknown>) => {
      if (!cmd.startsWith("report_")) {
        const result = await previous(cmd, args);
        if (empty && cmd === "state") result.projects = [];
        return result;
      }
      commands.push([cmd, args]);
      switch (cmd) {
        case "report_prepare":
          return "job" + ++attempts;
        case "report_status":
          if (Reflect.get(window, "collecting")) return { stage: "collecting" };
          return {
            stage: "ready",
            pages: 2,
            summary: {
              events: 24,
              sessions: 4,
              images: 0,
              apps: 0,
              files: 2,
              scenes: 12,
              recordings: 2,
              exceptions: 2,
              workMs: 70000,
              byteLength: 5800,
              excluded: 1,
              unsupported: 1,
              maskedApps: 0,
              excludedApps: 3,
              unavailableRecordings: true,
              unavailableScenes: true,
              firstMs: 100,
              cutoffMs: 9000,
              observed: 22,
              imported: 1,
              rescans: 1,
              gaps: 2,
              pausedMs: 900,
              corrected: 1,
            },
          };
        case "report_preview":
          return "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        case "report_issue":
          if (Reflect.get(window, "stale")) throw "report_stale";
          if (Reflect.get(window, "inside")) throw "report_folder";
          if (Reflect.get(window, "cancelSave")) return null;
          history = [receipt];
          return receipt;
        case "report_cancel":
          return;
        case "report_history":
          return history;
        case "report_forget":
          history = [];
          return;
        case "report_verify":
          return {
            ...receipt,
            signature: args.expectedSha256 ? "invalid" : "intact",
            comparison: args.expectedSha256
              ? args.expectedSha256 === receipt.sha256
                ? "match"
                : "different"
              : "no_reference",
            attachment: "match",
            trust: "self_signed",
          };
        default:
          throw cmd;
      }
    };
  }, empty);
  await page.goto("/");
}
const button = (page: Page, name: string) =>
  page.getByRole("button", { name, exact: true });
const calls = (page: Page) =>
  page.evaluate(() => Reflect.get(window, "reportCalls"));

test("full project from filtered Explore, cancellation, stale preview, issue and local history", async ({
  page,
  host,
}) => {
  await host();
  await reportHost(page);
  await expect(button(page, "탐색")).toBeVisible();
  const external: string[] = [];
  page.on("request", (r) => external.push(r.url()));
  const click = (name: string) => button(page, name).click();
  await click("탐색");
  await page.getByLabel("기록 검색").fill("원고");
  await click("작업 기록서 발급");
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByLabel("제출용 표시명")).toHaveValue("프로젝트 01");
  await click("미리보기");
  await expect(dialog.getByRole("img")).toBeVisible();
  await expect(dialog.getByText("제외된 앱 기록")).toBeVisible();
  await expect(
    dialog.getByText("녹화 내역을 확인할 수 없습니다."),
  ).toBeVisible();
  await expect(
    dialog.getByText("일부 장면을 확인할 수 없습니다."),
  ).toBeVisible();
  expect(await calls(page)).toContainEqual([
    "report_prepare",
    {
      projectId: "p",
      options: {
        projectLabel: "프로젝트 01",
        creatorLabel: "",
        locale: "ko",
        includeImages: false,
        includeApps: false,
        showAppNames: false,
        timeZone: expect.any(String),
        zoneName: await page.evaluate(
          () => Intl.DateTimeFormat().resolvedOptions().timeZone,
        ),
      },
    },
  ]);
  await dialog.getByRole("spinbutton").fill("2");
  await dialog.getByRole("spinbutton").press("Enter");
  await expect(dialog.getByRole("img")).toHaveAttribute("alt", "미리보기 2");
  await dialog.press("ArrowLeft");
  await expect(dialog.getByRole("img")).toHaveAttribute("alt", "미리보기 1");
  await dialog.press("ArrowRight");
  await expect
    .poll(() => calls(page))
    .toContainEqual(["report_preview", { jobId: "job1", page: 2 }]);
  await click("돌아가기");
  await expect
    .poll(() => calls(page))
    .toContainEqual(["report_cancel", { jobId: "job1" }]);
  await dialog.getByRole("combobox").selectOption("en");
  await click("미리보기");
  await page.evaluate(() => Reflect.set(window, "stale", true));
  await click("PDF 저장 · hhh offline 버전 생성");
  await expect(dialog.getByRole("alert")).toContainText("다시");
  await expect(dialog.getByRole("img")).toHaveCount(0);
  await page.evaluate(() => Reflect.set(window, "stale", false));
  await click("미리보기");
  await click("PDF 저장 · hhh offline 버전 생성");
  await expect(dialog.getByText("a".repeat(64))).toBeVisible();
  await click("닫기");
  await expect(page.getByLabel("기록 검색")).toHaveValue("원고");
  await expect(button(page, "작업 기록서 발급")).toBeFocused();
  await click("작업 기록서 발급");
  await click("발급 내역");
  await click("파일 대조");
  await click("PDF 선택");
  await expect(page.getByText("발급본과 일치")).toBeVisible();
  await expect(page.getByText("서명 오류")).toBeVisible();
  await page.keyboard.press("Escape");
  page.once("dialog", (d) => d.accept());
  await click("내역 삭제");
  await expect(button(page, "파일 대조")).toHaveCount(0);
  expect(external.filter((url) => !url.startsWith("data:"))).toEqual([]);
});

test("recipient without a project checks a file with or without a separate fingerprint", async ({
  page,
  host,
}) => {
  await host();
  await reportHost(page, true);
  await button(page, "받은 기록서 확인").click();
  await button(page, "PDF 선택").click();
  await expect(page.getByText("서명 후 변경 없음")).toBeVisible();
  await expect(page.getByText("발급본 대조 안 됨")).toBeVisible();
  await page.getByRole("textbox").fill("invalid");
  await expect(button(page, "PDF 선택")).toBeDisabled();
  await page.getByRole("textbox").fill("b".repeat(64));
  await expect(page.getByText("서명 후 변경 없음")).toHaveCount(0);
  await button(page, "PDF 선택").click();
  await expect(page.getByText("전달받은 기준 파일과 다릅니다")).toBeVisible();
  await expect(page.getByText("서명 오류")).toBeVisible();
  expect(await calls(page)).toEqual([
    ["report_verify", { expectedSha256: null }],
    ["report_verify", { expectedSha256: "b".repeat(64) }],
  ]);
});

test("cancel collection, revoke consent and retry a cancelled native save from a selected file", async ({
  page,
  host,
}) => {
  await host();
  await reportHost(page);
  const click = (name: string) => button(page, name).click();
  await click("여행 원고.docx");
  await click("작업 기록서 발급");
  const dialog = page.getByRole("dialog");
  const apps = dialog.getByLabel("허용된 앱 활동 구간 포함");
  const names = dialog.getByLabel("허용된 앱 이름 모두 공개");
  await expect(names).toBeDisabled();
  await apps.check();
  await names.check();
  await apps.uncheck();
  await expect(names).not.toBeChecked();
  await expect(names).toBeDisabled();
  await page.evaluate(() => Reflect.set(window, "collecting", true));
  await click("미리보기");
  await expect(dialog.getByRole("progressbar")).toBeVisible();
  await click("취소");
  await expect
    .poll(() => calls(page))
    .toContainEqual(["report_cancel", { jobId: "job1" }]);
  await page.evaluate(() => {
    Reflect.set(window, "collecting", false);
    Reflect.set(window, "cancelSave", true);
  });
  await click("미리보기");
  await click("PDF 저장 · hhh offline 버전 생성");
  await expect(dialog.getByRole("img")).toBeVisible();
  await page.evaluate(() => {
    Reflect.set(window, "cancelSave", false);
    Reflect.set(window, "inside", true);
  });
  // A folder being recorded is refused by name, not as a full disk.
  await click("PDF 저장 · hhh offline 버전 생성");
  await expect(dialog).toContainText(
    "hhh에 추가한 프로젝트 폴더 안에는 저장할 수 없어요",
  );
  await page.evaluate(() => Reflect.set(window, "inside", false));
  await click("미리보기");
  await click("PDF 저장 · hhh offline 버전 생성");
  await expect(dialog.getByText("a".repeat(64))).toBeVisible();
  const actions = await calls(page);
  expect(actions.filter(([cmd]: string[]) => cmd === "report_issue")).toEqual([
    ["report_issue", { jobId: "job2" }],
    ["report_issue", { jobId: "job2" }],
    ["report_issue", { jobId: "job3" }],
  ]);
  expect(actions[0]).toEqual([
    "report_prepare",
    {
      projectId: "p",
      options: expect.objectContaining({
        showAppNames: false,
        includeApps: false,
      }),
    },
  ]);
});

for (const tag of ["ko", "en", "ja", "zh-Hans", "yue-Hant", "es", "fr", "it"]) {
  test("report layout " + tag, async ({ page, host }) => {
    await host();
    await page.addInitScript(
      ([key, tag]) => localStorage.setItem(key, tag),
      [LANGUAGE_KEY, tag],
    );
    await reportHost(page);
    await page.locator(".projectNav button").nth(1).click();
    await page.locator("[data-project-report]").click();
    const dialog = page.getByRole("dialog");
    const fits = async () => {
      for (const [width, height] of [
        [320, 480],
        [1100, 740],
      ]) {
        await page.setViewportSize({ width, height });
        expect(
          await dialog.evaluate((d) => d.scrollWidth - d.clientWidth),
        ).toBeLessThanOrEqual(1);
      }
    };
    await fits();
    await dialog.locator("button.solid").click();
    await expect(dialog.getByRole("img")).toBeVisible();
    await fits();
    await dialog.locator("button.solid").click();
    await expect(dialog.getByText("a".repeat(64))).toBeVisible();
    await fits();
  });
}
