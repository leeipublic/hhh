import { expect, test } from "vitest";
import { unionMs } from "../apps/desktop/src/log.js";
import type { Session } from "../apps/desktop/src/log.js";
test("combined time removes pauses and overlapping minutes", () => {
  const s = (at: number, to: number) =>
    ({
      parts: [
        { kind: "running", at, to },
        { kind: "manual", at: to, to: to + 40 },
      ],
    }) as Session;
  expect(unionMs([s(0, 60), s(30, 90)])).toBe(90);
});
