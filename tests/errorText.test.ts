import { expect, test } from "vitest";
import { readFileSync } from "node:fs";
import { selectLanguage } from "../apps/desktop/src/i18n.js";
import {
  indexFailureHint,
  indexGuidance,
  message,
  moreUnreadable,
  unreadableNotice,
} from "../apps/desktop/src/errorText.js";

const codes = [
  "folder_unavailable",
  "unopenable",
  "network_folder",
  "index",
  "encode",
];

test("index codes have their own guidance in both languages", () => {
  try {
    for (const language of ["ko", "en"] as const) {
      selectLanguage(language);
      for (const code of codes) {
        const text = indexGuidance(code);
        expect(text, code).toBeTruthy();
        // The card and the banner read the same sentence.
        expect(message(code)).toBe(text);
        expect(indexFailureHint(code)).toBe(text);
      }
      // "encode" is internal and reads like a stopped index.
      expect(indexGuidance("encode")).toBe(indexGuidance("index"));
      expect(indexGuidance("unavailable")).toBeUndefined();
      expect(indexGuidance("constructor")).toBeUndefined();
    }
    selectLanguage("ko");
    expect(indexGuidance("network_folder")).toBe(
      "네트워크 폴더는 기록할 수 없습니다. 이 기기의 폴더를 선택하세요.",
    );
    // Files still being changed are reported as "locked" or "unstable".
    for (const code of [...codes, "unavailable", "locked", "other"])
      expect(indexFailureHint(code)).not.toMatch(/변경 중인 파일/);
    expect(unreadableNotice(2)).toBe(
      "지원 파일 2개를 열지 못했어요. 나머지 파일은 계속 기록돼요.",
    );
    expect(unreadableNotice(2, true)).toBe("지원 파일 2개를 열지 못했어요.");
    expect(moreUnreadable(5, 3)).toBe("외 2개");
    selectLanguage("en");
    expect(indexGuidance("index")).toBe(
      "Indexing stopped. Open Changes and excluded folders and use Rebuild index.",
    );
    expect(unreadableNotice(1)).toBe(
      "Couldn’t open 1 supported file. Other files are still recorded.",
    );
    expect(message("not_a_code")).toBe(
      "Could not complete the operation. Check folder access and try again.",
    );
  } finally {
    selectLanguage("ko");
  }
});

test("the shared error text imports only the language module and no network code", () => {
  const source = readFileSync(
    new URL("../apps/desktop/src/errorText.ts", import.meta.url),
    "utf8",
  );
  const imports = [...source.matchAll(/^import .* from "([^"]+)";$/gm)].map(
    (m) => m[1],
  );
  expect(imports).toEqual(["./i18n.js"]);
  expect(source).not.toMatch(
    /\bfetch\b|XMLHttpRequest|WebSocket|https?:\/\/|hhh\.zone|@tauri-apps/,
  );
});
