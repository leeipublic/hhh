import { AxeBuilder } from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

test("592 waiting files stay outside history and only the selected folder is paged", async ({
  page,
}, info) => {
  const modes: boolean[] = [];
  const files = Array.from(
    { length: 592 },
    (_, i) => (i < 4 ? "art/" : "artwork/") + i + ".tscn",
  );
  const rows = Array.from({ length: 60 }, (_, i) => ({
    id: i + 1,
    relative: "art/game.tscn",
    record: {
      observed_at: "2026-12-14T01:00:00Z",
      observation: {
        source: "local_snapshot",
        format: "tscn",
        state: "changed",
        changes: { nodes_net_change: i + 1 },
      },
    },
  }));
  await page.exposeFunction(
    "desktopCommand",
    (
      cmd: string,
      {
        path,
        after,
        countOnly,
      }: { path: string; after?: string; countOnly?: boolean } = { path: "" },
    ) => {
      if (cmd === "state")
        return {
          projects: [
            {
              id: "one",
              name: "Project",
              rows,
              tracking: true,
              pending: files.length,
            },
          ],
          apps: [],
          autostart: false,
        };
      if (cmd === "pending_page") {
        const selected = files.filter(
          (file) => !path || file === path || file.startsWith(path + "/"),
        );
        modes.push(!!countOnly);
        if (countOnly) return { total: selected.length, files: [], next: null };
        const start = after ? selected.indexOf(after) + 1 : 0;
        return {
          total: selected.length,
          files: selected.slice(start, start + 3),
          next: start + 3 < selected.length ? selected[start + 2] : null,
        };
      }
      throw new Error(cmd);
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "desktopCommand") },
    }),
  );
  await page.goto("/");
  const history = page.getByLabel("작업 이력", { exact: true });
  await expect(history.getByText("노드 +60개")).toBeInViewport();
  await expect(history).not.toContainText("분석 중");
  await expect(
    page.getByRole("button", { name: "분석 중 · 592건" }),
  ).toBeVisible();
  await expect(page.getByText("3.tscn", { exact: true })).toBeHidden();
  await page.screenshot({ path: info.outputPath("pending.png") });
  await page.getByRole("button", { name: "art", exact: true }).click();
  const status = page.getByRole("button", { name: "분석 중 · 4건" });
  await expect(status).toBeVisible();
  expect([...new Set(modes)]).toEqual([true]);
  await status.press("Enter");
  const details = page.getByRole("dialog");
  await expect(details.getByRole("listitem")).toHaveCount(3);
  await details.getByRole("button", { name: "다음" }).click();
  await expect(details.getByRole("listitem")).toHaveText(["art/3.tscn"]);
  await page.keyboard.press("Escape");
  await expect(status).toBeFocused();
  // Setting scrollTop is synchronous, but WorkLog only leaves follow mode
  // when its scroll handler runs. Deliver the new snapshot after that event.
  await history.evaluate(async (el) => {
    const scrolled = new Promise<void>((done) => {
      el.addEventListener("scroll", () => done(), { once: true });
    });
    el.scrollTop = 350;
    await scrolled;
  });
  await expect.poll(() => history.evaluate((el) => el.scrollTop)).toBe(350);
  const anchor = history.getByText("노드 +6개");
  const top = () => anchor.evaluate((el) => el.getBoundingClientRect().top);
  const before = await top();
  rows.unshift({ ...rows[0], id: 61 });
  await expect(page.getByText("새 기록 1건")).toBeVisible();
  expect(await top()).toBe(before);
  files.splice(0);
  await expect(status).toBeHidden();
  await expect(page.getByText("새 기록 1건")).toBeVisible();
});

test("closed queue requests no names, keeps keyboard focus as it drains and fits long paths", async ({
  page,
}, info) => {
  const files = Array.from(
    { length: 4 },
    (_, i) => "폴더" + i + "/" + "글".repeat(210) + ".docx",
  );
  const queries: string[] = [];
  await page.exposeFunction(
    "bridge",
    (cmd: string, args?: { after: string }) => {
      if (cmd === "state")
        return {
          projects: [
            {
              id: "p",
              name: "작업",
              rows: [],
              tracking: true,
              pending: files.length,
            },
          ],
          apps: [],
          autostart: false,
        };
      if (cmd !== "pending_page") throw Error(cmd);
      queries.push(args?.after ?? "");
      const start = args?.after ? files.indexOf(args.after) + 1 : 0;
      return {
        total: files.length,
        files: files.slice(start, start + 3),
        next: start + 3 < files.length ? files[start + 2] : null,
      };
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "bridge") },
    }),
  );
  await page.setViewportSize({ width: 320, height: 440 });
  await page.goto("/");
  const status = page.getByRole("button", { name: "분석 중 · 4건" });
  await expect(status).toBeVisible();
  expect(queries).toEqual([]);
  await expect(page.locator("dialog li")).toHaveCount(0);
  await status.press("Enter");
  const dialog = page.getByRole("dialog", { name: "분석 대기 목록" });
  await expect(dialog.getByRole("listitem")).toHaveCount(3);
  const next = dialog.getByRole("button", { name: "다음" });
  await expect(next).toBeInViewport();
  expect(await dialog.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(
    0,
  );
  await page.screenshot({ path: info.outputPath("narrow-pending.png") });
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa"])
    .analyze();
  expect(violations.map((v) => v.id)).toEqual([]);
  await next.press("Enter");
  await expect(dialog.getByRole("listitem")).toHaveText(files.slice(3));
  await expect(next).toBeFocused();
  await dialog.getByRole("button", { name: "처음" }).press("Enter");
  await expect(dialog.getByRole("listitem")).toHaveCount(3);
  files.pop();
  await expect(dialog.getByRole("button", { name: "다음" })).toHaveAttribute(
    "aria-disabled",
    "true",
  );
  await dialog.getByRole("list").focus();
  files.length = 0;
  await expect(dialog.getByRole("status")).toContainText(
    "대기 중인 파일이 없습니다",
  );
  await expect(dialog.getByRole("button", { name: "닫기" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("region", { name: "작업 이력" })).toBeFocused();
  await expect(page.locator("dialog li")).toHaveCount(0);
  files.push("다음.docx");
  await page.getByRole("button", { name: "분석 중 · 1건" }).focus();
  files.length = 0;
  await expect(page.getByRole("region", { name: "작업 이력" })).toBeFocused();
});

test("a failed page can be retried by keyboard without exposing stale or out-of-filter paths", async ({
  page,
}) => {
  const row = {
    id: 1,
    relative: "그림/첫 장.docx",
    record: {
      observed_at: "2026-12-14T01:00:00Z",
      observation: { source: "local_snapshot", state: "baseline" },
    },
  };
  let fail = true;
  await page.exposeFunction(
    "bridge",
    (cmd: string, args?: { path: string; countOnly?: boolean }) => {
      if (cmd === "state")
        return {
          projects: [
            { id: "p", name: "작업", rows: [row], tracking: true, pending: 3 },
          ],
          apps: [],
          autostart: false,
        };
      if (cmd !== "pending_page" || args?.path !== "그림") throw Error(cmd);
      if (args.countOnly && !fail) return { total: 3, files: [], next: null };
      return {
        total: 3,
        files: fail
          ? ["그림자/비밀.docx", "../다른 폴더.docx", "/home/private.docx"]
          : ["그림/가.docx", "그림/나.docx", "그림/다.docx"],
        next: null,
      };
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "bridge") },
    }),
  );
  await page.goto("/");
  await page.getByRole("button", { name: "그림", exact: true }).press("Enter");
  const retry = page.getByRole("button", { name: "대기 목록 다시 확인" });
  await expect(retry).toBeVisible();
  await expect(page.locator("body")).not.toContainText(
    /비밀|private|다른 폴더/,
  );
  fail = false;
  await retry.press("Enter");
  const status = page.getByRole("button", { name: "분석 중 · 3건" });
  await expect(status).toBeFocused();
  await status.press("Enter");
  await expect(page.getByRole("dialog").getByRole("listitem")).toHaveCount(3);
  fail = true;
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("alert")).toContainText("확인");
  await expect(dialog.getByRole("listitem")).toHaveCount(0);
  fail = false;
  await dialog
    .getByRole("button", { name: "대기 목록 다시 확인" })
    .press("Enter");
  await expect(dialog.getByRole("listitem")).toHaveCount(3);
  await expect(dialog.getByRole("button", { name: "닫기" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(status).toBeFocused();
});
test("reverse completions, duplicate rows and a corrected measurement keep the reader and focus", async ({
  page,
}) => {
  const make = (id: number, n = id) => ({
    id,
    relative: "한글/동명.docx",
    record: {
      observed_at: "2026-12-14T09:01:00Z",
      observation: {
        source: "local_snapshot",
        state: "changed",
        changes: { characters_added: n, characters_removed: 0 },
      },
    },
  });
  const rows = Array.from({ length: 60 }, (_, i) => i + 1)
    .filter((n) => n !== 10 && n !== 11)
    .map((id) => make(id));
  let pending = 3;
  await page.exposeFunction("bridge", (cmd: string) =>
    cmd === "state"
      ? {
          projects: [{ id: "p", name: "작업", rows, tracking: true, pending }],
          apps: [],
          autostart: false,
        }
      : { total: pending, files: [], next: null },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "bridge") },
    }),
  );
  await page.goto("/");
  const history = page.getByRole("region", { name: "작업 이력" });
  const focused = history
    .locator('[data-row="24"]')
    .getByRole("button", { name: "기록 내보내기" });
  await focused.focus();
  await expect(focused).toBeInViewport();
  const top = () => focused.evaluate((el) => el.getBoundingClientRect().top);
  const y = await top();
  rows.push(make(11));
  pending = 2;
  await expect(page.getByRole("button", { name: "새 기록 1건" })).toBeVisible();
  rows.push(make(10), make(11, 123));
  pending = 1;
  const fresh = page.getByRole("button", { name: "새 기록 2건" });
  await expect(fresh).toBeVisible();
  await expect(
    history.getByText("본문 123자 추가", { exact: true }),
  ).toHaveCount(1);
  await expect(history.locator('[data-row="11"]')).toHaveCount(1);
  await expect(focused).toBeFocused();
  expect(await top()).toBe(y);
  rows.splice(-1, 1, make(11, 124));
  pending = 0;
  await expect(
    history.getByText("본문 124자 추가", { exact: true }),
  ).toHaveCount(1);
  await expect(fresh).toBeVisible();
  await fresh.press("Enter");
  await expect(history).toBeFocused();
  await expect(history.locator('[data-row="60"]')).toBeInViewport();
});
