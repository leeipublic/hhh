import { expect, it } from "vitest";
import {
  checkedReport,
  mergeReport,
  type Report,
} from "../apps/desktop/src/changeReport.js";
it("adds exact totals and caps the latest page", () => {
  const report = (seq: number): Report => ({
    through: seq,
    after: seq - 1,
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
  expect(() => mergeReport(v, { ...report(4), after: 1 })).toThrow();
  expect(() => mergeReport(v, report(4))).toThrow();
  expect(() =>
    mergeReport(v, { ...report(3), rows: report(2).rows }),
  ).toThrow();
  expect(() => checkedReport({ ...report(1), plus: "1.5" })).toThrow();
  expect(() =>
    checkedReport({ ...report(1), totals: { changed: -1 } }),
  ).toThrow();
  expect(() =>
    checkedReport({
      ...report(1),
      rows: [{ ...report(1).rows[0], delta: "bad" }],
    }),
  ).toThrow();
  for (let i = 3; i <= 100; i++) v = mergeReport(v, report(i));
  expect(v.rows.length).toBe(51);
  expect(v.rows[0].seq).toBe(100);
  expect(v.totals.added).toBe(100);
});
