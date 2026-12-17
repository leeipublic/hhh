import { test, expect, type Page } from "@playwright/test";
test("independent recording, failure retry, selection and local byte report", async ({
  page,
}) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.addInitScript(() => {
    const ipc = Reflect.get(window, "__TAURI_INTERNALS__");
    const orig = ipc.invoke;
    const sessions: Record<string, any> = {};
    let retry = false;
    ipc.invoke = async (cmd: string, args: any = {}) => {
      if (cmd === "index_report")
        return {
          policy: { enabled: true, skip: true },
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
    page.getByText(/기타 파일 2개는 추적하지 못했어요/),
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
  await page.locator(".otherFiles summary").click();
  await expect(page.locator(".otherFiles")).toContainText("순증감 +256 B");
  await expect(page.locator(".changeLine")).toContainText("audio/take.wav");
  await page.setViewportSize({ width: 320, height: 480 });
  expect(
    await page
      .locator(".deskBody")
      .evaluate((e) => e.scrollWidth - e.clientWidth),
  ).toBeLessThanOrEqual(1);
});

test("indexing is distinct from recording and cancellation is scoped", async ({
  page,
}) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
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
}) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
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
}) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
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
    }) => {
      await page.addInitScript({ path: "e2e/fixtures/local.js" });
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
async function batchPage(page: Page, narrow = false) {
  if (narrow) await page.setViewportSize({ width: 390, height: 800 });
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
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
  }) => {
    const { start, dialog, sent } = await batchPage(page);
    // Escape closes only the question; the selection stays open.
    await start.click();
    await expect(dialog).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(start).toBeFocused();
    await expect(sent).not.toHaveAttribute("data-sent", /.*/);
    await start.click();
    await expect(dialog).toContainText("Folder a, Folder b");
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
}) => {
  const { start, dialog, sent } = await batchPage(page, true);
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
test("batch start answers wait while the state is stale", async ({ page }) => {
  const { start, dialog, sent } = await batchPage(page);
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
  }) => {
    const { start, dialog, sent, notice } = await batchPage(page);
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
