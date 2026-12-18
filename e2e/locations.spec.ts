import { expect, test, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import type { Row } from "../apps/desktop/src/log.js";

// The file tree keeps every observed location. A file that moved away and
// back keeps the name it had in between, two files are never merged because
// their paths look alike, and large trees are paged. The bridge only answers
// "state"; any other command is recorded as a failure.

const docx = (id: number, relative: string, extra: Partial<Row> = {}): Row => ({
  id,
  relative,
  epoch: 1,
  previous: null,
  record: {
    observed_at: "2026-12-14T08:00:00Z",
    analyzer: { id: "hhh.docx", version: "1.0.0" },
    observation: {
      source: "local_snapshot",
      format: "docx",
      state: "baseline",
      limits: ["baseline"],
    },
  },
  ...extra,
});

async function open(page: Page, rows: Row[]) {
  const unexpected: unknown[] = [];
  const project = (id: string, name: string, list: Row[]) => ({
    id,
    name,
    rows: list,
    tracking: true,
    pending: 0,
    error: null,
  });
  await page.exposeFunction("locationsHost", (cmd: string, args: unknown) => {
    if (cmd !== "state") {
      unexpected.push([cmd, args]);
      throw Error(cmd);
    }
    return {
      projects: [
        project("a", "첫 작업", rows),
        project("b", "다른 작업", [docx(1, "다른 문서.docx")]),
      ],
      apps: [],
      autostart: false,
    };
  });
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "locationsHost") },
    }),
  );
  await page.goto("/");
  const history = page.getByRole("region", { name: "작업 이력" });
  await expect(history).toBeVisible();
  return {
    history,
    nav: page.getByRole("navigation", { name: "프로젝트" }),
    rowsShown: history.locator("[data-row]"),
    row: (id: number) => history.locator(`[data-row="${id}"]`),
    unexpected,
  };
}

const exactly = (name: string) => ({ name, exact: true });

test("a stop on the way keeps its own name after the file moves back", async ({
  page,
}) => {
  const rows = [
    docx(1, "원본/가.docx", {
      // Duplicates, a parent escape and an absolute path are ignored.
      priorRelatives: [
        "도중/나.docx",
        "도중/나.docx",
        "../유출.docx",
        "/절대.docx",
        "원본/가.docx",
      ],
    }),
    docx(2, "도중/나.docx"),
    docx(3, "원본/가.docx", { previous: 1 }),
    docx(4, "원본/가.docx"),
  ];
  const { nav, history, rowsShown, row, unexpected } = await open(page, rows);
  const earlier = nav.getByRole("group", { name: "이전 위치" });
  await expect(earlier).not.toContainText(/가.docx|유출|절대/);
  await earlier.getByRole("button", exactly("나.docx")).press("Enter");
  await expect(rowsShown).toHaveCount(1);
  await expect(history).toContainText("나.docx");
  await expect(history).toContainText("현재 위치 · 원본/가.docx");

  const correct = history.getByRole("button", { name: /이력 정정/ });
  const dialog = page.getByRole("dialog");
  await correct.press("Enter");
  await expect(dialog).toContainText("도중/나.docx");
  await dialog
    .getByRole("button", { name: "연결된 파일 이력 보기" })
    .press("Enter");
  await expect(rowsShown).toHaveCount(2);
  await expect(row(3)).toBeVisible();
  await expect(row(4)).toHaveCount(0);
  await page
    .getByRole("button", { name: "위치별 기록으로 돌아가기" })
    .press("Enter");
  await expect(rowsShown).toHaveCount(1);

  // Jump to the current location from the correction dialog and back.
  await correct.press("Enter");
  await dialog
    .getByRole("button", { name: "현재 위치 · 원본/가.docx" })
    .press("Enter");
  await expect(history).toBeFocused();
  await expect(rowsShown).toHaveCount(3);
  await row(1)
    .getByRole("button", { name: /이력 정정/ })
    .press("Enter");
  await dialog
    .getByRole("button", { name: "이전 위치 · 도중/나.docx" })
    .press("Enter");
  await expect(rowsShown).toHaveCount(1);

  // The other 나.docx is a separate current file; postponing returns focus.
  await nav
    .getByRole("group", { name: "현재 위치" })
    .getByRole("button", exactly("나.docx"))
    .press("Enter");
  await correct.press("Enter");
  await dialog.getByRole("button", { name: "지금은 보류" }).press("Enter");
  await expect(dialog).toHaveCount(0);
  await expect(correct).toBeFocused();
  expect(unexpected).toEqual([]);
});

test("paged locations keep the selection across projects and a folder move", async ({
  page,
}) => {
  const rows = Array.from({ length: 230 }, (_, i) =>
    docx(i + 1, `작업/${String(i).padStart(3, "0")}.docx`),
  );
  const { history, nav, rowsShown, row, unexpected } = await open(page, rows);
  await expect(nav.getByRole("listitem")).toHaveCount(64);
  const more = nav.getByRole("button", { name: "다음 위치" });
  await more.press("Enter");
  await expect(more).toBeFocused();
  const picked = nav.getByRole("button", exactly("100.docx"));
  await picked.press("Enter");
  await expect(row(101)).toBeVisible();
  await nav.getByRole("button", exactly("다른 작업")).press("Enter");
  await expect(history).toContainText("다른 문서.docx");
  await nav.getByRole("button", exactly("첫 작업")).press("Enter");
  await expect(picked).toHaveAttribute("aria-current", "true");

  // The folder moves and a new file takes the old name.
  for (const r of rows)
    r.currentRelative = r.relative.replace("작업/", "완료/");
  rows.push(docx(231, "작업/100.docx"));
  await expect(
    page.getByRole("heading", { name: "이전 위치 · 100.docx" }),
  ).toBeVisible();
  await expect(rowsShown).toHaveCount(1);
  await expect(row(101)).toBeVisible();
  await expect(history).toContainText("완료/100.docx");
  await expect(
    nav.getByRole("group", { name: "이전 위치" }).getByRole("listitem"),
  ).toHaveCount(64);
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa"])
    .analyze();
  expect(violations.map((v) => v.id)).toEqual([]);
  expect(unexpected).toEqual([]);
});

test("files with the same name stay apart and a folder shows what was seen there", async ({
  page,
}) => {
  const rows = Array.from({ length: 10 }, (_, i) =>
    docx(i + 1, `폴더${i}/원고.docx`),
  );
  const long = "테스트-자료-아주-긴-하위-폴더-이름-한눈에-구별/원고.docx";
  rows.push(docx(12, long));
  rows[0].currentRelative = "새폴더/원고.docx";
  rows.push(docx(11, "새폴더/원고.docx", { previous: 1 }));
  const { nav, rowsShown, row } = await open(page, rows);
  const current = nav.getByRole("group", { name: "현재 위치" });
  const longEntry = current.getByRole("button", exactly(long));
  await expect(longEntry.getByText("원고.docx", { exact: true })).toBeVisible();
  await expect(longEntry).toHaveAttribute("title", long);
  await current.getByRole("button", exactly("폴더5/원고.docx")).press("Enter");
  await expect(row(6)).toBeVisible();
  // The folder lists only the save observed in it; the file lists both.
  await current.getByRole("button", exactly("새폴더")).press("Enter");
  await expect(rowsShown).toHaveCount(1);
  await expect(row(11)).toBeVisible();
  await current.getByRole("button", exactly("새폴더/원고.docx")).press("Enter");
  await expect(rowsShown).toHaveCount(2);
});

test("one file leaving a folder keeps the rest, and a stop on the way adds no work", async ({
  page,
}) => {
  const rows = [
    docx(1, "작업/가.docx"),
    docx(2, "작업/가.docx", { previous: 1 }),
    docx(3, "작업/나.docx"),
  ];
  Object.assign(rows[1].record.observation, {
    state: "changed",
    limits: ["local_comparison"],
    changes: { characters_added: 14, characters_removed: 0 },
  });
  const { nav, history, rowsShown, row } = await open(page, rows);
  const folder = (name: string) =>
    nav.getByRole("button", exactly(name)).press("Enter");
  await folder("작업");
  await expect(history).toContainText("14자 추가");
  for (const moved of rows.slice(0, 2)) {
    moved.currentRelative = "최종/가.docx";
    moved.priorRelatives = ["보관/다.docx"];
  }
  await expect(rowsShown).toHaveCount(1);
  await expect(row(3)).toBeVisible();
  await folder("보관");
  await expect(history).toContainText("위치 이동");
  await expect(history).not.toContainText(/14자|변경 확인/);
  await folder("최종");
  await expect(rowsShown).toHaveCount(0);
  await page.getByRole("button", { name: "이동 전 기록 포함" }).press("Enter");
  await expect(history).toContainText("14자 추가");
  await expect(history).toBeFocused();
});

test("searching a large tree narrows it without matching normalized text or showing other paths", async ({
  page,
}, info) => {
  const rows = Array.from({ length: 190 }, (_, i) =>
    docx(i + 1, `폴더/${i}.docx`),
  );
  rows.push(
    docx(191, "자료/가.docx"),
    // The same letters in decomposed form are a different path.
    docx(192, "참고/가.docx".normalize("NFD")),
  );
  const { nav, rowsShown, row } = await open(page, rows);
  await page.setViewportSize({ width: 320, height: 600 });
  const drawer = page.getByRole("button", exactly("파일 목록"));
  await drawer.press("Enter");
  const search = nav.getByRole("searchbox", { name: "현재 위치 검색" });
  await search.fill("가.docx");
  await expect(nav.getByRole("listitem")).toHaveCount(2);
  await nav.getByRole("button", exactly("자료/가.docx")).press("Enter");
  await expect(drawer).toBeFocused();
  await expect(row(191)).toBeVisible();
  await expect(rowsShown).toHaveCount(1);
  await drawer.press("Enter");
  await page.screenshot({ path: info.outputPath("tree-search.png") });
  // Escape first clears the search, then closes the drawer.
  await search.press("Escape");
  await expect(search).toHaveValue("");
  await expect(nav.getByRole("listitem")).toHaveCount(64);
  await expect(nav.locator('[aria-current="true"]')).toHaveAttribute(
    "title",
    "자료/가.docx",
  );
  await search.press("Escape");
  await expect(drawer).toBeFocused();
});
