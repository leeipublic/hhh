import { expect, it } from "vitest";
import {
  hasWindow,
  noWindow,
  summary,
  output,
} from "../apps/desktop/src/recordOptions.js";
import {
  decideStart,
  filesOnlyNotice,
  resumeChoice,
  unavailableReason,
} from "../apps/desktop/src/recordingChoice.js";
import type { Unavailable } from "../apps/desktop/src/log.js";
it("waits for status, honors capability before preferences", () => {
  expect(decideStart(undefined)).toBe("wait");
  for (const mode of ["ask", "always", "never"] as const) {
    expect(decideStart({ mode, available: false })).toBe("filesOnly");
    expect(decideStart({ mode, available: true })).toBe(
      mode === "ask" ? "ask" : mode === "always" ? "include" : "filesOnly",
    );
  }
});
it("names why apps cannot be recorded, never for a capable build", () => {
  expect(unavailableReason(undefined)).toBeUndefined();
  expect(
    unavailableReason({ available: true, unavailable: null }),
  ).toBeUndefined();
  const reasons: [Unavailable | null | undefined, RegExp][] = [
    [{ code: "build_disabled" }, /빌드에는 앱 기록 기능이 포함되지 않았어요/],
    [{ code: "unsupported_arch" }, /Intel Mac/],
    [{ code: "os_unknown" }, /macOS 빌드를 확인할 수 없어/],
    [
      { code: "os_changed", built: "26B123", current: "26C5" },
      /다시 빌드하세요\. \(빌드 26B123 → 현재 26C5\)/,
    ],
    [{ code: "unsupported_platform" }, /운영체제/],
    // Hosts older than the field still explain the files-only start.
    [undefined, /이 환경에서는 앱 기록을 지원하지 않아요/],
    [null, /이 환경에서는 앱 기록을 지원하지 않아요/],
  ];
  for (const [unavailable, text] of reasons)
    expect(unavailableReason({ available: false, unavailable })).toMatch(text);
});
it("explains a saved app choice that cannot apply, except never", () => {
  const unavailable = { code: "build_disabled" } as const;
  expect(
    filesOnlyNotice({ available: false, unavailable, mode: "always" }),
  ).toMatch(/^'항상 함께 기록하기'를 적용할 수 없어 파일만 기록해요\. 이 빌드/);
  expect(
    filesOnlyNotice({ available: false, unavailable, mode: "ask" }),
  ).toMatch(/^'매번 물어보기'를/);
  expect(
    filesOnlyNotice({ available: false, unavailable, mode: "never" }),
  ).toBeUndefined();
  expect(
    filesOnlyNotice({ available: true, unavailable: null, mode: "always" }),
  ).toBeUndefined();
});
it("resumes without asking: always adds apps, ask keeps the earlier answer", () => {
  expect(resumeChoice(undefined, true)).toBeUndefined();
  for (const previous of [true, false]) {
    for (const mode of ["ask", "always", "never"] as const) {
      expect(resumeChoice({ mode, available: false }, previous)).toEqual({
        enabled: false,
        remember: false,
      });
      expect(resumeChoice({ mode, available: true }, previous)).toEqual({
        enabled: mode === "always" || (mode === "ask" && previous),
        remember: false,
      });
    }
  }
});

it("keeps window outputs independent for every combination, excluding both in batch", () => {
  const seen = new Set<string>();
  for (let flags = 0; flags < 32; flags++) {
    const o = {
      apps: !!(flags & 1),
      other: !!(flags & 2),
      files: !!(flags & 4),
      images: !!(flags & 8),
      video: !!(flags & 16),
      mode: "smart" as const,
      seconds: 2,
    };
    seen.add(summary(o));
    expect(noWindow(o)).toEqual({ ...o, images: false, video: false });
    expect(hasWindow(o)).toBe(flags >= 8);
    expect(output(o)).toBe(
      [
        "",
        "동영상 없이 화면 이미지만 남겨요.",
        "무음 동영상을 남겨요. 화면 이미지는 따로 남기지 않아요.",
        "이미지와 무음 동영상을 함께 저장해요.",
      ][flags >> 3],
    );
  }
  expect(seen.size).toBe(32);
});
