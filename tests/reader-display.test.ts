import { expect, test } from "vitest";
import formats from "../contracts/formats.json" with { type: "json" };
import { summary } from "../apps/desktop/src/log.js";

// Every change unit a shipped reader can report has a desktop label. A format
// without change units falls back to "파일 변경".
const expected: Record<string, string> = {
  docx: "본문 1자 추가 · 1자 삭제",
  hwpx: "본문 1자 추가 · 1자 삭제",
  xlsx: "워크시트 +1개",
  pptx: "슬라이드 +1개",
  psd: "레이어 +1개 · 마스크 동일",
  kra: "합성 이미지 동일",
  tscn: "노드 +1개",
};

test("each shipped change unit renders on the desktop", () => {
  const entries = Object.entries(formats);
  expect(entries).toHaveLength(13);
  expect(formats).not.toHaveProperty("xhhtest");
  for (const [format, fields] of entries) {
    // One unit of every numeric change, and no change for every flag.
    const changes =
      "changes" in fields
        ? Object.fromEntries(
            Object.entries(fields.changes).map(([key, unit]) => [
              key,
              unit === "flag" ? false : 1,
            ]),
          )
        : undefined;
    if (!changes) expect(fields).toEqual({});
    const text = summary({
      id: 1,
      relative: `sample.${format}`,
      record: {
        observation: {
          format,
          state: "changed",
          source: "local_snapshot",
          changes,
        },
      },
    });
    expect(text, format).toBe(expected[format] ?? "파일 변경");
  }
});
