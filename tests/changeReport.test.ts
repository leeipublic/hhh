import { expect, it } from "vitest";
import { mergeReport, type Report } from "../apps/desktop/src/changeReport.js";
it("adds exact totals and caps the latest page", () => {
  const report = (seq: number): Report => ({
    through: seq,
    mode: "delta",
    policy: { enabled: true, skip: false },
    rows: [
      {
        seq,
        path: "x",
        kind: "added",
        at: 0,
        before: null,
        after: null,
        delta: null,
      },
    ],
    totals: { added: 1 },
    net: "9007199254740993",
    plus: "9007199254740993",
    minus: "0",
  });
  let v = mergeReport(report(1), report(2));
  expect(v.net).toBe("18014398509481986");
  expect(mergeReport(v, report(2))).toEqual(v);
  for (let i = 3; i <= 100; i++) v = mergeReport(v, report(i));
  expect(v.rows.length).toBe(51);
  expect(v.rows[0].seq).toBe(100);
  expect(v.totals.added).toBe(100);
});
