import { test, expect } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import type { Row } from "../apps/desktop/src/log.js";

// A file moved from 원고/초고.docx to 완료/작품.docx while a new 초고.docx took
// its old place. The old location lists only what was saved there, and a
// live link between saves can be separated, relinked and restored. The
// original records are never rewritten. Synthetic bridge only.

test("an old location leaves out its replacement, and a live link can be corrected and restored", async ({
  page,
}, info) => {
  const before = "원고/초고.docx";
  const after = "완료/작품.docx";
  const docx = (id: number, relative: string): Row => ({
    id,
    epoch: 1,
    previous: null,
    relative,
    record: {
      observed_at: `2026-12-14T09:0${id}:00Z`,
      analyzer: { id: "hhh.docx", version: "1.0.0" },
      observation: {
        format: "docx",
        source: "local_snapshot",
        state: "baseline",
        limits: ["baseline"],
      },
    },
  });
  // Save 5 changed the moved file and is linked to save 1.
  const linked: Row = {
    ...docx(5, before),
    currentRelative: after,
    previous: 1,
  };
  Object.assign(linked.record.observation, {
    state: "changed",
    limits: ["local_comparison"],
    changes: { characters_added: 8, characters_removed: 0 },
  });
  // Neither another format nor a save from before epochs can be linked.
  const sheet = docx(2, "표.xlsx");
  sheet.record.observation.format = "xlsx";
  const legacy = docx(3, "기존.docx");
  delete legacy.epoch;
  const rows = [
    { ...docx(1, before), currentRelative: after },
    sheet,
    legacy,
    docx(4, "수정.docx"),
    linked,
    docx(6, before),
  ];
  const corrections: unknown[] = [];
  await page.exposeFunction(
    "correctionHost",
    (cmd: string, args: { input: { kind: string; earlier?: number } }) => {
      if (cmd === "state")
        return {
          projects: [
            {
              id: "local",
              name: "글",
              tracking: true,
              rows,
              pending: 0,
              error: null,
            },
          ],
          apps: [],
          autostart: false,
        };
      if (cmd !== "import_history") throw Error(cmd);
      const input = args.input;
      corrections.push(input);
      switch (input.kind) {
        case "live_separate":
          Object.assign(linked, { previous: null, correction: "separated" });
          break;
        case "live_link":
          Object.assign(linked, {
            previous: input.earlier,
            correction: "linked",
          });
          break;
        case "live_restore":
          linked.previous = 1;
          delete linked.correction;
      }
      return { running: false, report: {} };
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "correctionHost") },
    }),
  );
  await page.goto("/");
  const history = page.getByRole("region", { name: "작업 이력" });
  const listed = history.locator("[data-row]");
  const pick = (group: string, name: string) =>
    page
      .getByRole("group", { name: group })
      .getByRole("button", { name, exact: true })
      .click();

  // The new 초고.docx has only its own save.
  await pick("현재 위치", "초고.docx");
  await expect(listed).toHaveCount(1);
  await expect(history).not.toContainText("8자 추가");
  // The old location has the two saves made there before the move.
  await pick("이전 위치", "초고.docx");
  await expect(listed).toHaveCount(2);
  await expect(history).toContainText("8자 추가");
  await pick("현재 위치", "작품.docx");
  await expect(listed).toHaveCount(2);

  await page.setViewportSize({ width: 320, height: 680 });
  const correct = history
    .locator('[data-row="5"]')
    .getByRole("button", { name: /이력 정정/ });
  const dialog = page.getByRole("dialog");
  await correct.press("Enter");
  await expect(dialog).toContainText(before);
  await expect(dialog).toContainText(after);
  await expect(dialog).toContainText(
    "저장 당시의 원본 기록은 그대로 유지됩니다",
  );
  await page.screenshot({ path: info.outputPath("correction.png") });
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa"])
    .analyze();
  expect(violations.map((v) => v.id)).toEqual([]);

  await dialog.getByRole("button", { name: "연결 해제" }).press("Enter");
  await expect(history).toContainText("연결 해제 · 비교 미상");
  await expect(history).not.toContainText("8자 추가");

  // Only DOCX saves from the same epoch are offered.
  await correct.press("Enter");
  await expect(dialog.getByRole("option")).toHaveCount(3);
  await dialog.getByLabel("이전 버전 선택").selectOption("4");
  await dialog.getByRole("button", { name: "이전 버전 연결" }).click();
  await expect(history).toContainText("연결 정정 · 비교 미상");
  await expect(history).not.toContainText("8자 추가");

  await correct.press("Enter");
  await expect(dialog).toContainText("수정.docx");
  await dialog.getByRole("button", { name: "원래대로 되돌리기" }).click();
  await expect(history).toContainText("8자 추가");
  expect(corrections).toEqual([
    { kind: "live_separate", project: "local", later: 5 },
    { kind: "live_link", project: "local", later: 5, earlier: 4 },
    { kind: "live_restore", project: "local", later: 5 },
  ]);
});
