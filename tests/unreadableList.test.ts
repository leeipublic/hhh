import { expect, test } from "vitest";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

// The project card lists at most three supported files that could not be
// opened, then the rest as a count (decision 4.8). The app sources are loaded
// by path, so the root type check does not follow their JSX.
const desktop = fileURLToPath(new URL("../apps/desktop/", import.meta.url));
const need = createRequire(desktop + "package.json");
const load = (name: string): Promise<any> => import(desktop + "src/" + name);
const React: any = await import(need.resolve("react"));
const server: any = await import(need.resolve("react-dom/server"));
const { App } = await load("App.tsx");
const { selectLanguage } = await load("i18n.ts");

const journal = {
  active: {},
  settings: { enabled: false, resume: true, minutes: 5 },
  revision: 1,
  error: false,
  supported: true,
};
// The engine sends at most three paths. Five are given here to check that
// the card does not rely on that.
const paths = ["a/1.docx", "b.psd", "c.hwpx", "d.docx", "e.docx"];

// The unreadable notice of the project card: its text before the list, and
// the list items. Undefined when the card shows no notice.
function notice(unreadable: number, failed = false) {
  const project = {
    id: "p",
    name: "Project",
    tracking: false,
    error: failed ? "unopenable" : null,
    rows: [],
    pending: 0,
    index: { state: failed ? "failed" : "ready", ticket: null, remaining: 0 },
    inventory: {
      scanning: false,
      pending: false,
      incomplete: false,
      skipped: 0,
      byteTrackedSkipped: 0,
      unreadable,
      unreadablePaths: paths.slice(0, unreadable),
      counts: { candidates: 6, checked: 9, formats: ["DOCX"] },
    },
  };
  const g = globalThis as { window?: unknown; document?: unknown };
  g.window = { matchMedia: () => ({ matches: false }) };
  g.document = { hidden: false };
  let markup: string;
  try {
    markup = server.renderToStaticMarkup(
      React.createElement(App, {
        snapshot: { projects: [project], apps: [], autostart: false, journal },
      }),
    );
  } finally {
    delete g.window;
    delete g.document;
  }
  const found = markup.match(
    /<div class="indexNotice unreadableNotice" role="status">(.*?)<\/div>/,
  );
  if (!found) return undefined;
  const [text] = found[1].split("<ul");
  const items = [...found[1].matchAll(/<li>(.*?)<\/li>/g)].map((m) => m[1]);
  return { text, items };
}

const listed = ["a/1.docx", "b.psd", "c.hwpx"];
const cases = {
  ko: [
    [
      1,
      "지원 파일 1개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
      ["a/1.docx"],
    ],
    [3, "지원 파일 3개를 열지 못했어요. 나머지 파일은 계속 기록돼요.", listed],
    [
      4,
      "지원 파일 4개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
      [...listed, "외 1개"],
    ],
    [
      12345,
      "지원 파일 12,345개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
      [...listed, "외 12,342개"],
    ],
  ],
  en: [
    [
      1,
      "Couldn’t open 1 supported file. Other files are still recorded.",
      ["a/1.docx"],
    ],
    [
      3,
      "Couldn’t open 3 supported files. Other files are still recorded.",
      listed,
    ],
    [
      4,
      "Couldn’t open 4 supported files. Other files are still recorded.",
      [...listed, "and 1 more"],
    ],
    [
      12345,
      "Couldn’t open 12,345 supported files. Other files are still recorded.",
      [...listed, "and 12,342 more"],
    ],
  ],
} as Record<"ko" | "en", [number, string, string[]][]>;

for (const language of ["ko", "en"] as const)
  test(`unreadable files: at most three paths, then the rest as a count (${language})`, () => {
    try {
      selectLanguage(language);
      expect(notice(0)).toBeUndefined();
      expect(notice(0, true)).toBeUndefined();
      for (const [count, text, items] of cases[language]) {
        expect(notice(count), String(count)).toEqual({ text, items });
        // A failed check lists the same paths without claiming that the
        // rest is still recorded.
        const failed = notice(count, true);
        expect(failed?.items, String(count)).toEqual(items);
        expect(failed?.text, String(count)).toBe(text.split(/(?<=\.) /)[0]);
      }
    } finally {
      selectLanguage("ko");
    }
  });
