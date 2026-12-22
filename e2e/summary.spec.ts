import { AxeBuilder } from "@axe-core/playwright";
import { expect, test, type Locator, type Page } from "@playwright/test";
import type { Row } from "../apps/desktop/src/log.js";

// The daily totals, the work summary dialog and the device overview all read
// the same local saves. These cases cover midnight, paging past 200 groups,
// live corrections, undated saves and structural formats. Synthetic bridge.

// One save of 초고/글.docx at "DDTHH:MM:SS" in December 2026 (+09:00).
// Without a delta it is a baseline; with one it changes the previous save.
function docx(id: number, when: string, delta?: number): Row {
  const first = delta === undefined;
  return {
    id,
    previous: first ? null : id - 1,
    epoch: 1,
    relative: "초고/글.docx",
    record: {
      observed_at: `2026-12-${when}+09:00`,
      analyzer: { id: "hhh.docx", version: "1.0.0" },
      observation: {
        format: "docx",
        source: "local_snapshot",
        state: first ? "baseline" : "changed",
        limits: [first ? "baseline" : "local_comparison"],
        changes: first
          ? undefined
          : {
              characters_added: Math.max(0, delta),
              characters_removed: Math.max(0, -delta),
            },
      },
    },
  };
}

async function open(
  page: Page,
  rows: Row[],
  pictures?: { enabled: boolean; items: number[]; bad?: number },
) {
  const exported: unknown[] = [];
  let links: { target: number; kind: string }[] = [];
  await page.exposeFunction("summaryHost", (cmd: string, args: unknown) => {
    if (cmd === "scene_action" && pictures) {
      const { input } = args as { input: { op: string; scene: number } };
      if (input.op === "list")
        return {
          enabled: pictures.enabled,
          items: pictures.items.map((id) => ({
            id,
            version: id,
            source: "observed",
            date: "2026-12-14",
            favorite: false,
            palette: [id],
          })),
        };
      if (input.op === "image" && input.scene !== pictures.bad)
        return "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMB/awKkO8AAAAASUVORK5CYII=";
      throw Error("missing");
    }
    if (cmd === "recording_links") {
      const { action, projectId, rowId, target } = args as {
        action: string;
        projectId: string;
        rowId: number;
        target: number;
      };
      expect([projectId, rowId]).toEqual(["local", 1]);
      if (action !== "list") {
        expect(target).toBe(2);
        links = action === "unlink" ? [] : [{ target, kind: action }];
      }
      return links;
    }
    if (cmd === "comparison_regions") {
      expect(args).toEqual({
        projectId: "local",
        rowId: 3,
        basisId: 2,
        revision: 1,
      });
      return { columns: 2, rows: 2, changed: [3] };
    }
    if (cmd === "export_record") return void exported.push(args);
    if (cmd !== "state") throw new Error(cmd);
    return {
      scenes: pictures?.enabled,
      projects: [
        {
          id: "local",
          name: "책",
          tracking: true,
          pending: 0,
          error: null,
          rows,
        },
      ],
      apps: [],
      autostart: false,
    };
  });
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "summaryHost") },
    }),
  );
  await page.goto("/");
  return {
    exported,
    log: page.getByRole("region", { name: "작업 이력" }),
    overview: page.getByRole("region", { name: "기기 작업 현황" }),
  };
}

const noOverflow = (region: Locator) =>
  region.evaluate((el) => el.scrollWidth - el.clientWidth);

test("a session across midnight and past the first 200 groups still opens its first day", async ({
  page,
}, info) => {
  const rows = [
    docx(1, "14T23:40:00"),
    docx(2, "14T23:42:00", 8),
    docx(3, "14T23:45:00", 10),
    docx(4, "14T23:49:59", 5),
    docx(5, "14T23:54:59", 0),
    docx(6, "14T23:59:59", 0),
    docx(7, "15T00:00:01", 8),
    docx(8, "15T00:01:00", -8),
  ];
  const { exported, log } = await open(page, rows);
  const day14 = log.getByRole("group", { name: "2026. 12. 14 일별 변화" });
  const day15 = log.getByRole("group", { name: "2026. 12. 15 일별 변화" });
  await expect(day14).toContainText("변경 확인 1개 · 변화 3회");
  await expect(day14).toContainText("본문 23자 추가 · 0자 삭제 · 순증감 +23자");
  // Saves without a change are listed but not counted as changes.
  await expect(log.locator('[data-row="5"], [data-row="6"]')).toHaveCount(2);
  await expect(day15).toContainText("변경 확인 1개 · 변화 2회");
  await expect(day15).toContainText("본문 8자 추가 · 8자 삭제 · 순증감 0자");

  await page.setViewportSize({ width: 320, height: 680 });
  await page.emulateMedia({ colorScheme: "dark" });
  const summary = page.getByRole("button", { name: "작업 요약" });
  const dialog = page.getByRole("dialog", { name: "작업 요약" });
  await summary.press("Enter");
  await expect(dialog).toContainText("활동 2일 · 작업 파일 1개 · 저장 8건");
  await expect(dialog).toContainText(
    "최초 등록 1건 · 파일 내용 변경 7건 · 분석으로 확인된 변화 5회",
  );
  await page.screenshot({ path: info.outputPath("summary.png") });
  expect(await noOverflow(dialog)).toBe(0);
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa"])
    .analyze();
  expect(violations).toEqual([]);
  await page.keyboard.press("Escape");
  await expect(summary).toBeFocused();

  // 205 later baselines push the first day beyond the first page.
  for (let i = 0; i < 205; i++) rows.push(docx(9 + i, "16T00:00:00"));
  await page.reload();
  await expect(
    log.getByRole("button", { name: "이전 기록 더 보기" }),
  ).toBeVisible();
  await expect(day14).toHaveCount(0);
  await summary.press("Enter");
  await dialog
    .getByRole("button", { name: /2026. 12. 14.*기록 보기/ })
    .press("Enter");
  const heading = log.getByRole("heading", { name: "2026. 12. 14" });
  await expect(heading).toBeFocused();
  await expect(heading).toBeInViewport();
  const saves = log.getByRole("button", { name: /저장 3건/ });
  await saves.press("Enter");
  await expect(saves).toHaveAttribute("aria-expanded", "true");
  await page.screenshot({ path: info.outputPath("first-day.png") });
  // The second export button in this group belongs to save 3.
  await log
    .locator('[data-row="2"]')
    .getByRole("button", { name: "기록 내보내기" })
    .nth(1)
    .press("Enter");
  await expect.poll(() => exported).toEqual([{ id: "local", rowId: 3 }]);
});

test("rescans, imported dates and undated saves stay apart through a live correction", async ({
  page,
}) => {
  const rows = [
    docx(1, "14T10:00:00"),
    docx(2, "14T10:01:00", 8),
    docx(3, "14T10:02:00", 5),
    docx(4, "14T10:00:00"),
    docx(5, "14T10:04:00", 2),
  ];
  for (const hwpx of rows.slice(3)) {
    hwpx.relative = "원고.hwpx";
    hwpx.record.analyzer!.id = "hhh.hwpx";
    hwpx.record.observation.format = "hwpx";
  }
  // A rescan has only an analysis time.
  const rescan = docx(6, "14T14:20:00");
  rescan.record.observation.source = "rescan";
  rescan.record.analyzed_at = rescan.record.observed_at;
  delete rescan.record.observed_at;
  // An imported save carries the date its creator assigned.
  const imported = structuredClone(rescan);
  imported.id = 7;
  Object.assign(imported.record.observation, {
    source: "historical_import",
    date: "2026-12-14",
    date_source: "creator_assigned",
  });
  // A snapshot without an observation time has no date at all.
  const undated = structuredClone(rescan);
  undated.id = 8;
  undated.record.observation.source = "local_snapshot";
  const { log } = await open(page, [...rows, rescan, imported, undated]);
  const totals = log.getByRole("group", { name: /일별 변화/ });
  await expect(totals).toContainText("DOCX · 본문 13자 추가");
  await expect(totals).toContainText("HWPX · 본문 2자 추가");
  await expect(
    log.getByRole("heading", { name: "재검사 · 2026. 12. 14" }),
  ).toBeVisible();
  await expect(
    log.getByRole("heading", { name: "과거 기록 · 2026. 12. 14" }),
  ).toBeVisible();
  const undatedRow = log.locator('[data-row="8"]');
  await expect(undatedRow).toContainText("날짜 미상");
  await expect(undatedRow).not.toContainText("14:20");

  // Linking save 3 elsewhere makes the DOCX comparison unknown.
  rows[2].correction = "linked";
  await expect(totals).toContainText("DOCX · 비교 미상");
  await expect(totals).not.toContainText("본문 0자");
  await expect(totals).not.toContainText("본문 13자");
  await expect(totals).toContainText("HWPX · 본문 2자 추가");
  await expect(log.getByRole("button", { name: /저장 2건/ })).toHaveCount(0);
  await page.getByRole("button", { name: "작업 요약" }).press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText(
    "활동 1일 · 작업 파일 2개 이상 · 저장 5건",
  );
  await expect(dialog).toContainText(
    "최초 등록 2건 · 파일 내용 변경 2건 · 분석으로 확인된 변화 2회 · 분류 미상 1건",
  );
});

test("the range and its bars open the exact day, and comparisons follow corrections", async ({
  page,
}) => {
  await page.clock.setFixedTime(new Date("2026-12-15T08:00:00Z"));
  const characters = [10, 18, 10, 10];
  const rows = [
    docx(1, "14T23:40:00"),
    docx(2, "14T23:42:00", 8),
    docx(3, "14T23:44:00", -8),
    docx(4, "15T01:00:00", 0),
  ];
  rows.forEach((row, i) => {
    row.record.observation.metrics = { characters: characters[i] };
  });
  for (let i = 0; i < 205; i++) rows.push(docx(5 + i, "15T02:00:00"));
  const { exported, log, overview } = await open(page, rows);
  await expect(overview).toContainText("활동 2일");
  await expect(overview).toContainText("작업 파일 206개");
  await expect(overview).toContainText("분석으로 확인된 변화 2회");

  // Everything below works without a network.
  await page.context().setOffline(true);
  await overview
    .getByRole("button", { name: "오늘", exact: true })
    .press("Enter");
  await expect(overview).toContainText("기기 저장 기록 206건");
  await expect(overview).toContainText("활동 1일");
  await expect(overview).toContainText("최초 등록 205건");
  await expect(overview).toContainText("파일 내용 변경 1건");
  await expect(overview).toContainText("분석으로 확인된 변화 0회");

  await overview.getByRole("button", { name: "최근 30일" }).click();
  const bars = overview
    .getByRole("group", { name: "날짜별 저장 기록과 확인된 변화" })
    .getByRole("button");
  await expect(bars).toHaveCount(30);
  await bars.last().press("ArrowLeft");
  await page.keyboard.press("Enter");
  await expect(
    log.getByRole("heading", { name: "2026. 12. 14" }),
  ).toBeFocused();
  await expect(log.locator("[data-row]")).toHaveCount(2);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  const group = log.getByRole("button", {
    name: /저장 2건 · 파일 내용 변경 2건.*분석으로 확인된 변화 2회/,
  });
  await expect(group).toBeFocused();
  await page.keyboard.press("Enter");

  const third = log.locator('[data-observation="3"]');
  await expect(third.getByRole("cell", { name: "18자" })).toBeVisible();
  const compare = third.getByRole("button", { name: "저장본 비교" });
  const dialog = page.getByRole("dialog", { name: "기기 저장본 비교" });
  await compare.press("Enter");
  await expect(dialog).toContainText("비교 기준 · 기록 2");
  await expect(dialog).toContainText("선택 · 기록 3");
  await page.keyboard.press("Escape");
  await expect(compare).toBeFocused();

  // Separating save 3 closes its comparison and drops one change.
  await compare.press("Enter");
  rows[2].correction = "separated";
  await expect(dialog).toHaveCount(0);
  await expect(third.getByRole("table")).toHaveCount(0);
  await expect(overview).toContainText("확인된 변화 1회");

  // A later save counts in the overview but stays outside today's range.
  rows.push(docx(210, "15T03:00:00"));
  await expect(overview).toContainText("기기 저장 기록 210건");
  await expect(log.locator('[data-row="210"]')).toHaveCount(0);
  await overview.getByRole("button", { name: "기간 전체" }).click();
  await expect(log.locator('[data-row="210"]')).toHaveCount(1);
  await overview.getByRole("button", { name: "최근 7일" }).click();
  await overview.getByRole("button", { name: /2026-12-13/ }).click();
  await expect(log).toContainText("이 기간에 기록이 없습니다.");
  expect(exported).toEqual([]);
});

test("unchanged worksheet counts still show file edits and keep local cell changes apart", async ({
  page,
}, info) => {
  const rows = [
    docx(1, "14T08:00:00"),
    docx(2, "14T08:01:00", 0),
    docx(3, "14T08:02:00", 0),
  ];
  for (const row of rows) {
    row.relative = "등대/작업 일정.xlsx";
    row.record.analyzer!.id = "hhh.xlsx";
    row.record.observation.format = "xlsx";
    if (row.id === 1) continue;
    row.record.observation.changes = { worksheets_net_change: 0 };
    row.local_changes = { worksheets_changed: 1, cell_values_changed: 3 };
  }
  await page.setViewportSize({ width: 360, height: 800 });
  await page.emulateMedia({ colorScheme: "dark" });
  const { log, overview } = await open(page, rows);
  await expect(overview).toContainText("작업 파일 1개");
  await expect(overview).toContainText("파일 내용 변경 2건");
  await expect(overview).toContainText("분석으로 확인된 변화 2회");
  const details = overview.locator("summary");
  await details.click();
  await expect(overview.getByText(/저장 3건 · 파일 변경 2건/)).toBeVisible();
  await details.click();
  const bundle = log.getByRole("button", {
    name: /저장 2건 · 파일 내용 변경 2건/,
  });
  await expect(bundle).toContainText("워크시트 수 동일");
  await bundle.press("Enter");
  const third = log.locator('[data-observation="3"]');
  await expect(third).toContainText("셀 값 변경 3개");
  await third.getByRole("button", { name: "저장본 비교" }).press("Enter");
  await expect(page.getByRole("dialog")).toContainText(
    "기기 전용 · 변경된 시트 1개 · 셀 값 변경 3개",
  );
  await page.keyboard.press("Escape");
  expect(await noOverflow(log)).toBe(0);
  expect(await noOverflow(overview)).toBe(0);
  await page.screenshot({ path: info.outputPath("worksheets.png") });
});

test("map follows the selected save and disappears on revocation", async ({
  page,
}) => {
  const rows = [
    docx(1, "14T08:00:00"),
    docx(2, "14T08:01:00", 0),
    docx(3, "14T08:02:00", 0),
  ];
  for (const row of rows) {
    row.relative = "그림.psd";
    row.record.analyzer!.id = "hhh.psd";
    row.record.observation.format = "psd";
    if (row.id === 1) continue;
    row.record.observation.changes = { layers_net_change: 0 };
    row.local_changes = {
      composite_changed: true,
      tiles_total: 4,
      tiles_changed: 1,
    };
  }
  rows[2].detail_v2 = {
    source: "live",
    state: "compared",
    basis: 2,
    revision: 1,
    regions: true,
    facts: { tiles_total: 4, tiles_changed: 1, same_pixels: 1 },
  };
  await page.setViewportSize({ width: 320, height: 760 });
  const { log } = await open(page, rows);
  await log
    .getByRole("button", { name: /저장 2건 · 파일 내용 변경 2건/ })
    .press("Enter");
  const third = log.locator('[data-observation="3"]');
  const button = third.getByRole("button", { name: "저장본 비교" });
  const jump = third.getByRole("button", { name: /중간 저장 보기/ });
  await jump.press("Enter");
  const back = log.getByRole("button", { name: "원래 저장으로" });
  await expect(back).toBeFocused();
  await back.press("Enter");
  await expect(jump).toBeFocused();
  await button.press("Enter");
  const dialog = page.getByRole("dialog");
  const grid = dialog.getByRole("img", {
    name: "4구역 중 오른쪽 아래 1곳 변경",
  });
  await expect(grid).toBeVisible();
  expect(await noOverflow(dialog)).toBe(0);
  delete rows[2].detail_v2;
  await expect(grid).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(button).toBeFocused();
});

test("file relationships are explicit and reversible in the save dialog", async ({
  page,
}) => {
  const rows = [docx(1, "14T08:00:00"), docx(2, "14T08:02:00")];
  rows[1].relative = "작품.docx";
  await page.setViewportSize({ width: 320, height: 760 });
  const { log } = await open(page, rows);
  const edit = log.getByRole("button", { name: /이력 정정 .*기록 1$/ });
  await edit.press("Enter");
  const dialog = page.getByRole("dialog");
  await dialog.getByText("작품 연결", { exact: true }).press("Enter");
  await dialog.getByLabel("관계", { exact: true }).selectOption("export_of");
  await dialog.getByLabel("상대 파일", { exact: true }).selectOption("2");
  await dialog
    .getByRole("button", { name: "연결", exact: true })
    .press("Enter");
  const unlink = dialog.getByRole("button", { name: "작품 연결 해제" });
  await expect(unlink).toBeVisible();
  expect(await noOverflow(dialog)).toBe(0);
  await unlink.press("Enter");
  await expect(unlink).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(edit).toBeFocused();
});

test("date filters hide jumps outside the displayed saves", async ({
  page,
}) => {
  await page.clock.setFixedTime(new Date("2026-12-15T08:00:00Z"));
  const rows = [
    docx(1, "14T23:40:00"),
    docx(2, "14T23:42:00", 8),
    docx(3, "15T01:00:00", -8),
  ];
  rows[2].detail_v2 = {
    source: "live",
    state: "compared",
    basis: 2,
    revision: 0,
    facts: { same_body: 1 },
  };
  const { log, overview } = await open(page, rows);
  const jump = log.getByRole("button", { name: /중간 저장 보기/ });
  await expect(jump).toBeVisible();
  await overview.getByRole("button", { name: "오늘", exact: true }).click();
  await expect(jump).toHaveCount(0, { timeout: 1800 });
  await expect(log.getByRole("button", { name: "저장본 비교" })).toBeVisible();
});

for (const reason of ["removed", "unreadable", "revoked"]) {
  const bad = reason === "unreadable" ? 2 : undefined;
  test(
    "compare only a complete pair of retained thumbnails " + reason,
    async ({ page }) => {
      const rows = [
        docx(1, "14T08:00:00"),
        docx(2, "14T08:01:00", 0),
        docx(3, "14T08:02:00", 0),
      ];
      for (const row of rows) {
        row.relative = "책/표지.psd";
        row.record.analyzer!.id = "hhh.psd";
        row.record.observation.format = "psd";
        if (row.id > 1) {
          row.record.observation.changes = { layers_net_change: 0 };
          row.local_changes = {
            composite_changed: true,
            tiles_total: 4,
            tiles_changed: 1,
          };
        }
      }
      await page.setViewportSize({ width: 320, height: 760 });
      const pictures = { enabled: true, items: [2, 3], bad };
      const { log } = await open(page, rows, pictures);
      await log
        .getByRole("button", { name: /저장 2건 · 파일 내용 변경 2건/ })
        .press("Enter");
      const compare = log
        .locator('[data-observation="3"]')
        .getByRole("button", { name: "저장본 비교" });
      await expect(
        log.getByRole("button", { name: "장면 3 보기" }).first(),
      ).toBeVisible();
      await compare.press("Enter");
      const dialog = page.getByRole("dialog", { name: "기기 저장본 비교" });
      const before = dialog.getByRole("button", { name: "이전", exact: true });
      const after = dialog.getByRole("button", { name: "이후", exact: true });
      await expect(dialog).toContainText("4개 구역 중 1개 변경");
      if (!bad) {
        await expect(after).toHaveAttribute("aria-pressed", "true");
        await expect(dialog.getByRole("img", { name: "장면 3" })).toBeVisible();
        await before.press("Enter");
        await expect(before).toHaveAttribute("aria-pressed", "true");
        await expect(dialog.getByRole("img", { name: "장면 2" })).toBeVisible();
        await expect(dialog.getByRole("img", { name: "장면 3" })).toHaveCount(
          0,
        );
        expect(await noOverflow(dialog)).toBe(0);
        if (reason === "revoked") {
          // The host drops access while the number of saves is unchanged.
          pictures.enabled = false;
        } else {
          pictures.items = [3];
          rows.push(docx(4, "14T08:08:00"));
        }
      }
      await expect(before).toHaveCount(0);
      await expect(after).toHaveCount(0);
      await expect(dialog.locator("img")).toHaveCount(0);
      await expect(dialog).toContainText("4개 구역 중 1개 변경");
      await page.keyboard.press("Escape");
      await expect(compare).toBeFocused();
    },
  );
}

test("adjacent comparisons stay on verified edges and preserve the opening row", async ({
  page,
}) => {
  const rows = [
    docx(1, "14T08:00:00"),
    docx(2, "14T08:01:00", 10),
    docx(3, "14T08:02:00", 8),
  ];
  await page.setViewportSize({ width: 320, height: 760 });
  const { log } = await open(page, rows);
  await log
    .getByRole("button", { name: /저장 2건 · 파일 내용 변경 2건/ })
    .press("Enter");
  const trigger = log
    .locator('[data-observation="3"]')
    .getByRole("button", { name: "저장본 비교" });
  await trigger.press("Enter");
  const dlg = page.getByRole("dialog");
  const back = dlg.getByRole("button", { name: "이전 변경" });
  const next = dlg.getByRole("button", { name: "다음 변경" });
  await expect(next).toBeDisabled();
  await back.press("Enter");
  await expect(dlg).toContainText("비교 기준 · 기록 1");
  await expect(dlg).toContainText("선택 · 기록 2");
  await expect(next).toBeFocused();
  rows.push(docx(4, "14T08:03:00", 1));
  rows[2].detail_v2 = {
    source: "live",
    state: "compared",
    basis: 2,
    revision: 0,
    facts: {
      paragraph_moves: 1,
      edit_characters_added: 1,
      edit_characters_removed: 0,
    },
  };
  await expect(log.locator('[data-observation="3"]')).toContainText(
    "이동 제외 +1자 −0자",
  );
  await expect(dlg).toContainText("선택 · 기록 2");
  await expect(dlg).not.toContainText("이동 제외");
  await next.press("Enter");
  await expect(dlg).toContainText("이동 제외 +1자 −0자");
  await expect(next).toBeEnabled();
  expect(await noOverflow(dlg)).toBe(0);
  await back.press("Enter");
  await page.keyboard.press("Escape");
  await expect(trigger).toBeFocused();
});
