import { expect, test } from "vitest";
import {
  linkedDays,
  formatChange,
  activity,
  createSummaryReader,
} from "../apps/desktop/src/workSummary.js";
import type { Row } from "../apps/desktop/src/log.js";

function text(id: number, delta: number, epoch = 1): Row {
  return {
    id,
    previous: id === 1 ? null : id - 1,
    epoch,
    relative: "work/plan.docx",
    record: {
      analyzer: { id: "hhh.docx", version: "1.0.0" },
      observed_at: "2026-12-14T09:4" + id + ":17.123456789+07:00",
      observation: {
        format: "docx",
        state: id === 1 ? "baseline" : "changed",
        source: "local_snapshot",
        limits: id === 1 ? ["baseline"] : ["local_comparison"],
        changes:
          id === 1
            ? undefined
            : {
                characters_added: Math.max(delta, 0),
                characters_removed: Math.max(-delta, 0),
              },
      },
    },
  };
}
const base = text(1, 0);
const a = text(2, 8);
const b = text(3, -8);
test("live encrypted parent chain supports rollback, while legacy and forked inputs stay individual", () => {
  const day = linkedDays([b, base, a], "p")[0];
  expect(day.groups.map((g) => g.ids)).toEqual([[1], [2, 3]]);
  expect(day.changedFiles).toBe(1);
  expect(day.total).toEqual({ added: 8, removed: 8, net: 0 });
  for (const replacement of [
    { ...b, epoch: undefined },
    { ...b, previous: undefined },
    { ...b, previous: 1 },
    { ...b, previous: 999 },
    { ...b, relative: "work/other.docx" },
    {
      ...b,
      record: { ...b.record, analyzer: { id: "hhh.docx", version: "1.1.0" } },
    },
  ]) {
    const changed = linkedDays([base, a, replacement], "p")[0];
    expect(changed.groups).toHaveLength(3);
    expect(changed.total).toBeNull();
  }
});
test("a read gap, unknown basis or changed tracking generation separates groups", () => {
  const after = text(4, 2);
  for (const limit of [
    "format_unconfirmed",
    "gap",
    "limited",
    "damaged",
    "missing_basis",
  ]) {
    const partial = structuredClone(b);
    partial.record.observation.limits!.push(limit);
    expect(
      linkedDays([base, a, partial, after], "p")[0].groups.map((g) => g.ids),
    ).toEqual([[1], [2], [3], [4]]);
  }
  const resumed = linkedDays([base, a, text(3, 2, 2), text(4, 2, 2)], "p")[0];
  expect(resumed.groups.map((g) => g.ids)).toEqual([[1], [2], [3, 4]]);
});
test("nanosecond precision timestamps respect the five minute boundary", () => {
  const adjust = (at: string) => ({
    ...b,
    record: { ...b.record, observed_at: "2026-12-14T" + at + "+07:00" },
  });
  expect(
    linkedDays([base, a, adjust("09:47:17.123456788")], "p")[0].groups,
  ).toHaveLength(2);
  expect(
    linkedDays([base, a, adjust("09:47:17.123456789")], "p")[0].groups,
  ).toHaveLength(3);
  expect(
    linkedDays([base, a, adjust("09:42:17.123456788")], "p")[0].groups,
  ).toHaveLength(3);
});
test("scene nodes are never summed with characters; missing measurements never become confirmed zero", () => {
  const scene = [base, a, b].map((r) => ({
    ...r,
    id: 10 + r.id,
    previous: r.previous ? 10 + r.previous : null,
    relative: "workshop/g.tscn",
    record: {
      ...r.record,
      analyzer: { id: "hhh.tscn", version: "1.0.0" },
      observation: {
        ...r.record.observation,
        format: "tscn",
        changes: r.id === 1 ? undefined : { nodes_net_change: r.id },
      },
    },
  }));
  const days = linkedDays([base, a, b, ...scene], "p");
  expect(days[0].changedFiles).toBe(2);
  expect(days[0].total?.net).toBe(0);
  expect(formatChange(days[0].groups.at(-1)!.total)).toContain("노드 +5개");
  expect(linkedDays([base, a, b, ...scene], "p", "work")[0].changedFiles).toBe(
    1,
  );
  expect(
    linkedDays([base, a, b, ...scene], "p", "workshop")[0].total,
  ).toBeNull();
});
test("image flag changes survive a net-zero layer count; editor totals remain local snapshots", () => {
  const images = [base, a, b].map((r) => ({
    ...r,
    record: {
      ...r.record,
      analyzer: { id: "hhh.psd", version: "1.0.0" },
      observation: {
        ...r.record.observation,
        format: "psd",
        changes:
          r.id === 1
            ? undefined
            : { layers_net_change: 0, mask_changed: r.id === 2 },
      },
    },
  }));
  const [day] = linkedDays(images, "p");
  expect(day.changedFiles).toBe(1);
  expect(day.structures).toEqual([{ unit: "layers", net: 0, changed: true }]);
  const drawings = images.map((r) => ({
    ...r,
    record: {
      ...r.record,
      analyzer: { id: "hhh.kra", version: "1.0.0" },
      observation: {
        ...r.record.observation,
        format: "kra",
        changes: { composite_changed: false },
        metrics: { editor_seconds: 350 },
      },
    },
  }));
  const [drawing] = linkedDays(drawings, "p");
  expect(drawing.changedFiles).toBe(0);
  expect(formatChange(drawing.structures[0])).toBe("합성 이미지 동일");
  expect(JSON.stringify(drawing)).not.toContain("editor_seconds");
});
test("moving a file keeps its ID, splits the group and separates a reused old path", () => {
  const moved = "next/new.docx";
  const original = [base, a].map((r) => ({ ...r, currentRelative: moved }));
  const later = { ...b, relative: moved };
  const copy = { ...base, id: 6 };
  const rows = [...original, later, copy];
  const day = linkedDays(rows, "p", "next")[0];
  expect(day.groups.map((g) => g.ids)).toEqual([[1], [2], [3]]);
  expect(day.total).toEqual({ added: 8, removed: 8, net: 0 });
  expect(day.changedFiles).toBe(1);
  expect(linkedDays(rows, "p", "work")[0].groups.map((g) => g.ids)).toEqual([
    [6],
  ]);
  expect(
    linkedDays(rows, "p", "work", true)[0].groups.map((g) => g.ids),
  ).toEqual([[1], [2]]);
});
test("a manual link cannot contribute unchanged original metrics", () => {
  const corrected = { ...b, correction: "linked" as const };
  const day = linkedDays([base, a, corrected], "p")[0];
  expect(day.groups).toHaveLength(3);
  expect(day.total).toBeNull();
});
test("separating a changed row does not turn a partial daily sum into a complete total", () => {
  const separated = structuredClone(b);
  separated.previous = null;
  separated.correction = "separated";
  Object.assign(separated.record.observation, {
    state: "baseline",
    limits: ["baseline"],
    changes: undefined,
  });
  expect(linkedDays([base, a, separated], "p")[0].total).toBeNull();
});
test("an unconfirmed, limited or damaged predecessor cannot anchor a measured change", () => {
  for (const warning of ["format_unconfirmed", "damaged", "limited"]) {
    const invalid = structuredClone(base);
    invalid.record.observation.limits!.push(warning);
    const day = linkedDays([invalid, a], "p")[0];
    expect(day.changedFiles).toBe(0);
    expect(day.total).toBeNull();
  }
});

test("one active day counts both changes of a rollback and preserves explicit zero", () => {
  const day = linkedDays([base, a, b], "p")[0];
  expect(day).toMatchObject({
    source: "observed",
    changes: 2,
    changedFiles: 1,
    total: { added: 8, removed: 8, net: 0 },
  });
  const [zero] = linkedDays([base, text(2, 0)], "p");
  expect(zero).toMatchObject({
    changes: 0,
    changedFiles: 0,
    total: { added: 0, removed: 0, net: 0 },
  });
});
test("Keep DOCX and HWPX rules independent; partial days retain the complete format", () => {
  const hwp = [base, a].map((r) => ({
    ...r,
    id: r.id + 10,
    previous: r.previous ? r.previous + 10 : null,
    relative: "글.hwpx",
    record: {
      ...r.record,
      analyzer: { id: "hhh.hwpx", version: "1.0.0" },
      observation: { ...r.record.observation, format: "hwpx" },
    },
  }));
  const [day] = linkedDays([base, a, b, ...hwp], "p");
  expect(day.total).toBeNull();
  expect(day.formats).toMatchObject([
    { format: "docx", change: { net: 0 } },
    { format: "hwpx", change: { net: 8 } },
  ]);
  const [partial] = linkedDays(
    [base, a, { ...b, correction: "linked" }, ...hwp],
    "p",
  );
  expect(partial.formats).toMatchObject([
    { format: "docx", change: null },
    { format: "hwpx", change: { net: 8 } },
  ]);
  expect(partial.changes).toBe(2);
});
test("observation, scan and historical dates stay distinct; analysis is not a creation date", () => {
  const scanned = structuredClone(b);
  scanned.record.observation.source = "rescan";
  scanned.record.analyzed_at = scanned.record.observed_at;
  delete scanned.record.observed_at;
  const imported = structuredClone(scanned);
  imported.id = 10;
  imported.previous = null;
  Object.assign(imported.record.observation, {
    source: "historical_import",
    date: "2026-12-14",
    date_source: "creator_assigned",
  });
  const local = {
    ...a,
    id: 11,
    previous: null,
    record: {
      ...a.record,
      observed_at: undefined,
      analyzed_at: a.record.observed_at,
    },
  };
  const days = linkedDays([base, a, scanned, imported, local], "p");
  expect(days).toHaveLength(4);
  expect(days.find((d) => d.source === "rescan")).toMatchObject({
    day: "2026-12-14",
    changes: 0,
    total: null,
  });
  expect(days.find((d) => d.source === "historical")).toMatchObject({
    day: "2026-12-14",
    changes: 0,
    total: null,
  });
  expect(days.find((d) => d.day === null)).toMatchObject({
    changes: 0,
    total: null,
  });
  for (const date of [
    "2026",
    "2026-02-29",
    "2026-12-14T09:49:00Z",
    undefined,
  ]) {
    imported.record.observation.date = date;
    expect(linkedDays([imported], "p")[0].day).toBeNull();
  }
  imported.record.observation.date = "2026-12-14";
  delete imported.record.observation.date_source;
  expect(linkedDays([imported], "p")[0].day).toBeNull();
});
test("a round trip move, clock rollback, or invalid epoch is not a continuous group", () => {
  const prior = { ...a, priorRelatives: ["도중/임시.docx"] };
  expect(linkedDays([base, prior, b], "p")[0].groups).toHaveLength(3);
  expect(
    linkedDays([base, { ...a, epoch: undefined }, b], "p")[0].changes,
  ).toBe(0);
  const from = {
    ...a,
    record: { ...a.record, observed_at: "2026-11-01T01:59:59-04:00" },
  };
  const to = {
    ...b,
    record: { ...b.record, observed_at: "2026-11-01T01:00:01-05:00" },
  };
  expect(
    linkedDays([base, from, to], "p").find((d) => d.day === "2026-11-01")
      ?.groups,
  ).toHaveLength(2);
});

test("a fresh snapshot reuses only unaffected logical runs and invalidates removed parents", () => {
  const read = createSummaryReader();
  const later = {
    ...b,
    record: { ...b.record, observed_at: "2026-12-15T10:00:00Z" },
  };
  const before = read([base, a, later], "p");
  expect(activity(before)).toEqual({ days: 2, files: 1, changes: 2 });
  const same = read(structuredClone([base, a, later]), "p");
  expect(same[0].groups[1]).toBe(before[0].groups[1]);
  const corrected = {
    ...later,
    correction: "separated" as const,
    previous: null,
  };
  const after = read([base, a, corrected], "p");
  expect(after[0].groups[1]).toBe(before[0].groups[1]);
  expect(after[1].groups[0]).not.toBe(before[1].groups[0]);
  expect(activity(after)).toEqual({ days: 1, files: 1, changes: 1 });
  const removed = read([base, later], "p");
  expect(removed[1].total).toBeNull();
  expect(activity(removed)).toEqual({ days: 0, files: 0, changes: 0 });
  expect(before[1].total?.net).toBe(-8);
});
test("a stale historical date cannot supersede a newer revision", () => {
  const older = structuredClone(base);
  Object.assign(older.record.observation, {
    source: "historical_import",
    date: "2026-12-14",
    date_source: "creator_assigned",
  });
  const newer = { ...structuredClone(older), history_revision: 2 };
  newer.record.observation.date = "2026-12-15";
  const [day] = linkedDays([newer, older], "p");
  expect(day.day).toBe("2026-12-15");
  expect(day.groups[0].revisions).toEqual([2]);
});

test("a round trip rename within one folder does not create a save in that past folder", () => {
  const rows = [base, a].map((r) => ({
    ...r,
    priorRelatives: ["work/temp.docx"],
  }));
  for (const path of ["work", "work/temp.docx"]) {
    const days = linkedDays(rows, "p", path, true);
    expect(days).toHaveLength(1);
    expect(days[0]).toMatchObject({
      day: null,
      source: "location",
      changes: 0,
      total: null,
    });
  }
  expect(activity(linkedDays(rows, "p", "work"))).toEqual({
    days: 1,
    files: 1,
    changes: 1,
  });
});
