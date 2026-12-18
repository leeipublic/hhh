import { test, expect } from "@playwright/test";
import {
  summarize,
  type Observation,
} from "../apps/desktop/src/workSummary.js";
import { mountGroups } from "./fixtures/workGroups.js";

// Grouped work for one document saved four times plus an undated copy in
// another folder, driven only by keyboard in a narrow window. Only
// summarize() from workSummary.ts is app code here: the filter buttons,
// groups, dialog and focus return come from the synthetic harness in
// e2e/fixtures/workGroups.ts, so those checks guard the harness and the
// summary it renders, not an app screen.
test("synthetic grouped work: summarize per folder, filters by keyboard, opens one save, keeps an undated day", async ({
  page,
}, info) => {
  const save = (id: number, added: number): Observation => ({
    project: "book",
    file: "one",
    branch: "main",
    epoch: 1,
    relative: "원고/첫 장.docx",
    rule: "text-v1",
    id,
    seq: id,
    revision: 1,
    kind: id === 1 ? "baseline" : "save",
    at: `2026-12-14T09:4${id - 1}:00+07:00`,
    comparison: id === 1 ? undefined : { basis: id - 1, added, removed: 0 },
  });
  const rows = [save(1, 0), save(2, 8), save(3, 10), save(4, 5)];
  rows.push({
    ...rows[0],
    id: 5,
    seq: 5,
    file: "two",
    relative: "자료/첫 장.docx",
    kind: "historical",
    at: null,
  });
  const scopes = ["", "원고", "원고/첫 장.docx", "자료"].map((path) => ({
    path,
    days: summarize(rows, "book", path),
  }));
  const requests: string[] = [];
  page.on("request", (request) => requests.push(request.url()));
  await page.setViewportSize({ width: 320, height: 680 });
  await page.setContent(
    '<!DOCTYPE html><html lang="ko"><title>합성 작업</title><body></body></html>',
  );
  await page.evaluate(mountGroups, { scopes, rows });
  const press = (name: string, key = "Enter", exact = true) =>
    page.getByRole("button", { name, exact }).press(key);

  const saves = page.getByText(/저장 3건/);
  const second = page.getByRole("button", { name: "09:42 · 10자 추가" });
  await expect(page.getByText("날짜 미정")).toBeVisible();
  await expect(page.getByText(/본문 23자 추가/).first()).toBeVisible();

  // One save opens alone, without the day's total.
  await saves.press("Enter");
  await second.press("Enter");
  const sheet = page.getByRole("dialog");
  await expect(sheet).toContainText("10자 추가");
  await expect(sheet).not.toContainText("23자");
  await page.keyboard.press("Escape");
  await expect(second).toBeFocused();

  // The other folder has only the undated copy and no zero totals.
  await press("자료");
  await expect(saves).toHaveCount(0);
  await expect(page.getByText(/0자/)).toHaveCount(0);

  // Back to everything, focus returns to the same save.
  await press("전체", "Enter", false);
  await expect(second).toBeFocused();

  await press("원고/첫 장.docx", "Enter", false);
  await expect(page.getByText("날짜 미정")).toHaveCount(0);
  await expect(saves).toBeVisible();
  await saves.press("Space");
  await expect(second).toBeVisible();

  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(
    320,
  );
  await page.screenshot({ path: info.outputPath("groups.png") });
  expect(requests).toEqual([]);
});
