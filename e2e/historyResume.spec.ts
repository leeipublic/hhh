import { expect, test, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import type { Row } from "../apps/desktop/src/log.js";

// Importing past work: a stopped folder import waits for the person to resume
// it, and every edit of an imported save (work date, earlier version, a
// version in between) carries the revision it was made on, so a stale screen
// cannot overwrite a newer choice. Suggestions of an earlier version are an
// opt-in experiment and never link anything by themselves.
// The bridge below is synthetic and keeps only what these cases need.

const imported = (id: number, relative: string): Row => ({
  id,
  relative,
  history_revision: 0,
  can_undo: false,
  record: {
    analyzed_at: "2026-12-14T23:08:30Z",
    observation: {
      source: "historical_import",
      format: "docx",
      state: "standalone",
      metrics: { characters: 18 + id },
    },
  },
  evidence: { embedded_day: null, file_day: null, conflict: false },
});

type Edit = {
  kind: string;
  project: string;
  later?: number;
  earlier?: number;
  day?: string | null;
  day_source?: "file" | "embedded";
  revision?: number;
  middle_revision?: number;
};

// Applies one history edit the way the host does: reject a stale revision,
// keep an undo stack per save, and bump the revision.
function applyEdit(rows: Row[], undo: Map<number, Row[]>, edit: Edit) {
  const row = rows.find((r) => r.id === edit.later);
  if (!row || row.history_revision !== edit.revision) throw Error("stale");
  const stack = undo.get(row.id) ?? [];
  undo.set(row.id, stack);
  const revision = row.history_revision ?? 0;
  if (edit.kind === "undo_history") {
    Object.assign(row, { earlier: null }, stack.pop());
  } else {
    stack.push(structuredClone(row));
    const observation = row.record.observation;
    switch (edit.kind) {
      case "date":
        observation.date = edit.day ?? undefined;
        observation.date_source = edit.day ? "creator_assigned" : undefined;
        row.evidence!.assigned_source = edit.day
          ? (edit.day_source ?? "manual")
          : undefined;
        break;
      case "insert": {
        const middle = rows.find((r) => r.id === edit.earlier);
        if (!middle || middle.history_revision !== edit.middle_revision)
          throw Error("stale");
        middle.earlier = row.earlier;
        middle.history_revision = (middle.history_revision ?? 0) + 1;
        row.earlier = middle.id;
        row.paired_undo = true;
        break;
      }
      case "link":
      case "separate":
        row.earlier = edit.earlier ?? null;
        observation.changes = edit.earlier
          ? {
              characters_added: Math.abs(row.id - edit.earlier),
              characters_removed: 0,
            }
          : undefined;
        break;
      default:
        throw Error("unexpected action");
    }
  }
  row.history_revision = revision + 1;
  row.can_undo = stack.length > 0;
}

async function open(page: Page, rows: Row[], suggestions = false) {
  // The experimental suggestion switch and its replies.
  const experiment = {
    enabled: suggestions,
    requests: [] as unknown[],
    reply: undefined as unknown,
  };
  const edits: Edit[] = [];
  const folder = {
    resumable: true,
    enumerating: false,
    running: false,
    report: {
      total: 130,
      processed: 130,
      rechecking: 0,
      new_versions: 104,
      duplicates: 13,
      failed: 13,
      undated: 104,
      conflicts: 7,
      reasons: { damaged: 13 },
    },
  };
  const undo = new Map<number, Row[]>();
  await page.exposeFunction(
    "historyHost",
    (cmd: string, args: { input?: Edit } = {}) => {
      const input = args.input;
      if (cmd === "state")
        return {
          experimentalSuggestions: experiment.enabled,
          apps: [],
          autostart: false,
          projects: [
            {
              id: "p",
              name: "기록",
              tracking: false,
              pending: 0,
              error: null,
              rows,
            },
          ],
        };
      if (cmd === "import_history" && input?.kind === "suggest") {
        experiment.requests.push(input);
        return experiment.reply;
      }
      if (cmd !== "import_history" || input?.project !== "p")
        throw Error("unexpected command");
      edits.push(input);
      if (input.kind === "pick")
        // One file imported next to the stopped folder import.
        return {
          ...folder,
          single_file: true,
          running: false,
          resume_report: folder.report,
          report: {
            ...folder.report,
            total: 1,
            processed: 1,
            rechecking: 0,
            new_versions: 0,
            duplicates: 1,
            undated: 0,
            failed: 0,
            conflicts: 0,
            reasons: {},
          },
        };
      if (input.kind === "start") {
        folder.running = true;
        folder.report.rechecking = 22;
      } else if (input.kind === "stop") {
        folder.enumerating = false;
        folder.running = false;
      } else if (input.kind !== "status") applyEdit(rows, undo, input);
      return folder;
    },
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "historyHost") },
    }),
  );
  await page.goto("/");
  const dialog = page.getByRole("dialog");
  return {
    edits,
    folder,
    experiment,
    dialog,
    row: (id: number) => page.locator(`[data-row="${id}"]`),
    button: (name: string) => page.getByRole("button", { name, exact: true }),
    async editRow(id: number) {
      await page
        .locator(`[data-row="${id}"]`)
        .getByRole("button", { name: /과거 기록 편집/ })
        .click();
      await expect(dialog).toBeVisible();
    },
  };
}

test("a stopped folder import resumes only when asked, next to a single file", async ({
  page,
}) => {
  const { edits, folder, button, dialog } = await open(page, []);
  const resume = button("폴더 이어서 가져오기");
  await button("과거 작업 가져오기").click();
  await expect(resume).toBeVisible();
  await expect(dialog).not.toContainText("가져오기 완료");
  expect(edits.map((e) => e.kind)).toEqual(["status"]);
  await resume.click();
  await expect(dialog).toContainText("재확인 남음 22건");
  await expect(dialog.getByRole("progressbar")).toHaveAttribute("value", "108");
  await button("중지").click();
  await expect(resume).toBeVisible();

  // A restart shows the stopped import again without starting it.
  await page.reload();
  await button("과거 작업 가져오기").click();
  await expect(dialog).toContainText("재확인 남음 22건");
  expect(edits.filter((e) => e.kind === "start")).toHaveLength(1);
  await button("파일 하나 선택").click();
  await expect(dialog).toContainText("파일 하나 · 가져오기 완료 · 1 / 1");
  await expect(dialog).toContainText("폴더 · 중지됨 · 130 / 130");
  await expect(dialog).toContainText("재확인 남음 22건");
  await resume.click();
  await expect(button("중지")).toBeVisible();
  Object.assign(folder, { running: false, resumable: false });
  folder.report.rechecking = 0;
  await expect(dialog).toContainText("가져오기 완료");
  await expect(dialog).toContainText("등록 104건 · 중복 13건 · 실패 13건");
  await expect(button("폴더 다시 가져오기")).toBeVisible();
});

test("work dates from file evidence keep their offsets and each change can be undone", async ({
  page,
}) => {
  const draft = imported(1, "원고.docx");
  draft.evidence = {
    embedded_day: "2025-01-02",
    embedded_stamp: "2025-01-02T00:30:00+09:00",
    file_day: "2025-01-01",
    file_stamp: "2025-01-01T15:30:00Z",
    conflict: false,
  };
  const { edits, dialog, editRow, button } = await open(page, [draft]);
  const day = dialog.getByLabel("작업일", { exact: true });
  const saveDay = button("작업일 저장");
  const undoLast = button("마지막 수정 되돌리기");
  const shown = (text: string) =>
    expect(page.getByText(text, { exact: false })).toBeVisible();
  await page.setViewportSize({ width: 320, height: 675 });

  await editRow(1);
  await expect(dialog).toContainText("+09:00");
  await expect(dialog).toContainText("UTC");
  await expect(day).toHaveValue("");
  await expect(dialog).not.toContainText("두 날짜가 다릅니다");
  await dialog.getByText("문서 수정일 2025-01-02").click();
  await saveDay.click();
  await expect(dialog).not.toBeVisible();
  expect(edits.at(-1)).toMatchObject({
    kind: "date",
    revision: 0,
    day: "2025-01-02",
    day_source: "embedded",
  });
  await shown("2025. 01. 02");

  await editRow(1);
  await dialog.getByText("파일 수정일 2025-01-01").click();
  // Undo is not offered while another choice is pending.
  await expect(undoLast).toBeDisabled();
  await saveDay.click();
  await expect(dialog).not.toBeVisible();
  expect(edits.at(-1)).toMatchObject({
    kind: "date",
    revision: 1,
    day: "2025-01-01",
    day_source: "file",
  });
  await shown("2025. 01. 01");

  await editRow(1);
  await day.fill("2024-05-17");
  await saveDay.click();
  await expect(dialog).not.toBeVisible();
  expect(edits.at(-1)).toEqual({
    kind: "date",
    project: "p",
    revision: 2,
    later: 1,
    day: "2024-05-17",
  });
  await shown("2024. 05. 17");

  await editRow(1);
  await expect(dialog).toContainText("직접 입력");
  expect(await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(
    true,
  );
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21aa"])
    .analyze();
  expect(violations.map((v) => v.id)).toEqual([]);
  await undoLast.click();
  await expect(dialog).not.toBeVisible();
  expect(edits.at(-1)).toMatchObject({
    kind: "undo_history",
    revision: 3,
    later: 1,
  });
  await shown("2025. 01. 01");

  await editRow(1);
  await day.fill("");
  await button("작업일 지우기").click();
  await expect(dialog).not.toBeVisible();
  expect(edits.at(-1)).toEqual({
    project: "p",
    kind: "date",
    revision: 4,
    later: 1,
    day: null,
  });
});

test("a link can be removed and rebuilt with a middle version; descendants and broken chains are never offered", async ({
  page,
}) => {
  const first = imported(1, "원고.docx");
  const middle = imported(2, "원고.docx");
  const last = imported(3, "최종.docx");
  const broken = { ...imported(4, "깨진.docx"), earlier: 999 };
  const loop = { ...imported(5, "순환.docx"), earlier: 5 };
  const picture = imported(6, "사진.psd");
  picture.record.observation.format = "psd";
  const { edits, dialog, editRow, button, row } = await open(page, [
    first,
    middle,
    last,
    broken,
    loop,
    picture,
  ]);
  const choices = dialog.getByRole("combobox");
  const link = async (earlier: number, later: number) => {
    await editRow(later);
    await choices.selectOption(String(earlier));
    await button("이전 버전 연결").click();
    await expect(dialog).not.toBeVisible();
    await expect(row(later)).toContainText(`본문 ${later - earlier}자 추가`);
  };
  // Only the three valid DOCX saves are offered, by name and without dates.
  await editRow(3);
  const offered = await choices.getByRole("option").allTextContents();
  expect(offered).toHaveLength(3);
  expect(new Set(offered).size).toBe(3);
  expect(offered.join(" ")).not.toContain("2026");
  await page.keyboard.press("Escape");

  await link(1, 3);
  await editRow(3);
  await button("연결 해제").click();
  await expect(dialog).not.toBeVisible();
  await expect(row(3)).not.toContainText("본문 2자 추가");
  await link(1, 2);
  await link(2, 3);
  // The first save would form a loop with any of its descendants.
  await editRow(1);
  await expect(choices).toHaveCount(0);
  expect(edits.map((e) => [e.kind, e.earlier, e.later, e.revision])).toEqual([
    ["link", 1, 3, 0],
    ["separate", undefined, 3, 1],
    ["link", 1, 2, 0],
    ["link", 2, 3, 2],
  ]);
});

test("a choice made on a stale revision cannot be saved, even for the same day", async ({
  page,
}) => {
  const same = imported(5, "같은 날.docx");
  Object.assign(same.record.observation, {
    date: "2025-01-02",
    date_source: "creator_assigned",
  });
  same.evidence = {
    embedded_day: "2025-01-02",
    file_day: "2025-01-02",
    assigned_source: "embedded",
    conflict: false,
  };
  same.can_undo = true;
  const { edits, button, dialog, editRow } = await open(page, [same]);
  const saveDay = button("작업일 저장");
  await editRow(5);
  await expect(dialog).not.toContainText("UTC");
  await expect(saveDay).toBeDisabled();
  await dialog.getByText("파일 수정일 2025-01-02").click();
  await expect(saveDay).toBeEnabled();
  // Another edit lands while the dialog is open.
  same.history_revision = 1;
  await expect(dialog.getByRole("alert")).toContainText("다른 수정");
  await expect(saveDay).toBeDisabled();
  await expect(button("마지막 수정 되돌리기")).toBeDisabled();
  expect(edits).toEqual([]);
});

test("undo brings back the removed earlier version and its comparison", async ({
  page,
}) => {
  const draft = imported(1, "초고.docx");
  const final = imported(3, "최종.docx");
  final.earlier = 1;
  final.record.observation.changes = {
    characters_added: 2,
    characters_removed: 0,
  };
  const { edits, editRow, button, dialog, row } = await open(page, [
    draft,
    final,
  ]);
  await editRow(3);
  await button("연결 해제").click();
  await expect(row(3)).not.toContainText("본문 2자 추가");
  await editRow(3);
  await button("마지막 수정 되돌리기").click();
  await expect(row(3)).toContainText("본문 2자 추가");
  await editRow(3);
  await expect(dialog).toContainText("초고.docx");
  await expect(button("마지막 수정 되돌리기")).toHaveCount(0);
  expect(edits).toEqual([
    { project: "p", kind: "separate", revision: 0, later: 3 },
    { project: "p", kind: "undo_history", revision: 1, later: 3 },
  ]);
});

test("listing the folder again keeps the earlier progress until the new list is complete", async ({
  page,
}) => {
  const { folder, button, dialog } = await open(page, []);
  Object.assign(folder.report, {
    processed: 27,
    new_versions: 27,
    undated: 27,
    duplicates: 0,
    failed: 0,
    conflicts: 0,
    reasons: {},
    rechecking: 27,
  });
  const resume = button("폴더 이어서 가져오기");
  await button("과거 작업 가져오기").click();
  await expect(dialog).toContainText("27 / 130");
  folder.enumerating = true;
  await resume.click();
  await expect(dialog).toContainText("이전 진행 27 / 130");
  await expect(dialog.getByRole("progressbar")).toHaveCount(0);
  await button("중지").click();
  await expect(resume).toBeVisible();
  await expect(dialog).not.toContainText("가져오기 완료");
  await expect(dialog).toContainText("27 / 130");
});

test("putting a version in between sends both revisions in one edit", async ({
  page,
}) => {
  const rows = [
    imported(1, "a.docx"),
    imported(2, "b.docx"),
    { ...imported(3, "c.docx"), earlier: 1 },
  ];
  const { editRow, dialog, button, edits } = await open(page, rows);
  await editRow(3);
  await dialog.getByText("중간 버전 넣기", { exact: true }).click();
  // The option value carries the middle save and its revision.
  await dialog.getByRole("combobox").selectOption("2/0");
  await expect(dialog.getByText("기록 1 → 기록 2 → 기록 3")).toBeVisible();
  await button("두 연결 저장").click();
  await expect(dialog).not.toBeVisible();
  expect(edits.filter((e) => e.kind !== "status")).toEqual([
    {
      project: "p",
      kind: "insert",
      later: 3,
      earlier: 2,
      revision: 0,
      middle_revision: 0,
    },
  ]);
  await editRow(3);
  await expect(button("두 연결 함께 되돌리기")).toBeVisible();
});

const novel = () => [1, 2, 3].map((id) => imported(id, `소설-v${id}.docx`));

test("a manual link starts unselected, can be cancelled and undone", async ({
  page,
}) => {
  const { edits, button, dialog, editRow, row } = await open(page, novel());
  const choice = dialog.getByRole("combobox");
  const connect = button("이전 버전 연결");
  await editRow(3);
  await expect(dialog).not.toContainText(/추천|제안/);
  await expect(choice).toHaveValue("");
  await expect(connect).toBeDisabled();
  await choice.selectOption("2");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  expect(edits).toEqual([]);
  await editRow(3);
  await expect(choice).toHaveValue("");
  await choice.selectOption("2");
  await connect.press("Enter");
  await expect(row(3)).toContainText("본문 1자 추가");
  await editRow(3);
  await button("마지막 수정 되돌리기").press("Enter");
  await expect(dialog).toHaveCount(0);
  await expect(row(3)).not.toContainText("본문 1자 추가");
  expect(edits).toEqual([
    { kind: "link", project: "p", later: 3, earlier: 2, revision: 0 },
    { kind: "undo_history", project: "p", later: 3, revision: 1 },
  ]);
});

test("an experimental suggestion abstains or offers a review and never links by itself", async ({
  page,
}) => {
  const { edits, button, dialog, editRow, experiment } = await open(
    page,
    novel(),
    true,
  );
  const ask = async (reply: unknown) => {
    experiment.reply = reply;
    await button("이전 버전 제안 확인").press("Enter");
  };
  const choice = dialog.getByRole("combobox");
  const proposal = dialog.getByRole("region", {
    name: "실험용 이전 버전 제안",
  });
  const good = {
    ids: [2, 1],
    candidate_position: 1,
    reason: "consecutive_labels_and_separate_edits",
    experimental: true,
  };
  const doubtful = [
    { ...good, candidate_position: null, reason: "ambiguous_order" },
    { ...good, reason: "repeated_region" },
    { ...good, candidate_position: 3 },
    { ...good, experimental: false },
    { ...good, ids: [2] },
    { ...good, ids: [2, 2] },
    { ...good, ids: [2, 99] },
    { ...good, ids: [3, 1] },
  ];
  for (const reply of doubtful) {
    await editRow(3);
    await ask(reply);
    await expect(proposal).toHaveText("제안 보류");
    await expect(proposal.getByRole("button")).toHaveCount(0);
    await expect(choice).toHaveValue("");
    await page.keyboard.press("Escape");
  }
  await editRow(3);
  await ask(good);
  await expect(proposal).toContainText("소설-v2.docx");
  await expect(proposal).toContainText(
    "연속된 버전 번호와 서로 다른 문단 수정",
  );
  await button("무시").press("Enter");
  await expect(proposal).toHaveCount(0);
  await expect(choice).toHaveValue("");
  await page.keyboard.press("Escape");
  // Reviewing only fills the choice; linking still needs the button.
  for (const link of [false, true]) {
    await editRow(3);
    await expect(proposal).toHaveCount(0);
    await ask(good);
    await button("후보 검토").press("Enter");
    await expect(choice).toBeFocused();
    await expect(choice).toHaveValue("2");
    expect(edits).toEqual([]);
    if (link) await button("이전 버전 연결").press("Enter");
    else await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
  }
  expect(experiment.requests).toEqual(
    Array(doubtful.length + 3).fill({
      kind: "suggest",
      project: "p",
      later: 3,
    }),
  );
  expect(edits).toEqual([
    { kind: "link", project: "p", later: 3, earlier: 2, revision: 0 },
  ]);
});

test("a reviewed suggestion is dropped when the experiment ends or a save goes away, and a late reply loses", async ({
  page,
}) => {
  const rows = novel();
  const { edits, button, dialog, editRow, experiment } = await open(
    page,
    rows,
    true,
  );
  const choice = dialog.getByRole("combobox");
  const ask = button("이전 버전 제안 확인");
  const review = button("후보 검토");
  const connect = button("이전 버전 연결");
  const good = {
    experimental: true,
    ids: [2, 1],
    candidate_position: 1,
    reason: "consecutive_labels_and_separate_edits",
  };
  await editRow(3);
  expect(experiment.requests).toEqual([]);
  experiment.reply = good;
  await ask.click();
  await review.click();
  await expect(choice).toHaveValue("2");
  // Turning the experiment off clears the reviewed choice.
  experiment.enabled = false;
  await expect(choice).toHaveValue("");
  await expect(connect).toBeDisabled();
  await expect(ask).toHaveCount(0);
  experiment.enabled = true;

  // A slow reply, then a history change, then a fresh reply.
  let late!: (value: unknown) => void;
  experiment.reply = new Promise((resolve) => (late = resolve));
  await ask.click();
  await expect(dialog).toContainText("후보 확인 중");
  rows[0].history_revision = 1;
  await expect(ask).toBeVisible();
  experiment.reply = good;
  await ask.click();
  await expect(dialog).toContainText("이전 버전 후보 · 소설-v2.docx");
  late({ ...good, candidate_position: null, reason: "ambiguous_order" });
  await review.click();
  await expect(choice).toHaveValue("2");
  // The suggested save disappears.
  rows.splice(1, 1);
  await expect(choice).toHaveValue("");
  await expect(connect).toBeDisabled();
  expect(edits).toEqual([]);
});
