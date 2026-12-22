import { afterAll, beforeAll, expect, test, vi } from "vitest";
import { readFileSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";

// Every interface slot renders this edition's interface when it is empty, with
// or without a provider. The snapshots pin that markup; it is the markup from
// before the slots existed. A test provider fills each place with neutral
// content to show where it goes. The app sources are loaded by path, so the
// root type check does not follow their JSX.
const desktop = fileURLToPath(new URL("../apps/desktop/", import.meta.url));
const need = createRequire(desktop + "package.json");
const load = (name: string): Promise<any> => import(desktop + "src/" + name);
const React: any = await import(need.resolve("react"));
const server: any = await import(need.resolve("react-dom/server"));
const h = React.createElement;
const slots = await load("slots.tsx");
const { App } = await load("App.tsx");
const { ProjectNav } = await load("ProjectPanel.tsx");
const { Preferences } = await load("Preferences.tsx");
const { WorkLog } = await load("WorkLog.tsx");
const { JournalView, Detail, SessionLine } = await load("Journal.tsx");
const { AskApps } = await load("RecordingSettings.tsx");
const { Inspection } = await load("Inspection.tsx");
const { sceneError } = await load("sceneError.ts");
const { loadAlbum, albumAction } = await load("SceneAlbum.tsx");
const { Tree } = await load("Tree.tsx");
const edits = await load("dirty.ts");

// Components read the window size and page visibility while they render.
function html(node: unknown, value?: object) {
  const g = globalThis as { window?: unknown; document?: unknown };
  g.window = { matchMedia: () => ({ matches: false }) };
  g.document = { hidden: false };
  try {
    return server.renderToStaticMarkup(
      value ? h(slots.SlotsContext, { value }, node) : node,
    );
  } finally {
    delete g.window;
    delete g.document;
  }
}
// The markup is the same without a provider and with an empty one; returns it.
function same(node: () => unknown) {
  const plain = html(node());
  expect(html(node(), {})).toBe(plain);
  return plain;
}
// A snapshot leaves out what changes with the checkout path (style module
// hashes) and the tree positions behind React's ids, numbering the ids in
// order instead.
function pin(markup: string) {
  const ids = new Map<string, number>();
  return markup
    .replace(/_R_\w+_/g, (id) => {
      if (!ids.has(id)) ids.set(id, ids.size);
      return "id" + ids.get(id);
    })
    .replace(/\b_(\w+?)_[0-9a-f]{6}\b/g, "_$1_");
}
const nothing = () => {};
// Local times in the past, so the markup does not depend on the time zone or
// the day the test runs.
const at = new Date(2020, 0, 6, 9).getTime();
const minute = 60000;
// The work log charts the last days before today, so fix today as well.
beforeAll(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date(2026, 11, 18, 12));
});
afterAll(() => {
  vi.useRealTimers();
});

test("this build loads no parts and the work area is always in view", async () => {
  expect(await slots.loadSlots()).toEqual({});
  let area: any;
  let snapshot: unknown = "unset";
  const Probe = () => {
    area = slots.useWorkArea();
    snapshot = slots.useSnapshot();
    return null;
  };
  html(h(Probe));
  expect(area.shown).toBe(true);
  expect(area.title).toBeUndefined();
  expect(area.show()).toBeUndefined();
  expect(snapshot).toBeUndefined();
});

test("copy keys keep this edition's text unless a part rewords them", () => {
  const Line = () => slots.useText()("header.storage");
  expect(same(() => h(Line))).toBe("이 기기에만 저장");
  expect(
    html(h(Line), { useCopy: () => ({ "header.storage": () => "바뀜" }) }),
  ).toBe("바뀜");
  expect(html(h(Line), { useCopy: () => ({}) })).toBe("이 기기에만 저장");
});

test("each sentence a part may reword keeps this edition's text and appears once", () => {
  const packs = ["ko", "en"].map(
    (tag) =>
      JSON.parse(readFileSync(desktop + "locales/" + tag + ".json", "utf8"))
        .messages,
  );
  const found: Record<string, string[]> = {};
  const src = desktop + "src/";
  for (const name of readdirSync(src).filter((n) => /\.tsx?$/.test(n))) {
    const file = ts.createSourceFile(
      name,
      readFileSync(src + name, "utf8"),
      ts.ScriptTarget.Latest,
      true,
      ts.ScriptKind.TSX,
    );
    const visit = (node: ts.Node) => {
      if (
        ts.isCallExpression(node) &&
        node.expression.getText() === "wording"
      ) {
        const [key] = node.arguments.map((a) =>
          ts.isStringLiteral(a) ? a.text : a.getText(),
        );
        expect(found[key], key).toBeUndefined();
        expect(node.arguments.length).toBe(1);
        found[key] = [name, ...packs.map((p) => p["slot." + key])];
      }
      ts.forEachChild(node, visit);
    };
    visit(file);
  }
  expect(found).toEqual({
    "header.storage": ["App.tsx", "이 기기에만 저장", "Stored locally"],
    "archive.summary": ["App.tsx", "앱 기록 보관함", "App record archive"],
    "import.dates": [
      "Import.tsx",
      "작업일과 연결을 수정해도 원본 파일은 그대로 유지됩니다.",
      "Editing dates or links leaves the original file unchanged.",
    ],
    "import.original": [
      "Import.tsx",
      "저장 당시의 원본 기록은 그대로 유지됩니다. 정정한 기록의 비교값은 미상으로 표시하며, 새 미리보기와 내보내기에서 제외합니다.",
      "The original record is preserved. Corrected records show unknown comparisons and are excluded from new previews and exports.",
    ],
    "inspection.excluded": [
      "Inspection.tsx",
      "이 기기에서만 확인할 수 있습니다. 내보내기에는 포함되지 않습니다.",
      "Available locally only. Excluded from exports.",
    ],
    "recording.apps": [
      "RecordingSettings.tsx",
      "화면과 창 제목, 입력한 내용은 수집하지 않아요.",
      "Screens, window titles and input contents are never collected.",
    ],
    "preferences.privacy": [
      "Preferences.tsx",
      "작업 기록은 이 기기에만 저장돼요.",
      "Records stay on this device.",
    ],
    "sessionApps.delete": [
      "SessionApps.tsx",
      "이 기기에서 해당 세션의 앱 기록을 삭제합니다.",
      "Remove this session’s app records from this device.",
    ],
    "sessionApps.deleteFailed": [
      "SessionApps.tsx",
      "삭제하지 못했습니다. 다시 시도하세요.",
      "Could not delete. Try again.",
    ],
    "journal.tools": ["Journal.tsx", "저장본 분석", "Save analysis"],
    "album.fallback": [
      "SceneAlbum.tsx",
      "처리하지 못했습니다. 파일 형식과 저장 공간을 확인하세요.",
      "Could not process. Check file type and storage.",
    ],
    "album.delete": [
      "SceneAlbum.tsx",
      "기기에서 이 장면을 삭제할까요? 이 작업은 되돌릴 수 없습니다.",
      "Permanently delete this scene from this device?",
    ],
  });
  // Every key a part may reword is used.
  const source = readFileSync(src + "slots.tsx", "utf8");
  const keys = source
    .slice(source.indexOf("export type CopyKey ="))
    .split(";")[0]
    .match(/"[\w.]+"/g)!
    .map((key) => JSON.parse(key));
  expect(Object.keys(found).sort()).toEqual([...keys].sort());
});

const panel = (view: object) => ({
  view,
  move: nothing,
  back: nothing,
  leaveProject: () => true,
  hasDraft: { current: false },
  previous: undefined,
});

test("project tabs: Explore stays current and an added tab follows it", () => {
  const nav = (view: object) => h(ProjectNav, { panel: panel(view) });
  const plain = same(() => nav({ screen: "sessions" }));
  expect(pin(plain)).toMatchSnapshot();
  expect(plain).toContain('aria-current="page"');
  expect(plain.indexOf("탐색")).toBeGreaterThan(plain.indexOf("기록"));
  const added = html(nav({ screen: "sessions" }), {
    ProjectNav: () => h("button", { id: "added" }, "더"),
  });
  expect(added).toBe(
    plain.replace(
      "탐색</button>",
      '탐색</button><button id="added">더</button>',
    ),
  );
  // An added screen is current in its own tab, not under Explore.
  expect(html(nav({ screen: "extra" }), {})).not.toContain("aria-current");
});

const journal = {
  active: {},
  settings: { enabled: false, resume: true, minutes: 5 },
  revision: 1,
  error: false,
  supported: true,
};
const data = { projects: [], apps: [], autostart: false, journal };

test("settings: pages, the privacy start page and added pages before About", async () => {
  const { locales, catalog } = await load("generated/locales.ts");
  // Verify the entire generated tail, then compare the original bilingual snapshot.
  const additional = locales
    .slice(2)
    .map((tag: string) =>
      html(h("option", { value: tag, lang: tag }, catalog[tag].name)),
    )
    .join("");
  function originalOptions(markup: string) {
    const english = '<option value="en" lang="en">English</option>';
    if (!markup.includes(english)) return markup;
    expect(markup).toContain(english + additional + "</select>");
    return markup.replace(english + additional, english);
  }
  const prefs = (extra: object = {}) =>
    h(Preferences, {
      scopePage: false,
      journal,
      act: nothing,
      data,
      offline: false,
      busy: false,
      value: "",
      onChange: nothing,
      close: nothing,
      error: "",
      ...extra,
    });
  expect(pin(originalOptions(same(() => prefs())))).toMatchSnapshot();
  const privacy = same(() => prefs({ privacy: true }));
  expect(pin(originalOptions(privacy))).toMatchSnapshot();
  expect(privacy).toContain("<h3>개인정보</h3>");
  expect(privacy).toContain("작업 기록은 이 기기에만 저장돼요.");
  expect(
    html(prefs({ privacy: true }), {
      useCopy: () => ({ "preferences.privacy": () => "다른 문장" }),
    }),
  ).toBe(privacy.replace("작업 기록은 이 기기에만 저장돼요.", "다른 문장"));
  const Page = () => h("p", { id: "added" }, "추가 내용");
  // A part decides its pages from the snapshot the dialog shows.
  const seen: unknown[] = [];
  const withPage = html(prefs({ privacy: true }), {
    preferencePages: (snapshot: unknown) => {
      seen.push(snapshot);
      return [{ label: () => "추가", icon: "person", Page }];
    },
  });
  expect(seen.length).toBeGreaterThan(0);
  expect(seen.every((snapshot) => snapshot === data)).toBe(true);
  const names = [...withPage.matchAll(/<\/svg>([^<]+)<\/button>/g)].map(
    ([, name]) => name,
  );
  expect(names).toEqual([
    "일반",
    "작업 기록",
    "앱 활동",
    "개인정보",
    "저장 공간",
    "추가",
    "앱 정보",
  ]);
  expect(withPage).not.toContain("추가 내용");
  // Without pages for this snapshot the dialog is unchanged.
  expect(
    html(prefs({ privacy: true }), { preferencePages: () => undefined }),
  ).toBe(privacy);
  expect(html(prefs({ privacy: true }), { preferencePages: () => [] })).toBe(
    privacy,
  );
});

const entry = (id: number) => ({
  id,
  relative: "원고/a.docx",
  record: {
    observed_at: "2020-01-06T09:00:00+09:00",
    observation: {
      source: "local_snapshot",
      state: "changed",
      changes: { characters_added: id, characters_removed: 0 },
    },
  },
});
const project = {
  id: "p",
  name: "프로젝트",
  tracking: false,
  error: null,
  rows: [entry(1), entry(2)],
  pending: 0,
};

test("work log: status line, row note and action, and content after entries", () => {
  const log = () =>
    h(WorkLog, {
      inspection: false,
      positions: new Map(),
      project,
      path: "",
      past: false,
      save: nothing,
      navigate: nothing,
    });
  const plain = same(log);
  expect(pin(plain)).toMatchSnapshot();
  expect(plain).toContain("기기 저장 전용");
  const filled = html(log(), {
    useWorkLog: () => ({
      status: "다른 상태",
      note: (row: { id: number }) => h("small", { className: "added" }, row.id),
      action: (row: { id: number }) =>
        h("button", { "data-action": "added" }, row.id),
      after: h("aside", { id: "after" }),
    }),
  });
  expect(filled).toContain("다른 상태");
  expect(filled).not.toContain("기기 저장 전용");
  expect(filled.match(/class="added"/g)).toHaveLength(2);
  expect(filled.match(/data-action="added"/g)).toHaveLength(2);
  expect(filled.indexOf('data-action="added"')).toBeLessThan(
    filled.indexOf('data-action="save"'),
  );
  expect(filled).toContain('<aside id="after"></aside>');
  // Without those parts the rest of the log is unchanged.
  expect(html(log(), { useWorkLog: () => ({}) })).toBe(plain);
});

// Store the same local instant as UTC for both views.
const localRows = project.rows.map((row) => ({
  ...row,
  record: { ...row.record, observed_at: new Date(at).toISOString() },
}));
const localProject = { ...project, rows: localRows };

test("journal: an added screen replaces the view, others render as before", () => {
  const view = (screen: object) =>
    h(JournalView, {
      j: journal,
      p: localProject,
      panel: panel(screen),
      scenes: false,
      importButton: null,
      openImport: nothing,
      view: nothing,
      path: "",
      past: false,
      showRows: false,
      act: nothing,
      stale: false,
      children: () => null,
    });
  expect(same(() => view({ screen: "extra" }))).toBe("");
  const loading = same(() => view({ screen: "sessions" }));
  expect(loading).toContain("기록 불러오는 중");
  let seen: any;
  const useJournal = (place: any) => {
    seen = place;
    return place.panel.view.screen === "extra"
      ? { screen: h("section", { id: "added" }) }
      : {};
  };
  expect(html(view({ screen: "extra" }), { useJournal })).toBe(
    '<section id="added"></section>',
  );
  expect(seen.project).toBe(localProject);
  expect(seen.sessions).toEqual([]);
  expect(html(view({ screen: "sessions" }), { useJournal })).toBe(loading);
  // A file opened from the journal passes the detail parts to its view.
  const file = same(() => view({ screen: "file", file: 2 }));
  expect(pin(file)).toMatchSnapshot();
  const detail = (place: any) => {
    seen = place;
    return { file: h("i", { id: "file" }) };
  };
  const filled = html(view({ screen: "file", file: 2 }), {
    useJournal: () => ({ detail }),
  });
  expect(seen.versions.map((r: { id: number }) => r.id)).toEqual([2]);
  expect(filled.replace('<i id="file"></i>', "")).toBe(file);
  expect(filled).toContain('<i id="file"></i>');
});

const session = {
  id: "s",
  project: "p",
  title: "",
  state: "ended",
  parts: [
    { at, to: at + 30 * minute, kind: "running" },
    { at: at + 30 * minute, to: at + 35 * minute, kind: "manual" },
    { at: at + 35 * minute, to: at + 60 * minute, kind: "running" },
  ],
  rows: [1, 2],
  captures: [],
  apps: false,
};

test("listed sessions: state, saves and breaks, with a note between", () => {
  const line = (s: object, note?: unknown) => html(h(SessionLine, { s, note }));
  expect(line(session)).toBe("<small>저장 2건 · 휴식 5분 0초</small>");
  expect(line({ ...session, title: "초안", parts: [session.parts[0]] })).toBe(
    "<small>09:00 · 저장 2건</small>",
  );
  expect(line({ ...session, state: "recovered" })).toBe(
    "<small>중단된 기록 · 저장 2건 · 휴식 5분 0초</small>",
  );
  expect(line(session, h("i", null, "메모 "))).toBe(
    "<small>저장 2건<i>메모 </i> · 휴식 5분 0초</small>",
  );
});

test("session details: the done button and added parts in their places", () => {
  const rows = localRows;
  const detail = (extra: object = {}) =>
    h(Detail, {
      panel: panel({ screen: "result", session: "s", finished: true }),
      pending: 0,
      s: session,
      rows,
      byRow: new Map(),
      go: nothing,
      back: nothing,
      act: nothing,
      stale: false,
      ...extra,
    });
  const plain = same(detail);
  expect(pin(plain)).toMatchSnapshot();
  expect(plain).toContain('<button class="solid">완료</button>');
  expect(html(detail({ parts: () => ({}) }))).toBe(plain);
  let seen: any;
  const filled = html(
    detail({
      parts: (place: any) => {
        seen = place;
        return {
          done: { label: "다음에", solid: false },
          actions: h("i", { id: "actions" }),
          summary: h("i", { id: "summary" }),
          strip: h("i", { id: "strip" }),
        };
      },
    }),
  );
  expect(seen.finished).toBe(true);
  expect(seen.session).toBe(session);
  expect(seen.versions.map((r: { id: number }) => r.id)).toEqual([1, 2]);
  expect(filled).toContain('<button class="border">다음에</button>');
  const order = ["actions", "summaryLine", "summary", "strip", 'role="status"'];
  const places = order.map((mark) => filled.indexOf(mark));
  expect(places.every((n) => n > 0)).toBe(true);
  expect([...places].sort((a, b) => a - b)).toEqual(places);
  // Without parts the same markup, apart from the button, is unchanged.
  expect(
    filled
      .replace(
        '<button class="border">다음에</button>',
        '<button class="solid">완료</button>',
      )
      .replace(/<i id="\w+"><\/i>/g, ""),
  ).toBe(plain);
  // A file shows its added part below the chart.
  const file = (parts?: unknown) =>
    h(Detail, {
      panel: panel({ screen: "file", file: 2 }),
      pending: 0,
      row: rows[1],
      rows,
      byRow: new Map(),
      go: nothing,
      back: nothing,
      act: nothing,
      stale: false,
      parts,
    });
  const plainFile = same(() => file());
  expect(html(file(() => ({ file: h("i", { id: "file" }) })))).toContain(
    '<i id="file"></i>',
  );
  expect(html(file(() => ({})))).toBe(plainFile);
});

const local = { projects: [project], apps: [], autostart: false };
const frame = (snapshot: object, value?: object, area?: object) => {
  const app = h(App, { snapshot });
  return html(
    area ? h(slots.WorkAreaContext, { value: area }, app) : app,
    value,
  );
};
// A neutral part that shows what it was given.
const mark =
  (id: string) =>
  ({ data }: { data: { projects: unknown[] } }) =>
    h("i", { id, "data-projects": data.projects.length });
const unmark = (markup: string) =>
  markup.replace(/<i id="\w+"( data-projects="\d+")?><\/i>/g, "");

test("app frame: unchanged without parts, in both layouts", () => {
  const plain = frame(local);
  expect(frame(local, {})).toBe(plain);
  expect(pin(plain)).toMatchSnapshot();
  const withJournal = frame({ ...local, journal });
  expect(frame({ ...local, journal }, {})).toBe(withJournal);
  expect(pin(withJournal)).toMatchSnapshot();
  expect(withJournal).toContain('class="identity"');
  expect(withJournal).not.toContain("backMenu");
  expect(withJournal).toContain("<main>");
});

test("app frame: parts in their places and the work log view", () => {
  const plain = frame(local);
  let view: unknown;
  const placed = {
    AppTop: mark("top"),
    AppBody: mark("body"),
    RailTop: () =>
      h("i", {
        id: "rail",
        "data-projects": slots.useSnapshot().projects.length,
      }),
  };
  // Removing the marks gives back the frame without parts.
  expect(unmark(frame(local, placed))).toBe(plain);
  const filled = frame(local, {
    ...placed,
    workView: (next: unknown, log: { project: typeof project }) => {
      view = next;
      return {
        ...log,
        project: { ...log.project, rows: log.project.rows.slice(0, 1) },
      };
    },
  });
  expect(filled).toMatch(
    /^<div class="appRoot"><i id="top" data-projects="1">/,
  );
  const at = (text: string) => filled.indexOf(text);
  expect(at('<i id="body" data-projects="1">')).toBeGreaterThan(
    at('<i id="top"'),
  );
  expect(at('<i id="body"')).toBeLessThan(at('<div class="studio">'));
  expect(at('<i id="rail" data-projects="1">')).toBeGreaterThan(
    at('class="spread"'),
  );
  expect(at('<i id="rail"')).toBeLessThan(at('<nav class="tree"'));
  // The work log shows the rows the view gives it.
  expect(view).toEqual({ screen: "record" });
  expect(plain.match(/data-action="save"/g)).toHaveLength(2);
  expect(filled.match(/data-action="save"/g)).toHaveLength(1);
});

test("app frame: the rail end, album screens and a hidden work area", () => {
  const withJournal = { ...local, journal };
  const plain = frame(withJournal);
  let open: unknown;
  const end = frame(withJournal, {
    RailEnd: (place: { openSettings: unknown; data: { projects: [] } }) => {
      open = place.openSettings;
      return mark("end")(place);
    },
  });
  expect(open).toBeTypeOf("function");
  expect(end).not.toContain('class="identity"');
  expect(end).toContain('<i id="end" data-projects="1"></i>');
  // The scene album shows on its own screen and on the screens added to it.
  const scenes = { ...withJournal, scenes: true };
  const album = frame(scenes);
  const shown = frame(scenes, { albumViews: ["record"] });
  expect(album).not.toBe(shown);
  expect(album.match(/<div hidden="">/g)).toHaveLength(1);
  expect(album).toContain('<div hidden=""></div></article>');
  expect(shown).toBe(album.replace('<div hidden="">', "<div>"));
  // Out of view, the work area stays in the page but is hidden; the rail
  // offers a way back on narrow windows. Without the journal there is no rail.
  const away = { shown: false, show: nothing };
  const hidden = frame(withJournal, {}, away);
  expect(hidden).toContain("<main hidden=");
  expect(hidden).toContain('class="mobile backMenu"');
  expect(plain).not.toContain("<main hidden=");
  expect(frame(local, {}, away)).not.toContain('class="studio"');
});

test("app frame: every part can bring a project into view", () => {
  const seen: { showProject?: unknown }[] = [];
  const keep = (place: { showProject?: unknown }) => {
    seen.push(place);
    return null;
  };
  const withJournal = { ...local, journal };
  const plain = frame(withJournal);
  const shown: unknown[] = [];
  const area = { shown: false, show: () => shown.push("shown") };
  expect(
    frame(
      withJournal,
      { AppTop: keep, AppBody: keep, RailTop: keep, RailEnd: keep },
      area,
    ),
  ).not.toContain("<i ");
  expect(seen).toHaveLength(4);
  expect(seen.every((p) => typeof p.showProject === "function")).toBe(true);
  // An unknown project changes nothing, not even the work area.
  (seen[0]!.showProject as (id: string) => void)("missing");
  expect(shown).toEqual([]);
  // A known one brings the work area back first. The panel reads the focus
  // when it moves, so give it a page without one.
  const g = globalThis as { document?: unknown; HTMLElement?: unknown };
  g.document = { activeElement: null };
  g.HTMLElement = class {};
  try {
    (seen[0]!.showProject as (id: string) => void)("p");
  } finally {
    delete g.document;
    delete g.HTMLElement;
  }
  expect(shown).toEqual(["shown"]);
  expect(frame(withJournal, {})).toBe(plain);
});

test("app frame: a project badge follows the name in the list and the title", () => {
  const plain = frame(local);
  const badge = '<i id="badge" data-project="p"></i>';
  const projectBadge = (id: string) =>
    h("i", { id: "badge", "data-project": id });
  const filled = frame(local, { projectBadge });
  expect(filled.split(badge)).toHaveLength(3);
  expect(filled.replaceAll(badge, "")).toBe(plain);
  const at = (text: string) => filled.indexOf(text);
  expect(at(badge)).toBeGreaterThan(at('<div class="folder row"'));
  expect(at(badge)).toBeLessThan(at("<main"));
  expect(filled.lastIndexOf(badge)).toBeGreaterThan(at("</h1>"));
  // A row in selection mode keeps its checkbox label and shows the badge
  // after it.
  const row = (value?: object) =>
    html(
      h(Tree, {
        tick: h("input", { type: "checkbox" }),
        project,
        refresh: 0,
        active: false,
        past: false,
        selected: "",
        onSelect: nothing,
      }),
      value,
    );
  const ticked = row({ projectBadge });
  expect(ticked.replace(badge, "")).toBe(row());
  expect(ticked).toContain("</label>" + badge);
});

test("unsaved edits: screens report them and nothing holds edits off here", () => {
  expect(edits.hasUnsavedEdits()).toEqual({ count: 0 });
  let unsaved = true;
  const untrack = edits.trackEdits(() => unsaved);
  const other = edits.trackEdits(() => true);
  expect(edits.hasUnsavedEdits()).toEqual({ count: 2 });
  unsaved = false;
  expect(edits.hasUnsavedEdits()).toEqual({ count: 1 });
  untrack();
  other();
  expect(edits.hasUnsavedEdits()).toEqual({ count: 0 });
  // Holding edits off makes the work area inert until it is let go.
  const plain = frame(local);
  expect(plain).not.toContain("inert");
  edits.freezeEdits(true);
  try {
    expect(frame(local)).toBe(plain.replace("<main>", '<main inert="">'));
  } finally {
    edits.freezeEdits(false);
  }
  expect(frame(local)).toBe(plain);
});

test("dialogs keep their local notices unless a part rewords them", () => {
  const ask = () => h(AskApps, { choose: nothing });
  const plain = same(ask);
  expect(pin(plain)).toMatchSnapshot();
  expect(plain).toContain("입력한 내용은 수집하지 않아요.");
  expect(
    html(ask(), { useCopy: () => ({ "recording.apps": () => "다른 안내" }) }),
  ).toContain("다른 안내");
  const inspect = () =>
    h(Inspection, {
      request: new Promise(nothing),
      referencesCurrent: false,
      filename: "a.docx",
      close: nothing,
    });
  const inspection = same(inspect);
  expect(pin(inspection)).toMatchSnapshot();
  expect(inspection).toContain("내보내기에는 포함되지 않습니다.");
});

test("scene errors: local codes win and added codes are translated", () => {
  const more = {
    added_code: () => "추가 오류",
    key_missing: () => "x",
  };
  expect(sceneError("added_code")).toBeUndefined();
  expect(sceneError("added_code", more)).toBe("추가 오류");
  expect(sceneError("key_missing", more)).toBe(sceneError("key_missing"));
  expect(sceneError("other", more)).toBeUndefined();
});

test("scene album errors: a part gives codes for the snapshot and the failed step", () => {
  // Renders inside the app frame's providers and returns the album's lookup.
  const lookup = (value?: object, snapshot?: object) => {
    let failure: any;
    const Probe = () => {
      failure = slots.useSceneError();
      return null;
    };
    const node = snapshot
      ? h(slots.SnapshotContext, { value: snapshot }, h(Probe))
      : h(Probe);
    html(node, value);
    return failure as (error: unknown, step: string) => string | undefined;
  };
  // Without a part only this edition's codes have text, for either step.
  for (const failure of [lookup(), lookup({}, data), lookup({})]) {
    for (const step of ["load", "action"]) {
      expect(failure("key_missing", step)).toBe(sceneError("key_missing"));
      expect(failure("added_code", step)).toBeUndefined();
    }
  }
  const seen: unknown[][] = [];
  const sceneErrors = (snapshot: unknown, step: string) => {
    seen.push([snapshot, step]);
    return step === "load"
      ? { added_code: () => "불러오기 오류" }
      : {
          added_code: () => "작업 오류",
          action_code: () => "다른 작업 오류",
          key_missing: () => "x",
        };
  };
  const failure = lookup({ sceneErrors }, data);
  expect(seen).toEqual([]);
  expect(failure("added_code", "load")).toBe("불러오기 오류");
  expect(failure("action_code", "load")).toBeUndefined();
  expect(failure("added_code", "action")).toBe("작업 오류");
  expect(failure("action_code", "action")).toBe("다른 작업 오류");
  expect(failure("key_missing", "action")).toBe(sceneError("key_missing"));
  expect(seen.map(([, step]) => step)).toEqual([
    "load",
    "load",
    "action",
    "action",
    "action",
  ]);
  expect(seen.every(([snapshot]) => snapshot === data)).toBe(true);
  // A part may add nothing for a snapshot.
  expect(
    lookup({ sceneErrors: () => undefined }, data)("added_code", "load"),
  ).toBeUndefined();
  // Outside the app frame there is no snapshot, so no part is asked.
  seen.length = 0;
  expect(lookup({ sceneErrors })("added_code", "load")).toBeUndefined();
  expect(seen).toEqual([]);
});

test("scene album: a failed load asks for load codes and a failed action for action codes", async () => {
  let failure: any, wording: any;
  const Probe = () => {
    failure = slots.useSceneError();
    wording = slots.useText();
    return null;
  };
  const steps: unknown[] = [];
  const sceneErrors = (_: unknown, step: string) => {
    steps.push(step);
    return step === "load"
      ? { added_code: () => "불러오기 오류" }
      : { added_code: () => "작업 오류" };
  };
  html(h(slots.SnapshotContext, { value: data }, h(Probe)), { sceneErrors });
  const fail = (code: string) => () => Promise.reject(code);
  expect(await loadAlbum(fail("added_code"), failure)).toEqual({
    error: "불러오기 오류",
  });
  expect(steps).toEqual(["load"]);
  expect(await albumAction(fail("added_code"), failure, wording)).toBe(
    "작업 오류",
  );
  expect(steps).toEqual(["load", "action"]);
  // An unknown code falls back to each step's general text.
  const load = await loadAlbum(fail("other"), failure);
  expect(load.error).toContain("장면 저장소 초기화에 실패했습니다.");
  expect(await albumAction(fail("other"), failure, wording)).toBe(
    "처리하지 못했습니다. 파일 형식과 저장 공간을 확인하세요.",
  );
  // A step that works asks for no text.
  steps.length = 0;
  const album = { items: [], enabled: true, warning: null };
  expect(await loadAlbum(async () => album, failure)).toEqual({ album });
  expect(await albumAction(async () => {}, failure, wording)).toBe("");
  expect(steps).toEqual([]);
});

test("only versioned completed timelapses offer an optional result action", async () => {
  const { Timelapse } = await load("Timelapse.tsx");
  const place = panel({ screen: "result", session: "sessionA" });
  const base = { seconds: 15, layout: "single", state: "ready" };
  const node = () =>
    h(Timelapse, {
      panel: place,
      project: "projectA",
      session: "sessionA",
      tracks: [],
      renders: [
        { ...base, job: "one", version: "7" },
        { ...base, job: "two", state: "rendering" },
        { ...base, job: "three" },
      ],
      changed: nothing,
      seek: nothing,
    });
  expect(same(node)).not.toContain("result-action");
  const action = vi.fn(() => h("button", null, "result-action"));
  expect(html(node(), { TimelapseAction: action })).toContain("result-action");
  expect(action).toHaveBeenCalledTimes(1);
  expect(action.mock.calls[0]).toContainEqual({
    panel: place,
    project: "projectA",
    session: "sessionA",
    job: "one",
    version: "7",
  });
});
