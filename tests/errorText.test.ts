import { expect, test } from "vitest";
import { readFileSync } from "node:fs";
import { selectLanguage } from "../apps/desktop/src/i18n.js";
import {
  indexFailureHint,
  indexGuidance,
  message,
  moreUnreadable,
  splitFailure,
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

test("a failed split names the cause it can and keeps the old sentence otherwise", () => {
  try {
    selectLanguage("ko");
    const again = " 다시 시도하려면 폴더를 다시 선택하세요.";
    expect(splitFailure("storage")).toBe(
      "저장 위치의 권한과 여유 공간을 확인하세요." + again,
    );
    expect(splitFailure("full")).toBe(splitFailure("storage"));
    expect(splitFailure("busy")).toBe(
      "상위 프로젝트의 기록·가져오기·색인이 끝나고 오류가 없는지 확인한 뒤 폴더를 다시 선택하세요.",
    );
    for (const code of ["read", "unstable"])
      expect(splitFailure(code)).toBe(message("unreadable") + again);
    for (const code of ["watch", "incomplete", "locked"])
      expect(splitFailure(code)).toBe(message(code) + again);
    for (const code of ["nested_root", "network_folder", "outside_scope"])
      expect(splitFailure(code)).toBe(message(code));
    for (const code of [
      "stale",
      "root_changed",
      "root_mismatch",
      "index",
      "encode",
      "constructor",
      "toString",
      7,
    ])
      expect(splitFailure(code)).toBe(
        "분리 상태를 확인하고 폴더를 다시 선택해 주세요.",
      );
    selectLanguage("en");
    expect(splitFailure("storage")).toBe(
      "Check write permissions and free space. To try again, select the folder again.",
    );
    expect(splitFailure("busy")).toBe(
      "Make sure the parent project has finished recording, importing, and indexing and shows no error, then select the folder again.",
    );
    expect(splitFailure("unopenable")).toBe(
      indexGuidance("unopenable") + " To try again, select the folder again.",
    );
    expect(splitFailure("nested_root")).toBe(message("nested_root"));
    expect(splitFailure(undefined)).toBe(
      "Check the projects and select the folder again.",
    );
  } finally {
    selectLanguage("ko");
  }
});
