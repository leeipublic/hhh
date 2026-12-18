import { test, expect, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import type { Row } from "../apps/desktop/src/log.js";

// Direct references of a scene file are counted only while the inspection is
// current. Paths and other fields of the reply never reach the screen or an
// export. The bridge is synthetic.

const tscn = (id: number, relative: string, previous?: number): Row => ({
  id,
  relative,
  previous,
  epoch: 1,
  record: {
    analyzer: { id: "hhh.tscn", version: "1.0.0" },
    observed_at: "2026-12-14T09:01:00Z",
    observation: {
      state: previous ? "changed" : "baseline",
      source: "local_snapshot",
      format: "tscn",
      limits: [previous ? "local_comparison" : "baseline"],
      changes: previous ? { nodes_net_change: 1 } : undefined,
      metrics: previous ? undefined : { nodes: 1 },
    },
  },
});

async function open(page: Page) {
  const rows = [tscn(1, "무대.tscn"), tscn(2, "소품.tscn")];
  const host = { inspection: true, tracking: true, offline: false };
  const calls: { cmd: string; args: unknown }[] = [];
  let references: unknown;
  await page.exposeFunction(
    "referencesHost",
    async (cmd: string, args: unknown) => {
      if (cmd === "state") {
        if (host.offline) throw Error("unavailable");
        return {
          inspection: host.inspection,
          apps: [],
          autostart: false,
          projects: [
            {
              id: "p",
              name: "무대",
              tracking: host.tracking,
              pending: 0,
              error: null,
              rows,
            },
          ],
        };
      }
      calls.push({ cmd, args });
      if (cmd === "inspect_record")
        return {
          format: "tscn",
          bytes: 100,
          metrics: { nodes: 1 },
          limits: [],
          references: await references,
        };
      if (cmd !== "export_record") throw Error(cmd);
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "referencesHost") },
    }),
  );
  await page.goto("/");
  const log = page.getByRole("region", { name: "작업 이력" });
  const dialog = page.getByRole("dialog");
  const stage = log.locator('[data-observation="1"]');
  const inspect = stage.getByRole("button", { name: "현재 파일 분석" });
  await expect(inspect).toBeVisible();
  return {
    rows,
    calls,
    host,
    log,
    stage,
    inspect,
    dialog,
    refs: dialog.getByRole("region", { name: "직접 참조" }),
    // Answers the next inspection with this value and opens it.
    async inspectWith(value: unknown) {
      references = value;
      await inspect.press("Enter");
      await expect(dialog).toBeVisible();
    },
  };
}

test("references show zero, unknown and partial counts and are never exported", async ({
  page,
}, info) => {
  const { inspectWith, refs, dialog, calls, stage } = await open(page);
  expect(calls).toEqual([]);
  const malformed = [
    undefined,
    null,
    { resolved: 0, unresolved: null, partial: false },
    { resolved: -1, unresolved: 0, partial: true },
    { resolved: 1, unresolved: 0, partial: "true" },
  ];
  for (const value of malformed) {
    await inspectWith(value);
    await expect(dialog).toContainText("직접 참조를 확인하지 못했습니다");
    await expect(dialog).not.toContainText(/연결 확인|미해결/);
    await page.keyboard.press("Escape");
  }
  await inspectWith({ resolved: 0, unresolved: 0, partial: false });
  await expect(refs).toContainText("연결 확인 0개");
  await expect(refs).toContainText("미해결 0개");
  await expect(refs).not.toContainText("일부만");
  await page.keyboard.press("Escape");

  // A partial count in a narrow dark window, with fields the screen ignores.
  await page.setViewportSize({ width: 320, height: 660 });
  await page.emulateMedia({ colorScheme: "dark" });
  await inspectWith({
    resolved: 2,
    unresolved: 1,
    partial: true,
    paths: ["res://private.tscn"],
    secret: "internal",
  });
  await expect(refs).toContainText("일부만 집계했습니다");
  await expect(refs).toContainText("연결 확인 2개");
  await expect(refs).toContainText("미해결 1개");
  await expect(dialog).not.toContainText(/res:|private|internal|소품/);
  expect(await dialog.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(
    0,
  );
  await page.screenshot({ path: info.outputPath("references.png") });
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa"])
    .analyze();
  expect(violations).toEqual([]);
  await page.keyboard.press("Escape");

  // The export asks only for the row; references are not part of it.
  await stage.getByRole("button", { name: "기록 내보내기" }).press("Enter");
  const inspected = { cmd: "inspect_record", args: { id: "p", rowId: 1 } };
  await expect
    .poll(() => calls.at(-1))
    .toEqual({ cmd: "export_record", args: { id: "p", rowId: 1 } });
  expect(calls.slice(0, -1)).toEqual(
    Array(malformed.length + 2).fill(inspected),
  );
});

test("a changed child adds no work to the parent, and a lost inspection or connection hides references", async ({
  page,
}) => {
  const { host, rows, inspectWith, refs, log, dialog, inspect } =
    await open(page);
  const one = { resolved: 1, unresolved: 0, partial: false };
  await inspectWith(one);
  await expect(refs).toContainText("연결 확인 1개");

  // A new save of the referenced file makes the open count stale.
  rows.push(tscn(3, "소품.tscn", 2));
  await expect(dialog).toContainText("이력이 바뀌어");
  await expect(dialog).not.toContainText("연결 확인 1개");
  await page.keyboard.press("Escape");
  await expect(
    log.getByRole("button", { name: /이력 정정 · 무대\.tscn/ }),
  ).toHaveCount(1);
  await expect(
    log.getByRole("button", { name: /이력 정정 · 소품\.tscn/ }),
  ).toHaveCount(2);
  await expect(log).toContainText("변경 확인 1개 · 변화 1회");
  await expect(log).not.toContainText(/직접 참조|미해결/);

  // Turning inspection off closes the dialog and its button.
  await inspectWith(one);
  await expect(refs).toContainText("연결 확인 1개");
  host.inspection = false;
  await expect(dialog).toHaveCount(0);
  await expect(inspect).toHaveCount(0);
  host.inspection = true;
  await expect(inspect).toBeVisible();

  // A reply that arrives after the host went away is dropped.
  let reply!: (value: unknown) => void;
  await inspectWith(new Promise((resolve) => (reply = resolve)));
  host.offline = true;
  await expect(dialog).toHaveCount(0);
  await expect(inspect).toHaveCount(0);
  reply(one);
  host.offline = false;
  await expect(inspect).toBeVisible();
  await expect(dialog).toHaveCount(0);
  await expect(log).not.toContainText("연결 확인");
});
