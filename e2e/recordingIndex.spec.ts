import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures/test.js";
test("independent recording, failure retry, selection and local byte report", async ({
  page,
  host,
}) => {
  await host();
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
    const orig = ipc.invoke;
    const sessions: Record<string, any> = {};
    let retry = false;
    let formats = ["md"];
    ipc.invoke = async (cmd: string, args: any = {}) => {
      if (cmd === "index_report" && args.query?.local)
        formats = args.query.local.formats;
      if (cmd === "index_report" && args.query?.eraseLocal)
        Reflect.set(window, "erased", args.query.eraseLocal);
      if (cmd === "index_report")
        return {
          policy: { enabled: true, skip: true },
          local: {
            formats,
            candidates: [{ folder: "", counts: { txt: 2 }, examples: [] }],
          },
          totals: { changed: 1 },
          minus: "0",
          plus: "256",
          net: "256",
          rows: [
            {
              seq: 1,
              path: "audio/take.wav",
              kind: "changed",
              before: "256",
              after: "512",
              delta: "256",
              at: Date.now(),
            },
          ],
        };
      if (cmd === "pause_tracking") {
        sessions[args.id].state = "manual";
        return;
      }
      if (cmd === "recording_item") {
        const { kind, id, session } = args.item;
        if (id === "b" && !retry) {
          retry = true;
          throw Error("denied");
        }
        if (kind === "start") {
          if (sessions[id]) throw Error("duplicate");
          const at = Date.now();
          sessions[id] = {
            id: "session" + id,
            project: id,
            state: "running",
            title: "",
            rows: [],
            captures: [],
            apps: false,
            parts: [{ at, to: at, kind: "running" }],
          };
        } else if (sessions[id].id !== session) throw Error("stale");
        else if (kind === "stop") delete sessions[id];
        else sessions[id].state = kind === "pause" ? "manual" : "running";
        return;
      }
      const v = await orig(cmd, args);
      if (cmd === "state") {
        v.appRecording.mode = "never";
        v.projects = ["a", "b"].map((id) => ({
          ...v.projects[0],
          id,
          name: "Folder " + id,
          tracking: sessions[id]?.state === "running",
          inventory: {
            untrackedOther: 2,
            counts: {
              checked: 60,
              excluded: 0,
              excludedFolders: 0,
              unsupported: 59,
              candidates: 1,
              formats: ["DOCX"],
            },
            scanning: false,
          },
        }));
        v.journal.active = structuredClone(sessions);
      }
      return v;
    };
  });
  await page.goto("/");
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await expect(
    page.getByText(/바이트 변경을 추적하지 못한 파일 2개가 있어요/),
  ).toBeVisible();
  const history = page.locator(".tree .folderHistory").first();
  await history.evaluate((e) => {
    (e as HTMLDetailsElement).open = true;
  });
  await button("여러 폴더 선택").click();
  const tick = (id: string) =>
    page.getByRole("checkbox", { name: "기록 대상으로 선택 Folder " + id });
  await expect(history).toHaveCount(1);
  await expect(history).toBeHidden();
  await tick("a").focus();
  await page.keyboard.press("Space");
  await tick("b").check();
  // In a shorter window the project heading stays opaque over the list, and
  // a focused checkbox scrolls out from under it.
  await page.setViewportSize({ width: 1150, height: 810 });
  await expect(page.locator(".projectHeading")).not.toHaveCSS(
    "background-color",
    "rgba(0, 0, 0, 0)",
  );
  await tick("a").focus();
  await expect(tick("a")).toBeInViewport();
  await button("선택한 2개 기록 시작").click();
  await button("확인 필요 · 다시 시도").click();
  await expect(button("선택한 2개 일시정지")).toBeEnabled();
  await tick("a").uncheck();
  await button("선택한 1개 일시정지").click();
  await expect(button("선택한 1개 재개")).toBeEnabled();
  await button("선택한 1개 종료").click();
  await button("위 세션 종료").click();
  await expect(button("선택한 1개 기록 시작")).toBeEnabled();
  await page.keyboard.press("Escape");
  await expect(tick("a")).toHaveCount(0);
  await expect(history).toHaveJSProperty("open", true);
  const badge = page.locator(".projectSignal.recordingSignal");
  await expect(badge).toHaveCount(1);
  await expect(badge).toHaveCSS("box-shadow", "none");
  expect(
    await badge.evaluate((el) => getComputedStyle(el, "::before").width),
  ).toBe("7px");
  await expect(page.locator(".selectTools")).toContainText("1 기록 중");
  await expect(
    page.getByRole("switch", { name: "다른 파일의 변경도 기록" }),
  ).toBeChecked();
  await expect(page.locator(".otherFiles")).toContainText(
    "원본은 저장하지 않아요",
  );
  await page
    .locator(".otherFiles summary")
    .filter({ hasText: "변경 내역과 제외 폴더" })
    .click();
  await expect(page.locator(".otherFiles")).toContainText("순증감 +256 B");
  await expect(page.locator(".changeLine")).toContainText("audio/take.wav");
  const choices = page.getByRole("group", {
    name: "이 기기에서만 자세히 비교",
  });
  await expect(choices.getByLabel(".txt · 2")).not.toBeChecked();
  await expect(choices.getByLabel(".md · 0")).toBeChecked();
  await expect(choices.getByRole("checkbox")).toHaveCount(2);
  const show = choices.getByRole("button", { name: "전체 보기" });
  await show.click();
  await expect(choices.getByRole("checkbox")).toHaveCount(18);
  await expect(choices.getByLabel(".gd · 0")).toBeDisabled();
  await button("일시정지").click();
  await expect(choices.getByLabel(".gd · 0")).toBeEnabled();
  await choices.getByLabel(".hwp · 0").check();
  await expect(choices).toContainText("한컴의 HWP 문서 파일");
  await choices.getByLabel(".hwp · 0").uncheck();
  await choices.getByLabel(".gd · 0").check();
  await expect(choices.getByLabel(".gd · 0")).toBeChecked();
  await choices.getByLabel(".clip · 0").check();
  await expect(choices.getByLabel(".clip · 0")).toBeChecked();
  await choices.getByLabel(".gd · 0").uncheck();
  await choices.getByLabel(".clip · 0").uncheck();
  await choices.getByRole("button", { name: "비교 내역 삭제" }).click();
  await choices.getByRole("combobox").selectOption("gd");
  await choices.getByRole("button", { name: "취소" }).click();
  expect(
    await page.evaluate(() => Reflect.get(window, "erased")),
  ).toBeUndefined();
  await choices.getByRole("button", { name: "비교 내역 삭제" }).click();
  await choices.getByRole("combobox").selectOption("clip");
  await choices.getByRole("button", { name: "삭제", exact: true }).click();
  await expect
    .poll(() => page.evaluate(() => Reflect.get(window, "erased")))
    .toBe("clip");
  await expect(choices.getByLabel(".png · 0")).not.toBeChecked();
  await choices.getByRole("button", { name: "접기" }).press("Enter");
  await expect(show).toBeFocused();
  await expect(
    choices.getByRole("button", { name: "비교 내역 삭제" }),
  ).toBeVisible();
  await expect(choices.getByRole("checkbox")).toHaveCount(2);
  await page.setViewportSize({ width: 320, height: 480 });
  expect(
    await page
      .locator(".deskBody")
      .evaluate((e) => e.scrollWidth - e.clientWidth),
  ).toBeLessThanOrEqual(1);
});

test("indexing is distinct from recording and cancellation is scoped", async ({
  page,
  host,
}) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await host();
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__"),
      orig = ipc.invoke;
    let ticket: string | null = "current";
    ipc.invoke = async (cmd: string, args: any = {}) => {
      if (
        cmd === "work_action" &&
        args.kind === "cancel_index" &&
        args.session === "current"
      ) {
        ticket = null;
        return;
      }
      const v = await orig(cmd, args);
      if (cmd === "state") {
        v.projects = [
          {
            ...v.projects[0],
            tracking: false,
            index: { state: "indexing", ticket, remaining: 3 },
            inventory: { counts: { checked: 456 }, scanning: true },
          },
        ];
        v.journal.active = {};
      }
      return v;
    };
  });
  await page.goto("/");
  await expect(page.getByRole("progressbar")).toBeVisible();
  await expect(page.locator(".indexWait")).toContainText("456");
  await expect(page.locator(".projectSignal.spin")).toHaveCSS(
    "animation-name",
    "none",
  );
  await expect(page.locator(".projectSignal.recordingSignal")).toHaveCount(0);
  await page.getByRole("button", { name: "시작 대기 취소" }).click();
  await expect(page.locator(".indexWait")).toHaveCount(0);
  await expect(page.locator(".projectSignal.spin")).toBeVisible();
});

test("skipped documents allow recording and recorded files use a compact history icon", async ({
  page,
  host,
}) => {
  await host();
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
    const orig = ipc.invoke;
    ipc.invoke = async (cmd: string, args: any = {}) => {
      const v = await orig(cmd, args);
      if (cmd === "state") {
        v.projects[0].index = { state: "ready", ticket: null, remaining: 0 };
        v.projects[0].inventory = {
          scanning: false,
          pending: false,
          incomplete: false,
          skipped: 2,
          byteTrackedSkipped: 0,
          counts: { candidates: 4, checked: 4, formats: ["PSD", "DOCX"] },
        };
      }
      return v;
    };
  });
  await page.goto("/");
  await expect(page.locator(".indexNotice")).toContainText("파일 2개");
  await expect(
    page.getByRole("button", { name: "기록 시작", exact: true }),
  ).toBeEnabled();
  await page.locator(".tree button.name").first().click();
  const file = page
    .locator(".tree .file")
    .filter({ hasText: "여행 원고.docx" })
    .first();
  await expect(file).toHaveAccessibleDescription("기록 있음");
  await expect(file).toHaveText("여행 원고.docx");
  await expect(file.locator(".recordedMark")).toHaveAttribute(
    "title",
    "기록 있음",
  );
  await expect(file.locator(".recordedMark svg")).toHaveCSS("width", "14px");
});

test("recovered nested projects stay accessible but cannot start together", async ({
  page,
  host,
}) => {
  await host();
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
    const original = ipc.invoke;
    ipc.invoke = async (cmd: string, args: unknown) => {
      const v = await original(cmd, args);
      if (cmd === "state") {
        v.appRecording.mode = "never";
        v.journal.active = {};
        v.projects = ["a", "b", "c"].map((id) => ({
          ...v.projects[0],
          id,
          name: "Folder " + id,
          tracking: false,
          recordingPeers: id === "a" ? ["b"] : id === "b" ? ["a"] : [],
        }));
      }
      return v;
    };
  });
  await page.goto("/");
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await expect(page.getByText(/Folder b.*한 번에 한 프로젝트/)).toBeVisible();
  await button("여러 폴더 선택").click();
  const tick = (id: string) =>
    page.getByRole("checkbox", { name: "기록 대상으로 선택 Folder " + id });
  await tick("a").check();
  await tick("b").check();
  await expect(button("선택한 2개 기록 시작")).toBeDisabled();
  await tick("b").uncheck();
  await tick("c").check();
  await expect(button("선택한 2개 기록 시작")).toBeEnabled();
});

// The batch screen resumes with the same answer as a single resume: "always"
// adds apps, "ask" keeps the session's earlier answer, "never" records files.
for (const mode of ["always", "ask", "never"] as const)
  for (const previous of [true, false])
    test(`batch resume follows ${mode} after ${previous ? "apps" : "files only"}`, async ({
      page,
      host,
    }) => {
      await host();
      await page.addInitScript(
        ([mode, previous]) => {
          const ipc = Reflect.get(window, "__TAURI_INTERNALS__"),
            orig = ipc.invoke;
          const at = Date.now() - 60000;
          const session = {
            id: "sessiona",
            project: "a",
            state: "manual",
            title: "",
            rows: [],
            captures: [],
            apps: previous,
            parts: [
              { at, to: at + 1000, kind: "running" },
              { at: at + 1000, to: at + 1000, kind: "manual" },
            ],
          };
          ipc.invoke = async (cmd: string, args: any = {}) => {
            if (cmd === "recording_item") {
              const { kind, session: id, apps } = args.item;
              if (kind !== "resume" || id !== session.id) throw Error("stale");
              document.body.dataset.resume = JSON.stringify(apps);
              session.state = "running";
              return;
            }
            const v = await orig(cmd, args);
            if (cmd === "state") {
              Object.assign(v.appRecording, { mode, available: true });
              v.projects = [
                {
                  ...v.projects[0],
                  id: "a",
                  name: "Folder a",
                  tracking: session.state === "running",
                },
              ];
              v.journal.active = { a: structuredClone(session) };
            }
            return v;
          };
        },
        [mode, previous] as const,
      );
      await page.goto("/");
      const button = (name: string) =>
        page.getByRole("button", { name, exact: true });
      await button("여러 폴더 선택").click();
      await page
        .getByRole("checkbox", { name: "기록 대상으로 선택 Folder a" })
        .check();
      await button("선택한 1개 재개").click();
      await expect(page.locator("body")).toHaveAttribute(
        "data-resume",
        JSON.stringify({
          enabled: mode === "always" || (mode === "ask" && previous),
          remember: false,
        }),
      );
    });
// Two folders, "Folder a" and "Folder b", with the app recording mode "ask".
// Setting window.changedScope or window.changedMode changes what the next
// state reports, and window.hang holds state answers back. Each start request
// is listed in body[data-sent]. A narrow page opens the file drawer first.
async function batchPage(
  page: Page,
  host: () => Promise<void>,
  narrow = false,
) {
  if (narrow) await page.setViewportSize({ width: 390, height: 800 });
  await host();
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__"),
      orig = ipc.invoke;
    const w = window as any;
    const sent: unknown[] = [];
    ipc.invoke = async (cmd: string, args: any = {}) => {
      if (cmd === "recording_item") {
        const { kind, id, apps } = args.item;
        sent.push({ kind, id, apps });
        document.body.dataset.sent = JSON.stringify(sent);
        return;
      }
      if (cmd === "state")
        while (w.hang) await new Promise((r) => setTimeout(r, 100));
      const v = await orig(cmd, args);
      if (cmd === "state") {
        Object.assign(v.appRecording, {
          mode: w.changedMode ?? "ask",
          available: true,
        });
        v.journal.active = {};
        v.projects = ["a", "b"].map((id) => ({
          ...v.projects[0],
          id,
          name: "Folder " + id,
          tracking: false,
          scopeRevision: id === "b" ? (w.changedScope ?? 0) : 0,
        }));
        if (w.changedMode || w.changedScope) w.served = (w.served ?? 0) + 1;
      }
      return v;
    };
  });
  await page.goto("/");
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  if (narrow) await button("파일 목록").click();
  await button("여러 폴더 선택").click();
  for (const id of ["a", "b"])
    await page
      .getByRole("checkbox", { name: "기록 대상으로 선택 Folder " + id })
      .check();
  return {
    button,
    start: button("선택한 2개 기록 시작"),
    dialog: page.getByRole("dialog", { name: "열려 있는 앱도 기록할까요?" }),
    sent: page.locator("body"),
    notice: page
      .getByRole("alert")
      .filter({ hasText: "앱 기록 설정이 바뀌었습니다" }),
  };
}

// A batch start asks with the same dialog as a single start: the privacy
// notice, the project names and "Remember my choice", and passes the answer on.
for (const [answer, remember] of [
  ["파일과 앱 기록", true],
  ["파일만 기록", false],
] as const)
  test(`batch start asks like a single start: ${answer}${remember ? " remembered" : ""}`, async ({
    page,
    host,
    sharing,
  }) => {
    const { start, dialog, sent } = await batchPage(page, host);
    // Escape closes only the question; the selection stays open.
    await start.click();
    await expect(dialog).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(start).toBeFocused();
    await expect(sent).not.toHaveAttribute("data-sent", /.*/);
    await start.click();
    await expect(dialog).toContainText("Folder a, Folder b");
    // The local wording is checked only without sharing; with it, it may differ.
    if (!sharing)
      await expect(dialog).toContainText(
        "화면과 창 제목, 입력한 내용은 수집하지 않아요.",
      );
    const keep = dialog.getByRole("checkbox", {
      name: "다음에도 이 선택 사용하기",
    });
    await expect(keep).not.toBeChecked();
    if (remember) await keep.check();
    await dialog.getByRole("button", { name: answer, exact: true }).click();
    await expect(dialog).toHaveCount(0);
    const apps = { enabled: answer === "파일과 앱 기록", remember };
    await expect(sent).toHaveAttribute(
      "data-sent",
      JSON.stringify(["a", "b"].map((id) => ({ kind: "start", id, apps }))),
    );
  });

// In a narrow window the list sits in a drawer. Escape in the question must
// not close the drawer too, and focus goes back to the start button.
test("batch start question closes alone in the file drawer", async ({
  page,
  host,
}) => {
  const { start, dialog, sent } = await batchPage(page, host, true);
  const drawer = page.locator("aside.rail");
  await expect(drawer).toHaveAttribute("data-open", "true");
  await start.click();
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(drawer).toHaveAttribute("data-open", "true");
  await expect(start).toBeFocused();
  await expect(sent).not.toHaveAttribute("data-sent", /.*/);
});

// While the screen cannot trust its state, the answer buttons wait instead of
// taking an answer that would then be lost.
test("batch start answers wait while the state is stale", async ({
  page,
  host,
}) => {
  const { start, dialog, sent } = await batchPage(page, host);
  await start.click();
  const answers = ["파일만 기록", "파일과 앱 기록"].map((name) =>
    dialog.getByRole("button", { name, exact: true }),
  );
  for (const answer of answers) await expect(answer).toBeEnabled();
  await page.evaluate(() => Reflect.set(window, "hang", true));
  for (const answer of answers)
    await expect(answer).toBeDisabled({ timeout: 10_000 });
  await expect(dialog.getByRole("button", { name: "취소" })).toBeEnabled();
  await page.evaluate(() => Reflect.set(window, "hang", false));
  await expect(answers[1]).toBeEnabled();
  await answers[1].click();
  await expect(sent).toHaveAttribute("data-sent", /"enabled":true/);
});

// An answer given before the folders or the mode changed is not used. The
// screen says so instead of doing nothing, and a new start clears the notice.
for (const change of ["scope", "mode"] as const)
  test(`batch start answer is dropped with a notice when the ${change} changes`, async ({
    page,
    host,
  }) => {
    const { start, dialog, sent, notice } = await batchPage(page, host);
    await start.click();
    await expect(dialog).toBeVisible();
    await page.evaluate((change) => {
      if (change === "scope") Reflect.set(window, "changedScope", 1);
      else Reflect.set(window, "changedMode", "always");
    }, change);
    // Two fresh states make sure the screen has drawn the change.
    await page.waitForFunction(() => Reflect.get(window, "served") >= 2);
    await dialog.getByRole("button", { name: "파일과 앱 기록" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(notice).toBeVisible();
    await expect(sent).not.toHaveAttribute("data-sent", /.*/);
    // "always" starts without asking; a new scope asks again.
    await start.click();
    if (change === "scope")
      await dialog.getByRole("button", { name: "파일과 앱 기록" }).click();
    await expect(sent).toHaveAttribute("data-sent", /"id":"b"/);
    await expect(notice).toHaveCount(0);
  });

// Each code the folder check can end with, as the project card shows it.
const failures: [string, string][] = [
  [
    "folder_unavailable",
    "일부 폴더를 확인하지 못했습니다. 폴더가 이동·삭제됐거나 접근 권한이 없는지 확인한 뒤 다시 시도하세요.",
  ],
  [
    "unopenable",
    "지원 파일을 열 수 없습니다. 하드 링크이거나 아직 내려받지 않은 클라우드 파일일 수 있습니다. 파일을 내려받거나 일반 파일로 복사한 뒤 다시 시도하세요.",
  ],
  [
    "network_folder",
    "네트워크 폴더는 기록할 수 없습니다. 이 기기의 폴더를 선택하세요.",
  ],
  [
    "index",
    "색인이 중단됐습니다. ‘변경 내역과 제외 폴더’에서 ‘색인 다시 만들기’를 누르세요.",
  ],
  [
    "encode",
    "색인이 중단됐습니다. ‘변경 내역과 제외 폴더’에서 ‘색인 다시 만들기’를 누르세요.",
  ],
];

// The project's error code and inventory come from the address.
const failedState = () => {
  const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
  const orig = ipc.invoke;
  const query = new URLSearchParams(location.search);
  ipc.invoke = async (cmd: string, args: any = {}) => {
    const v = await orig(cmd, args);
    if (cmd === "state") {
      const code = query.get("code");
      const unreadable = Number(query.get("unreadable") ?? 0);
      v.projects[0].error = code;
      v.projects[0].index = {
        state: code ? "failed" : "ready",
        ticket: null,
        remaining: 0,
      };
      const scanning = query.get("scanning") === "1";
      v.projects[0].inventory = {
        scanning,
        pending: scanning,
        incomplete: code === "folder_unavailable",
        skipped: 0,
        byteTrackedSkipped: 0,
        unreadable,
        // The engine sends at most three paths. "paths" sends more to
        // check that the card still lists only three.
        unreadablePaths: [
          "원고/1장.docx",
          "표지.psd",
          "부록.hwpx",
          "원고/2장.docx",
          "원고/3장.docx",
        ].slice(0, Number(query.get("paths") ?? Math.min(unreadable, 3))),
        counts: {
          candidates: Number(query.get("candidates") ?? 6),
          checked: 9,
          formats: ["PSD", "DOCX"],
        },
      };
    }
    return v;
  };
};

test("index failure explains its cause", async ({ page, host }) => {
  await host();
  await page.addInitScript(failedState);
  const card = page.locator(".nowCard");
  for (const [code, text] of failures) {
    await page.goto("/?code=" + code);
    await expect(card.getByRole("heading", { level: 2 })).toHaveText(
      "폴더 확인 실패",
    );
    await expect(card.getByRole("alert")).toHaveText(text);
    // The guidance is shown once, not again as a separate banner.
    await expect(page.getByRole("alert").filter({ hasText: text })).toHaveCount(
      1,
    );
    // Files still being changed are reported as "locked" or "unstable".
    await expect(page.getByText(/변경 중인 파일/)).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "다시 확인하고 기록 시작" }),
    ).toBeEnabled();
  }
  // A file that failed after the reader retried keeps its own message.
  await page.goto("/?code=unavailable");
  await expect(card.getByRole("alert")).toHaveText(
    "기록을 시작하기 전에 폴더를 다시 확인하세요.",
  );
  // The card hint is the only alert about it. The folder-move banner of the
  // old code is not shown next to it.
  await expect(card.getByRole("alert")).toHaveCount(1);
  await expect(
    page
      .getByRole("alert")
      .filter({ hasText: "일부 경로를 확인하지 못했습니다" }),
  ).toHaveCount(0);
  await expect(page.getByText(/변경 중인 파일/)).toHaveCount(0);
  // A failed check keeps the inventory it had, but no longer scans and does
  // not invite saving files while every folder could not be listed.
  await page.goto("/?code=folder_unavailable&candidates=0&scanning=1");
  await expect(card.getByRole("alert")).toHaveText(failures[0][1]);
  await expect(page.getByText(/파일 확인 중/)).toHaveCount(0);
  await expect(page.getByText(/지원하는 파일을 저장하면/)).toHaveCount(0);
  // When no document could be opened, the paths are listed without
  // claiming that the rest is still recorded.
  await page.goto("/?code=unopenable&unreadable=2");
  const notice = card.locator(".unreadableNotice");
  await expect(notice).toHaveRole("status");
  await expect(notice).toContainText("지원 파일 2개를 열지 못했어요.");
  await expect(notice).not.toContainText("계속 기록돼요");
  await expect(notice.getByRole("listitem")).toHaveText([
    "원고/1장.docx",
    "표지.psd",
  ]);
});

// Follows the guidance for a stopped index the way a person would: reads the
// section and the button it names, opens that section from the failed card
// and uses the button. `names` takes the section and the button out of the
// guidance text.
async function followRebuildGuidance(
  page: Page,
  host: () => Promise<void>,
  names: (guidance: string) => string[] | undefined,
) {
  await host();
  await page.addInitScript(failedState);
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
    const orig = ipc.invoke;
    ipc.invoke = async (cmd: string, args: any = {}) => {
      if (cmd === "work_action" && args.kind === "rebuild_index") {
        const sent = Reflect.get(window, "rebuilt") ?? [];
        Reflect.set(window, "rebuilt", [...sent, args.id]);
        return;
      }
      return orig(cmd, args);
    };
  });
  for (const code of ["index", "encode"]) {
    await page.goto("/?code=" + code);
    const guidance = page.locator(".nowCard").getByRole("alert");
    await expect(guidance).toBeVisible();
    const named = names((await guidance.textContent()) ?? "");
    expect(named, "the guidance names a section and a button").toHaveLength(2);
    const [section, control] = named!;
    // The named section is a closed disclosure on the same screen.
    const summary = page.locator("details > summary", { hasText: section });
    await expect(summary).toHaveCount(1);
    await expect(summary).toHaveText(section);
    await expect(summary).toBeVisible();
    const details = summary.locator("xpath=..");
    const button = details.getByRole("button", { name: control, exact: true });
    await expect(button).toBeHidden();
    // Opening it reveals the named button, which is enabled after a failure.
    await summary.click();
    await expect(details).toHaveJSProperty("open", true);
    await expect(button).toBeVisible();
    await expect(button).toBeEnabled();
    await expect(
      page.getByRole("button", { name: control, exact: true }),
    ).toHaveCount(1);
    await button.click();
    await expect
      .poll(() => page.evaluate(() => Reflect.get(window, "rebuilt")))
      .toEqual(["p"]);
  }
}

test("index failure guidance leads to the rebuild button", async ({
  page,
  host,
}) => {
  await followRebuildGuidance(page, host, (text) =>
    text.match(/‘([^’]+)’에서 ‘([^’]+)’를 누르세요\.$/)?.slice(1),
  );
});

test.describe("in English", () => {
  test.use({ locale: "en-US" });
  test("index failure explains its cause in English", async ({
    page,
    host,
  }) => {
    await host();
    await page.addInitScript(failedState);
    const card = page.locator(".nowCard");
    for (const [code, text] of [
      [
        "folder_unavailable",
        "Some folders couldn’t be checked. Check for moved or deleted folders or missing access, then retry.",
      ],
      [
        "unopenable",
        "Supported files can’t be opened. They may be hard links or cloud files not yet downloaded. Download them or save a regular copy, then retry.",
      ],
      [
        "network_folder",
        "Network folders can’t be recorded. Choose a folder on this device.",
      ],
      [
        "index",
        "Indexing stopped. Open Changes and excluded folders and use Rebuild index.",
      ],
      [
        "encode",
        "Indexing stopped. Open Changes and excluded folders and use Rebuild index.",
      ],
    ]) {
      await page.goto("/?code=" + code);
      await expect(card.getByRole("alert")).toHaveText(text);
      await expect(page.getByText(/still being changed/)).toHaveCount(0);
    }
  });
  test("index failure guidance leads to the rebuild button in English", async ({
    page,
    host,
  }) => {
    await followRebuildGuidance(page, host, (text) =>
      text.match(/Open (.+) and use (.+)\.$/)?.slice(1),
    );
  });
  test("unreadable files list at most three paths in English", async ({
    page,
    host,
  }) => {
    await checkUnreadableList(page, host, [
      [0, "", []],
      [
        1,
        "Couldn’t open 1 supported file. Other files are still recorded.",
        ["원고/1장.docx"],
      ],
      [
        3,
        "Couldn’t open 3 supported files. Other files are still recorded.",
        ["원고/1장.docx", "표지.psd", "부록.hwpx"],
      ],
      [
        4,
        "Couldn’t open 4 supported files. Other files are still recorded.",
        ["원고/1장.docx", "표지.psd", "부록.hwpx", "and 1 more"],
      ],
      [
        12345,
        "Couldn’t open 12,345 supported files. Other files are still recorded.",
        ["원고/1장.docx", "표지.psd", "부록.hwpx", "and 12,342 more"],
      ],
    ]);
  });
});

test("per-file partial coverage is shown without failing the project", async ({
  page,
  host,
}) => {
  await host();
  await page.addInitScript(failedState);
  await page.goto("/?unreadable=5");
  const card = page.locator(".nowCard");
  await expect(card.getByRole("heading", { level: 2 })).toHaveText("기록 준비");
  const notice = card.locator(".unreadableNotice");
  await expect(notice).toHaveRole("status");
  await expect(notice).toContainText(
    "지원 파일 5개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
  );
  // At most three paths, then the rest as a count.
  await expect(notice.getByRole("listitem")).toHaveText([
    "원고/1장.docx",
    "표지.psd",
    "부록.hwpx",
    "외 2개",
  ]);
  await expect(card.getByRole("alert")).toHaveCount(0);
  await expect(page.locator(".problem, [class*=problem]")).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "기록 시작", exact: true }),
  ).toBeEnabled();
});

// The unreadable notice for each count: [count, notice, list items]. The
// engine sends up to three paths; "many" sends five to check the cap. Each
// count is checked on a ready card and on a failed one. The failed card
// lists the same paths but keeps only the first sentence, because nothing
// else is being recorded.
async function checkUnreadableList(
  page: Page,
  host: () => Promise<void>,
  cases: [number, string, string[]][],
) {
  await host();
  await page.addInitScript(failedState);
  const card = page.locator(".nowCard");
  const notice = card.locator(".unreadableNotice");
  for (const [count, text, items] of cases) {
    for (const code of ["", "unopenable"]) {
      const label = `${count} ${code || "ready"}`;
      const failed = code ? `&code=${code}` : "";
      await page.goto(
        `/?unreadable=${count}&paths=${Math.min(count, 5)}${failed}`,
      );
      // The inventory has arrived once the card shows its candidate count,
      // or on a failed card its guidance; both come with the same state.
      if (code) await expect(card.getByRole("alert")).toBeVisible();
      else await expect(card).toContainText(/(지원 파일|Supported files) 6/);
      if (!count) {
        await expect(notice, label).toHaveCount(0);
        continue;
      }
      const [first, rest] = text.split(/(?<=\.) /);
      await expect(notice, label).toHaveRole("status");
      await expect(notice, label).toContainText(first);
      if (code) await expect(notice, label).not.toContainText(rest);
      else await expect(notice, label).toContainText(rest);
      await expect(notice.getByRole("listitem"), label).toHaveText(items);
    }
  }
}

test("unreadable files list at most three paths and count the rest", async ({
  page,
  host,
}) => {
  await checkUnreadableList(page, host, [
    [0, "", []],
    [
      1,
      "지원 파일 1개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
      ["원고/1장.docx"],
    ],
    [
      3,
      "지원 파일 3개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
      ["원고/1장.docx", "표지.psd", "부록.hwpx"],
    ],
    [
      4,
      "지원 파일 4개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
      ["원고/1장.docx", "표지.psd", "부록.hwpx", "외 1개"],
    ],
    [
      12345,
      "지원 파일 12,345개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
      ["원고/1장.docx", "표지.psd", "부록.hwpx", "외 12,342개"],
    ],
  ]);
});

for (const condition of ["hidden", "invalid", "stalled", "superseded"]) {
  test(
    "additional files recover from " + condition + " initial read",
    async ({ page, host }) => {
      await host();
      await page.clock.install();
      await page.addInitScript((condition) => {
        if (condition === "hidden")
          Object.defineProperty(document, "hidden", {
            value: true,
            configurable: true,
          });
        const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
        const original = ipc.invoke;
        let reads = 0;
        ipc.invoke = async (cmd: string, args: any = {}) => {
          if (cmd === "state" && condition === "hidden") {
            const data = await original(cmd, args);
            data.projects[0].tracking = true;
            return data;
          }
          if (cmd !== "index_report") return original(cmd, args);
          const data = {
            policy: { enabled: true, skip: true },
            totals: {},
            rows: [],
            net: "0",
            plus: "0",
            minus: "0",
          };
          if (args.query?.localCandidates) return data;
          Reflect.set(window, "reads", ++reads);
          if (reads === 1 && condition === "invalid") return {};
          if (
            reads === 1 &&
            (condition === "stalled" || condition === "superseded")
          )
            return new Promise((resolve) =>
              Reflect.set(window, "late", () =>
                resolve({ ...data, policy: { enabled: false, skip: true } }),
              ),
            );
          return data;
        };
      }, condition);
      await page.goto("/");
      const box = page.locator(".otherFiles").first();
      await expect(box).toBeVisible();
      const toggle = box.locator(".byteChoice [role=switch]");
      const open = box.getByText("변경 내역과 제외 폴더", { exact: true });
      if (condition === "superseded") {
        await expect
          .poll(() => page.evaluate(() => Reflect.get(window, "reads")))
          .toBe(1);
        await open.click();
      } else if (condition !== "hidden") {
        await expect
          .poll(() => page.evaluate(() => Reflect.get(window, "reads")))
          .toBe(1);
        if (condition === "stalled") await page.clock.fastForward(16000);
        await box
          .getByRole("alert")
          .getByRole("button")
          .click({ timeout: 3000 });
      }
      await expect(toggle).toHaveAttribute("aria-checked", "true");
      if (condition === "stalled" || condition === "superseded") {
        await page.evaluate(() => Reflect.get(window, "late")());
        await page.clock.fastForward(100);
        await expect(toggle).toHaveAttribute("aria-checked", "true");
      }
      if (condition === "hidden") {
        await open.click();
        await expect
          .poll(() => page.evaluate(() => Reflect.get(window, "reads")))
          .toBe(2);
        await page.clock.fastForward(10000);
        expect(await page.evaluate(() => Reflect.get(window, "reads"))).toBe(2);
        await page.evaluate(() => {
          Reflect.deleteProperty(document, "hidden");
          document.dispatchEvent(new Event("visibilitychange"));
        });
        await expect
          .poll(() => page.evaluate(() => Reflect.get(window, "reads")))
          .toBe(3);
        await page.clock.fastForward(3100);
        await expect
          .poll(() => page.evaluate(() => Reflect.get(window, "reads")))
          .toBe(4);
      }
    },
  );
}

test("failed lookups retry independently and a lost write is reconciled once", async ({
  page,
  host,
}) => {
  await host();
  await page.clock.install();
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
    const orig = ipc.invoke;
    let enabled = true,
      writes = 0,
      folders = 0,
      opened = false,
      history = 0;
    Reflect.set(window, "startFaults", () => {
      opened = true;
    });
    ipc.invoke = async (cmd: string, args: any = {}) => {
      if (cmd === "work_history" && opened) {
        if (++history === 1) return [null];
        return [
          {
            project: args.id,
            id: "restored",
            title: "Recovered",
            parts: [{ at: 0 }],
          },
        ];
      }
      if (cmd !== "index_report") return orig(cmd, args);
      if (args.query.policy) {
        Reflect.set(window, "writes", ++writes);
        enabled = args.query.policy.enabled;
        return new Promise(() => {});
      }
      if (args.query.localCandidates && ++folders === 1) throw Error("offline");
      return {
        policy: { enabled, skip: true },
        local: { formats: [], candidates: [] },
        totals: {},
        rows: [],
        plus: "0",
        minus: "0",
        net: "0",
      };
    };
  });
  await page.goto("/");
  const box = page.locator(".otherFiles").first();
  const toggle = box.locator(".byteChoice [role=switch]");
  await expect(toggle).toBeEnabled();
  await page.evaluate(() => Reflect.get(window, "startFaults")());
  await box.getByText("변경 내역과 제외 폴더", { exact: true }).click();
  const alerts = box.getByRole("alert");
  await expect(alerts).toHaveCount(2);
  await alerts.first().getByRole("button").click();
  await expect(alerts).toHaveCount(1);
  await alerts.getByRole("button").click();
  await expect(alerts).toHaveCount(0);
  await expect(box.locator("option[value=restored]")).toHaveCount(1);
  await toggle.click();
  await expect(toggle).toBeDisabled();
  await expect
    .poll(() => page.evaluate(() => Reflect.get(window, "writes")))
    .toBe(1);
  await page.clock.fastForward(16000);
  await expect(toggle).toBeEnabled();
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  await expect(alerts).toHaveCount(1);
  await alerts.getByRole("button").click();
  await expect(alerts).toHaveCount(0);
  expect(await page.evaluate(() => Reflect.get(window, "writes"))).toBe(1);
});
