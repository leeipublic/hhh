import { expect, test, type Page } from "@playwright/test";
import type { Row } from "../apps/desktop/src/log.js";

// Linked saves of one file are grouped in the work history. A group opens by
// keyboard, keeps its state across folder filters, and exports exactly the
// save asked for. Long histories load earlier groups only when asked, and a
// new save does not move what is on screen. Synthetic bridge only.

function docx(id: number, at: string, added?: number, epoch = 1): Row {
  const first = added === undefined;
  return {
    id,
    previous: first ? null : id - 1,
    epoch,
    relative: "원고/첫 장.docx",
    record: {
      analyzer: { id: "hhh.docx", version: "1.0.0" },
      observed_at: at,
      observation: {
        format: "docx",
        source: "local_snapshot",
        state: first ? "baseline" : "changed",
        limits: [first ? "baseline" : "local_comparison"],
        changes: first
          ? undefined
          : { characters_added: added, characters_removed: 0 },
      },
    },
  };
}

async function open(page: Page, name: string, rows: Row[]) {
  const exported: unknown[] = [];
  await page.exposeFunction("groupedHost", (cmd: string, args: unknown) => {
    if (cmd === "export_record") return void exported.push(args);
    if (cmd !== "state") throw Error(cmd);
    return {
      projects: [
        { id: "local", name, tracking: true, pending: 0, error: null, rows },
      ],
      apps: [],
      autostart: false,
    };
  });
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "groupedHost") },
    }),
  );
  await page.goto("/");
  return { exported, history: page.getByRole("region", { name: "작업 이력" }) };
}

test("a linked group opens by keyboard, follows filters and exports one save", async ({
  page,
}, info) => {
  const at = (minute: number) => `2026-12-14T09:4${minute}:00+07:00`;
  const rows = [
    docx(1, at(0)),
    docx(2, at(1), 8),
    docx(3, at(2), 10),
    docx(4, at(3), 5),
  ];
  const { exported, history } = await open(page, "초고", rows);
  const group = history.getByRole("button", { name: /저장 3건/ });
  const exports = history.getByRole("button", { name: "기록 내보내기" });
  await expect(group).toHaveAttribute("aria-expanded", "false");
  await expect(history).toContainText("변경 확인 1개");
  await expect(history).toContainText(
    "본문 23자 추가 · 0자 삭제 · 순증감 +23자",
  );
  // Closed, only the first save is listed; open, all four are.
  await expect(exports).toHaveCount(1);
  await group.press("Enter");
  await expect(exports).toHaveCount(4);
  await page.screenshot({ path: info.outputPath("expanded.png") });
  await page.getByRole("button", { name: "원고", exact: true }).click();
  await expect(group).toHaveAttribute("aria-expanded", "false");
  await page.getByRole("button", { name: "초고", exact: true }).click();
  await expect(group).toHaveAttribute("aria-expanded", "true");
  await exports.nth(2).press("Enter");
  await expect.poll(() => exported).toEqual([{ id: "local", rowId: 3 }]);
  await page.setViewportSize({ width: 320, height: 680 });
  await page.emulateMedia({ colorScheme: "dark" });
  await page.screenshot({ path: info.outputPath("narrow.png") });
  expect(await history.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(
    0,
  );
});

test("earlier groups load on demand and a new save is counted by its row", async ({
  page,
}) => {
  // 203 separate baselines, then two linked saves.
  const rows: Row[] = [];
  for (let id = 1; id <= 205; id++) {
    const row = docx(id, "2026-12-14T09:00:00Z", id > 203 ? 1 : undefined, 2);
    row.relative = "file.docx";
    rows.push(row);
  }
  const { history } = await open(page, "합성", rows);
  const more = history.getByRole("button", { name: "이전 기록 더 보기" });
  const listed = history.locator("[data-row]");
  await expect(more).toBeVisible();
  await expect(listed).toHaveCount(200);
  await more.press("Enter");
  await expect(listed).toHaveCount(204);
  const anchor = history.locator('[data-row="5"]');
  // Centre it, since font metrics move the fifth row between platforms.
  await anchor.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await expect(anchor).toBeInViewport();
  const top = () => anchor.evaluate((el) => el.getBoundingClientRect().top);
  const before = await top();
  rows.push({ ...rows.at(-1)!, id: 206, previous: 205 });
  const arrived = page.getByRole("button", { name: /새 기록 1건/ });
  await expect(arrived).toBeVisible();
  expect(await top()).toBe(before);
  await arrived.press("Enter");
  await expect(
    history.getByRole("button", { name: /저장 3건/ }),
  ).toBeInViewport();
});
