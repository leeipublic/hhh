import { AxeBuilder } from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import type { Row } from "../apps/desktop/src/log.js";

// Keyboard focus in the work history survives paging, filters, rows that
// disappear in the background and new saves arriving while a group is open.
// The bridge only answers "state"; any other command is recorded.

// A save of 글/책.docx. Without `added` it is a baseline.
function save(id: number, added?: number): Row {
  const first = added === undefined;
  return {
    id,
    epoch: 1,
    previous: first ? null : id - 1,
    relative: "글/책.docx",
    record: {
      observed_at: "2026-12-12T10:10:00+09:00",
      analyzer: { id: "hhh.docx", version: "1.0.0" },
      observation: {
        source: "local_snapshot",
        format: "docx",
        state: first ? "baseline" : "changed",
        limits: [first ? "baseline" : "local_comparison"],
        changes: first
          ? undefined
          : { characters_added: added, characters_removed: 0 },
      },
    },
  };
}

async function open(page: Page, rows: Row[]) {
  const project = { id: "p", name: "책", rows, tracking: true, pending: 0 };
  const other: string[] = [];
  await page.exposeFunction("focusHost", (cmd: string) => {
    if (cmd === "state")
      return { projects: [project], apps: [], autostart: false };
    other.push(cmd);
  });
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "focusHost") },
    }),
  );
  await page.goto("/");
  const log = page.getByRole("region", { name: "작업 이력" });
  await expect(log).toBeVisible();
  return {
    project,
    log,
    other,
    exportOf: (id: number) =>
      log
        .locator(`[data-observation="${id}"]`)
        .getByRole("button", { name: "기록 내보내기" }),
    correctionOf: (id: number) =>
      log
        .locator(`[data-row="${id}"]`)
        .getByRole("button", { name: /이력 정정/ }),
  };
}

test("a large group shows its first and total change and restores the focused save across filters", async ({
  page,
}) => {
  const rows = [save(1)];
  for (let i = 0; i < 360; i++) rows.push(save(i + 2, i === 0 ? 8 : 1));
  const { log, exportOf, other } = await open(page, rows);
  const group = log.getByRole("button", { name: /저장 360건/ });
  await expect(group).toContainText("첫 변화 · 본문 8자 추가");
  await expect(group).toContainText("순증감 +367자");
  await group.press("Enter");
  // 200 members of the group plus the baseline.
  await expect(log.getByRole("button", { name: "기록 내보내기" })).toHaveCount(
    201,
  );
  await log.getByRole("button", { name: "이전 저장본" }).press("Enter");
  await exportOf(15).focus();
  await page.getByRole("button", { name: "글", exact: true }).press("Enter");
  await expect(group).toHaveAttribute("aria-expanded", "false");
  await page.getByRole("button", { name: "책", exact: true }).press("Enter");
  await expect(group).toHaveAttribute("aria-expanded", "true");
  await log.press("Enter");
  await expect(exportOf(15)).toBeFocused();
  await expect(exportOf(15)).toBeInViewport();
  expect(other).toEqual([]);
});

test("when the row behind an open dialog goes away, focus moves on and the dialog stays closed", async ({
  page,
}) => {
  const rows = [save(1), save(2), save(3)];
  const { correctionOf, log } = await open(page, rows);
  const dialog = page.getByRole("dialog");
  await correctionOf(2).press("Enter");
  await expect(dialog).toBeVisible();
  rows.splice(1, 1);
  await expect(dialog).toHaveCount(0);
  await expect(correctionOf(3)).toBeFocused();
  // The row coming back does not reopen its dialog.
  rows.splice(1, 0, save(2));
  await expect(log.locator('[data-row="2"]')).toHaveCount(1);
  await expect(dialog).toHaveCount(0);
});

test("a tree page or history page that closes under the keyboard hands focus back", async ({
  page,
}) => {
  const rows: Row[] = [];
  for (let i = 1; i <= 905; i++)
    rows.push({
      ...save(i),
      relative: `file${String(i).padStart(4, "0")}.docx`,
    });
  const { log } = await open(page, rows);
  const more = page.getByRole("button", { name: "다음 위치", exact: true });
  await more.press("Enter");
  // The second tree page disappears while it has focus.
  rows.splice(61);
  await expect(more).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "file0001.docx", exact: true }),
  ).toBeFocused();
  for (let i = 62; i <= 905; i++) rows.push(save(i));
  await expect(log.locator('[data-row="905"]')).toHaveCount(1);
  const earlier = log.getByRole("button", { name: "이전 기록 더 보기" });
  await earlier.press("Enter");
  await earlier.press("Enter");
  expect(await log.locator("[data-row]").count()).toBeLessThanOrEqual(400);
  await log.getByRole("button", { name: "최근 기록으로 이동" }).press("Enter");
  await expect(log).toBeFocused();
  await expect(log.locator('[data-row="905"]')).toBeInViewport();
});

test("each limited save offers one recovery hint that fits its source and starts nothing", async ({
  page,
}) => {
  await page.setViewportSize({ width: 320, height: 640 });
  const rows = [save(1), save(2)];
  rows[0].record.observation.limits = ["damaged"];
  rows[1].record.observation.limits = ["limited"];
  rows[1].record.observation.source = "historical_import";
  const { log, other, project } = await open(page, rows);
  const hints = log.getByText("다시 확인 방법", { exact: true });
  await expect(hints).toHaveCount(2);
  await hints.first().press("Enter");
  await expect(log).toContainText("다시 저장하면");
  // Without tracking, the hint for the tracked file says to start it.
  project.tracking = false;
  await expect(log).toContainText("추적을 시작");
  await hints.last().press("Enter");
  await expect(log).toContainText("다시 가져오세요");
  expect(await log.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"])
    .analyze();
  expect(violations).toEqual([]);
  expect(other).toEqual([]);
});

test("a new save does not move an open group, and Escape returns to that group", async ({
  page,
}) => {
  const rows = [save(1)];
  for (let i = 0; i < 260; i++) rows.push(save(i + 2, 1));
  const { log, exportOf } = await open(page, rows);
  const group = log.getByRole("button", { name: /저장 26.건/ });
  await group.press("Enter");
  await exportOf(175).focus();
  await expect(exportOf(175)).toBeInViewport();
  const top = () =>
    exportOf(175).evaluate((el) => el.getBoundingClientRect().top);
  const before = await top();
  rows.push(save(262, 1));
  const arrived = page.getByRole("button", { name: "새 기록 1건" });
  await expect(arrived).toBeVisible();
  await expect(exportOf(175)).toBeFocused();
  expect(await top()).toBe(before);
  await log.evaluate((el) => {
    el.scrollTop = el.scrollHeight;
  });
  await expect(exportOf(261)).toBeInViewport();
  await expect(exportOf(262)).toHaveCount(0);
  await arrived.press("Enter");
  await expect(exportOf(262)).toBeInViewport();
  await exportOf(262).press("Escape");
  await expect(group).toBeFocused();
  await expect(group).toHaveAttribute("aria-expanded", "false");
});

test("live history follows a new save when the reader is at the end", async ({
  page,
}) => {
  const rows = Array.from({ length: 40 }, (_, i) => ({
    ...save(i + 1),
    relative: `file${i + 1}.docx`,
  }));
  const { log, exportOf } = await open(page, rows);
  await expect(exportOf(40)).toBeInViewport();
  rows.push({ ...save(41), relative: "file41.docx" });
  await expect(exportOf(41)).toBeInViewport();
  await expect(log).toBeVisible();
  expect(
    await log.evaluate(
      (el) => el.scrollHeight - el.clientHeight - el.scrollTop,
    ),
  ).toBeLessThanOrEqual(1);
});
