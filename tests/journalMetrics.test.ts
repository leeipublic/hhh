import { expect, test } from "vitest";
import { metricSeries, type Row } from "../apps/desktop/src/log.js";
function observation(id: number, delta?: number, gap = false): Row {
  return {
    id,
    relative: "story.docx",
    previous: id - 1,
    record: {
      observation: {
        source: "local_snapshot",
        format: "docx",
        state: id === 1 ? "baseline" : "changed",
        metrics: id === 1 ? { characters: 20 } : undefined,
        changes:
          delta != null
            ? {
                characters_added: Math.max(0, delta),
                characters_removed: Math.max(0, -delta),
              }
            : undefined,
        limits: gap ? ["gap"] : id === 1 ? ["baseline"] : ["local_comparison"],
      },
    },
  };
}
test("DOCX comparisons use the verified previous count", () => {
  const a = observation(1),
    b = observation(2, -1),
    c = observation(3, 32);
  expect(metricSeries([a, b, c], "characters")).toEqual([20, 19, 51]);
  expect(metricSeries([a, c], "characters")).toEqual([20, undefined]);
  expect(metricSeries([a, observation(2, -1, true), c], "characters")).toEqual([
    20,
    undefined,
    undefined,
  ]);
  expect(metricSeries([a, observation(2, -21)], "characters")).toEqual([
    20,
    undefined,
  ]);
});
