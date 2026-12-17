import { expect, it } from "vitest";
import { decideStart } from "../apps/desktop/src/recordingChoice.js";
it("waits for status, honors capability before preferences", () => {
  expect(decideStart(undefined)).toBe("wait");
  for (const mode of ["ask", "always", "never"] as const) {
    expect(decideStart({ mode, available: false })).toBe("filesOnly");
    expect(decideStart({ mode, available: true })).toBe(
      mode === "ask" ? "ask" : mode === "always" ? "include" : "filesOnly",
    );
  }
});
