import { AxeBuilder } from "@axe-core/playwright";
import { test, expect } from "@playwright/test";
import type { Row } from "../apps/desktop/src/log.js";

for (const [width, mode] of [
  [1024, "light"],
  [320, "dark"],
] as const)
  test(
    "history_08 · import, stop, resume, resolve evidence and separate at " +
      width,
    async ({ page }, info) => {
      await page.setViewportSize({ width, height: 730 });
      await page.emulateMedia({ colorScheme: mode });
      const id = "ab".repeat(32);
      const project = {
        id,
        name: "종이 정류장",
        tracking: false,
        pending: 0,
        error: null,
        rows: [] as Row[],
      };
      let selected = false;
      const operations: string[] = [];
      let starts = 0,
        finish = false;
      const earlier: Row = {
        id: 1,
        relative: "초고.docx",
        record: {
          analyzed_at: "2026-12-14T09:51:02Z",
          observation: {
            source: "historical_import",
            format: "docx",
            revision_marks: { insertions: 3, deletions: 1 },
            state: "standalone",
            metrics: { characters: 22 },
          },
        },
        evidence: { file_day: null, embedded_day: null, conflict: false },
      };
      const later: Row = {
        ...structuredClone(earlier),
        id: 2,
        relative: "둘째 원고.docx",
        evidence: {
          embedded_day: "2022-09-19",
          file_day: "2023-11-20",
          conflict: true,
        },
      };
      const report = {
        total: 0,
        processed: 0,
        new_versions: 0,
        duplicates: 0,
        undated: 0,
        conflicts: 0,
        failed: 0,
        reasons: {},
      };
      let running = false;
      const excluded: string[][] = [];
      await page.exposeFunction(
        "command",
        (
          cmd: string,
          args: {
            input: {
              project: string;
              kind: string;
              earlier?: number;
              later?: number;
              day?: string;
              exclusions: string[];
            };
          },
        ) => {
          if (cmd === "state")
            return {
              projects: selected ? [project] : [],
              apps: [],
              autostart: false,
            };
          if (cmd === "choose_folder") {
            selected = true;
            return id;
          }
          if (cmd !== "import_history" || args.input.project !== id)
            throw new Error("unexpected IPC");
          const input = args.input;
          operations.push(input.kind);
          switch (input.kind) {
            case "start":
              excluded.push(input.exclusions);
              starts++;
              running = true;
              Object.assign(report, {
                total: 4,
                processed: starts === 2 ? 4 : 1,
                rechecking: starts === 2 ? 4 : 0,
              });
              break;
            case "stop":
              running = false;
              break;
            case "status":
              if (running && starts === 3 && finish) {
                running = false;
                Object.assign(report, {
                  processed: 4,
                  rechecking: 0,
                  new_versions: 2,
                  duplicates: 1,
                  failed: 1,
                  undated: 2,
                  conflicts: 1,
                  reasons: { damaged: 1 },
                });
                project.rows = [earlier, later];
              }
              break;
            case "date":
              if (input.later === 2) {
                later.record.observation.date = input.day ?? undefined;
                later.record.observation.date_source = input.day
                  ? "creator_assigned"
                  : undefined;
              }
              break;
            case "link":
              if (input.earlier === 1 && input.later === 2) {
                later.earlier = 1;
                later.record.observation.changes = {
                  characters_added: 5,
                  characters_removed: 0,
                };
              }
              break;
            case "separate":
              if (input.later === 2) {
                delete later.earlier;
                delete later.record.observation.changes;
              }
              break;
          }
          return { running, report };
        },
      );
      await page.addInitScript(() => {
        Object.assign(window, {
          __TAURI_INTERNALS__: { invoke: Reflect.get(window, "command") },
        });
      });
      await page.goto("/");
      const button = (name: string) =>
        page.getByRole("button", { name, exact: true });
      const open = button("과거 작업 가져오기");
      await expect(open).toBeVisible({ timeout: 3000 });
      await open.press("Enter");
      const dialog = page.getByRole("dialog");
      await expect(dialog).toBeVisible();
      await expect(button("파일 하나 선택")).toBeVisible();
      await dialog.getByText("제외 경로 추가", { exact: true }).click();
      await dialog.getByRole("textbox").fill("개인");
      await button("폴더 전체 가져오기").click();
      await button("제외하고 가져오기").click();
      await expect(dialog).toContainText("1 / 4");
      await button("중지").click();
      await expect(button("폴더 이어서 가져오기")).toBeVisible();
      await page.keyboard.press("Escape");
      if (width < 680) await button("파일 목록").click();
      await open.click();
      await button("폴더 이어서 가져오기").click();
      await expect(dialog).toContainText("재확인 남음 4건");
      await expect(dialog.getByRole("progressbar")).toHaveAttribute(
        "value",
        "0",
      );
      await button("중지").click();
      await expect(button("폴더 이어서 가져오기")).toBeVisible();
      await button("폴더 이어서 가져오기").click();
      finish = true;
      await expect(dialog).toContainText("등록 2건");
      await expect(dialog).toContainText("중복 1건");
      await expect(dialog).toContainText("실패 1건");
      expect(excluded[0]).toEqual(["개인"]);
      await page.screenshot({ path: info.outputPath("report.png") });
      await button("작업 기록 보기").click();
      const log = page.getByRole("region", { name: "작업 이력" });
      await expect(log).toContainText("날짜 미상");
      await expect(log).not.toContainText("2026");
      await expect(log).not.toContainText("저장본 변경");
      const edit = button("과거 기록 편집 · 둘째 원고.docx");
      await edit.press("Enter");
      await expect(dialog).toContainText("2026-12-14");
      await expect(dialog).toContainText("2023-11-20");
      await expect(dialog).toContainText(
        "문서에 남은 변경 표시 · 삽입 3건 · 삭제 1건",
        { timeout: 1200 },
      );
      await expect(dialog).toContainText("2022-09-19");
      await page.screenshot({ path: info.outputPath("edit.png") });
      expect(
        await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth),
      ).toBe(true);
      const { violations } = await new AxeBuilder({ page })
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
        .analyze();
      expect(
        violations.map((v) => ({
          id: v.id,
          details: v.nodes.map((n) => [n.target, n.failureSummary]),
        })),
      ).toEqual([]);
      await dialog.getByText("문서 수정일 2022-09-19").click();
      await button("작업일 저장").click();
      await expect(log).toContainText("2022. 09. 19");
      await edit.click();
      await dialog.getByLabel("이전 버전").selectOption("1");
      await button("이전 버전 연결").click();
      await expect(log).toContainText("본문 5자 추가");
      await edit.click();
      await button("연결 해제").click();
      await expect(log).not.toContainText("본문 5자 추가");
      await expect(button("작업 기록 시작")).toBeVisible();
      if (width < 680) await button("파일 목록").click();
      project.tracking = true;
      if (width < 680) await button("파일 목록 닫기").click();
      await expect(button("작업 기록 일시 정지")).toBeVisible();
      if (width < 680) await button("파일 목록").click();
      await open.click();
      await expect(button("폴더 다시 가져오기")).toHaveCount(0);
      await expect(button("파일 하나 선택")).toHaveCount(0);
      await expect(dialog).toContainText("실시간 기록을 잠시 멈추세요");
      await expect(dialog.getByText("제외 경로 추가")).toHaveCount(0);
      await page.keyboard.press("Escape");
      await expect(dialog).not.toBeVisible();
      expect(operations.filter((k) => k !== "status")).toEqual([
        "start",
        "stop",
        "start",
        "stop",
        "start",
        "date",
        "link",
        "separate",
      ]);
    },
  );

test("history_08 · an evidence date after the analysis date cannot be chosen", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1024, height: 730 });
  const id = "cd".repeat(32);
  const observation = () => ({
    source: "historical_import",
    format: "docx",
    state: "standalone",
    metrics: { characters: 9 },
  });
  // 20:00 at UTC-8 is already 2026-12-15 in UTC, the zone of file_day.
  const analyzed_at = "2026-12-14T20:00:00-08:00";
  const late: Row = {
    id: 1,
    relative: "늦은 원고.docx",
    record: { analyzed_at, observation: observation() },
    evidence: {
      embedded_day: "2026-12-14",
      embedded_stamp: "2026-12-14T19:58:00-08:00",
      file_day: "2026-12-15",
      file_stamp: "2026-12-15T03:59:00Z",
      conflict: true,
    },
  };
  // The editor kept its own UTC+9 offset, so its day is after the analysis
  // date too.
  const ahead: Row = {
    id: 2,
    relative: "앞선 원고.docx",
    record: { analyzed_at, observation: observation() },
    evidence: {
      embedded_day: "2026-12-15",
      embedded_stamp: "2026-12-15T09:00:00+09:00",
      file_day: "2026-12-14",
      file_stamp: "2026-12-14T23:59:00Z",
      conflict: true,
    },
  };
  const rows = [late, ahead];
  const project = {
    id,
    name: "늦은 정류장",
    tracking: false,
    pending: 0,
    error: null,
    rows,
  };
  const report = {
    total: 2,
    processed: 2,
    new_versions: 2,
    duplicates: 0,
    undated: 2,
    conflicts: 2,
    failed: 0,
    reasons: {},
  };
  const dates: [number, string | null, string | undefined][] = [];
  await page.exposeFunction(
    "command",
    (
      cmd: string,
      args: {
        input: {
          project: string;
          kind: string;
          later?: number;
          day?: string | null;
          day_source?: string;
        };
      },
    ) => {
      if (cmd === "state")
        return { projects: [project], apps: [], autostart: false };
      if (cmd !== "import_history" || args.input.project !== id)
        throw new Error("unexpected IPC");
      if (args.input.kind === "date") {
        const { later, day = null, day_source } = args.input;
        dates.push([later!, day, day_source]);
        const row = rows.find((row) => row.id === later);
        if (row) row.record.observation.date = day ?? undefined;
      }
      return { running: false, report };
    },
  );
  await page.addInitScript(() => {
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "command") },
    });
  });
  await page.goto("/");
  const reason = "기기 분석일보다 늦어 작업일로 쓸 수 없음";
  for (const [name, blocked, allowed] of [
    ["늦은 원고.docx", /^파일 수정일 2026-12-15/, /^문서 수정일 2026-12-14/],
    ["앞선 원고.docx", /^문서 수정일 2026-12-15/, /^파일 수정일 2026-12-14/],
  ] as const) {
    await page
      .getByRole("button", { name: "과거 기록 편집 · " + name, exact: true })
      .click();
    const dialog = page.getByRole("dialog");
    const unusable = dialog.getByRole("button", { name: blocked });
    const usable = dialog.getByRole("button", { name: allowed });
    await expect(unusable).toBeDisabled();
    await expect(unusable).toContainText(reason);
    await expect(usable).toBeEnabled();
    await expect(usable).not.toContainText(reason);
    await usable.click();
    await dialog
      .getByRole("button", { name: "작업일 저장", exact: true })
      .click();
    await expect(dialog).not.toBeVisible();
  }
  expect(dates).toEqual([
    [1, "2026-12-14", "embedded"],
    [2, "2026-12-14", "file"],
  ]);
});
