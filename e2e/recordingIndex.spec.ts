import { test, expect } from "@playwright/test";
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
