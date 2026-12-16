import { test, expect } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
test("explicit local inspection ignores stale results and never exports metrics", async ({
  page,
}, info) => {
  const rows = ["초고", "수정"].map((name, i) => ({
    id: i + 1,
    relative: name + ".docx",
    record: {
      observed_at: "2026-12-14T05:00:00Z",
      observation: {
        format: "docx",
        state: "baseline",
        source: "local_snapshot",
      },
    },
  }));
  let tracking = true,
    inspection = false;
  let finish!: () => void;
  const blocked = new Promise<void>((resolve) => {
    finish = resolve;
  });
  const calls: unknown[] = [];
  await page.exposeFunction(
    "bridge",
    async (cmd: string, args: { id: string; rowId: number }) => {
      if (cmd === "state")
        return {
          sharing: true,
          inspection,
          projects: [
            { id: "p", name: "합성", rows, tracking, pending: 0, error: null },
          ],
          apps: [],
          autostart: false,
        };
      calls.push({ cmd, args });
      if (cmd === "inspect_record") {
        if (calls.length === 3) throw "stale";
        if (args.rowId === 1) await blocked;
        return {
          format: "docx",
          bytes: 8192,
          metrics: {
            characters: args.rowId === 1 ? 999 : 0,
            paragraphs: 4,
            internal: "secret",
          },
          limits: ["paragraph_alignment_unavailable", "secret"],
          path: "private",
        };
      }
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "bridge") },
    }),
  );
  await page.setViewportSize({ width: 320, height: 680 });
  await page.goto("/");
  const inspect = page.getByRole("button", {
    name: "현재 파일 분석",
    exact: true,
  });
  await expect(page.getByRole("region", { name: "작업 이력" })).toBeVisible();
  await expect(inspect).toHaveCount(0);
  inspection = true;
  await expect(inspect).toHaveCount(2);
  expect(calls).toEqual([]);
  await inspect.first().press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("분석 중");
  await page.keyboard.press("Escape");
  await expect(inspect.first()).toBeFocused();
  await inspect.last().press("Enter");
  await expect(dialog).toContainText("본문 0자");
  finish();
  await expect(dialog).toContainText("문단 4개");
  await expect(dialog).not.toContainText(/999|secret|private/);
  await expect(dialog).toContainText("기기에서만");
  await page.screenshot({ path: info.outputPath("inspect.png") });
  expect(
    (
      await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa"]).analyze()
    ).violations.map((v) => v.id),
  ).toEqual([]);
  await expect(dialog).not.toContainText("999");
  await dialog.getByRole("button", { name: "닫기" }).click();
  await inspect.last().press("Enter");
  await expect(dialog.getByRole("alert")).toContainText("최신 기록");
  tracking = false;
  await expect(dialog).toBeHidden();
  await expect(inspect).toHaveCount(0);
  expect(calls).toEqual(
    [1, 2, 2].map((rowId) => ({
      cmd: "inspect_record",
      args: { id: "p", rowId },
    })),
  );
});
test("experimental block counts keep the unconfirmed-format warning", async ({
  page,
}) => {
  const row = {
    id: 1,
    relative: "scene.blend",
    record: {
      observed_at: "2026-12-14T05:00:00Z",
      observation: {
        format: "blend",
        state: "baseline",
        source: "local_snapshot",
        limits: ["format_unconfirmed"],
      },
    },
  };
  await page.exposeFunction("bridge", (cmd: string) => {
    if (cmd === "state")
      return {
        inspection: true,
        projects: [
          {
            id: "p",
            name: "합성",
            rows: [row],
            tracking: true,
            pending: 0,
            error: null,
          },
        ],
        apps: [],
        autostart: false,
      };
    if (cmd === "inspect_record")
      return {
        format: "blend",
        bytes: 900,
        metrics: { object_blocks: 3, mesh_blocks: 0 },
        limits: ["format_unconfirmed"],
      };
    throw Error(cmd);
  });
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "bridge") },
    }),
  );
  await page.goto("/");
  await page.getByRole("button", { name: "현재 파일 분석" }).press("Enter");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("오브젝트 블록 3개");
  await expect(dialog).toContainText("메시 블록 0개");
  await expect(dialog).toContainText("형식을 확인할 수 없습니다");
});
