import { windowLabel } from "../apps/desktop/src/media.js";
import { language, selectLanguage } from "../apps/desktop/src/i18n.js";

import { expect, test } from "vitest";
import {
  around,
  candidatesOf,
  clip,
  coveredMs,
  covering,
  dedupe,
  done,
  entries,
  estimate,
  follow,
  frameAt,
  included,
  lengthOf,
  merge,
  nearby,
  nextScene,
  place,
  point,
  sequence,
  step,
  subtract,
  union,
  usable,
  withRows,
} from "../apps/desktop/src/timeline.js";
import { unionMs, type Session } from "../apps/desktop/src/log.js";
import type {
  JobStatus,
  Marker,
  Page,
  Track,
} from "../apps/desktop/src/media.js";

const marker = (row: number, at: number, extra: Partial<Marker> = {}) =>
  ({
    row,
    at,
    source: "local_snapshot",
    candidates: [],
    revision: 1,
    ...extra,
  }) as Marker;
const track = (
  id: string,
  spans: [number, number][],
  gaps: [number, number][] = [],
) =>
  ({
    id,
    alias: id,
    run: "r",
    spans: spans.map(([start, end]) => ({ start, end })),
    gaps: gaps.map(([start, end]) => ({ start, end, reason: "signal" })),
  }) as Track;

test("ranges clip half-open and lay out as percentages of the axis", () => {
  const axis = { start: 1000, end: 2000 };
  expect(clip({ start: 500, end: 1500 }, axis)).toEqual({
    start: 1000,
    end: 1500,
  });
  // [start, end): a range ending where the axis starts is outside.
  expect(clip({ start: 0, end: 1000 }, axis)).toBeUndefined();
  expect(clip({ start: 2000, end: 3000 }, axis)).toBeUndefined();
  expect(place({ start: 1250, end: 1500 }, axis)).toEqual({
    left: 25,
    width: 25,
  });
  expect(place({ start: 1900, end: 9000 }, axis)).toEqual({
    left: 90,
    width: 10,
  });
  expect(place({ start: 1, end: 2 }, { start: 5, end: 5 })).toBeUndefined();
  // A save at the very end of the session still shows.
  expect(point(2000, axis)).toBe(100);
  expect(point(999, axis)).toBeUndefined();
  expect(point(1500, axis)).toBe(50);
});

test("union, subtraction and usable footage keep each window's own gaps", () => {
  expect(
    union([
      { start: 5, end: 8 },
      { start: 0, end: 3 },
      { start: 3, end: 4 },
      { start: 7, end: 9 },
      { start: 6, end: 6 },
    ]),
  ).toEqual([
    { start: 0, end: 4 },
    { start: 5, end: 9 },
  ]);
  expect(subtract([{ start: 0, end: 10 }], [{ start: 3, end: 5 }])).toEqual([
    { start: 0, end: 3 },
    { start: 5, end: 10 },
  ]);
  const a = track("a", [[0, 10_000]], [[2_000, 6_000]]);
  const b = track("b", [[0, 10_000]]);
  // A gap in one window never removes another window's footage.
  expect(usable([a, b], [])).toEqual([{ start: 0, end: 10_000 }]);
  expect(usable([a], [{ start: 8_000, end: 9_000 }])).toEqual([
    { start: 0, end: 2_000 },
    { start: 6_000, end: 8_000 },
    { start: 9_000, end: 10_000 },
  ]);
  expect(covering([a, b], 3_000).map((t) => t.id)).toEqual(["b"]);
  expect(covering([a, b], 10_000)).toEqual([]);
  expect(nextScene([a], 3_000)).toBe(6_000);
  expect(nextScene([a], 7_000)).toBeUndefined();
  // A timelapse starts at the first picture, a moment after the recording.
  expect(nextScene([a], -1, [{ start: 448, end: 9_000 }])).toBe(448);
  // One that leaves this scene out does not move the person past it.
  expect(nextScene([a], -1, [{ start: 7_000, end: 9_000 }])).toBe(0);
  expect(nextScene([a], 3_000, [{ start: 0, end: 10_000 }])).toBe(6_000);
});

test("two windows recorded for thirty minutes are still thirty minutes of work", () => {
  const minutes = 30 * 60_000;
  const tracks = [track("1", [[0, minutes]]), track("2", [[0, minutes]])];
  expect(coveredMs(tracks)).toBe(minutes);
  const session = {
    parts: [{ kind: "running", at: 0, to: minutes }],
  } as Session;
  expect(unionMs([session])).toBe(minutes);
  // Footage is the union of the windows, not their sum.
  expect(
    coveredMs([
      track("1", [[0, minutes]]),
      track("2", [[minutes / 2, minutes * 2]]),
    ]),
  ).toBe(2 * minutes);
});

test("markers keep one entry per row, the newest revision winning", () => {
  const list = dedupe([
    marker(2, 500),
    marker(1, 900, { revision: 1 }),
    marker(1, 900, { revision: 3, linked: "t1" }),
    marker(1, 900, { revision: 2 }),
    marker(3, 500),
  ]);
  expect(list.map((m) => m.row)).toEqual([2, 3, 1]);
  expect(list[2].linked).toBe("t1");
});

test("only a live local snapshot makes time candidates", () => {
  const candidates = ["t1", "t2"];
  expect(candidatesOf(marker(1, 0, { candidates }))).toEqual(candidates);
  expect(candidatesOf(marker(1, 0, { candidates, source: "rescan" }))).toEqual(
    [],
  );
  expect(
    candidatesOf(marker(1, 0, { candidates, source: "historical_import" })),
  ).toEqual([]);
});

test("rows the page lacks still appear, without candidates", () => {
  const list = withRows(
    [marker(1, 1_200, { candidates: ["t1"] })],
    [
      { row: 1, at: 1_000, source: "local_snapshot" },
      { row: 2, at: 500, source: "rescan" },
      { row: 3, at: NaN, source: "historical_import" },
    ],
  );
  expect(list.map((m) => [m.row, m.at, m.candidates])).toEqual([
    [2, 500, []],
    [1, 1_200, ["t1"]],
  ]);
});

test("a moment in a video finds saves within two seconds first", () => {
  const list = [marker(1, 10_000), marker(2, 11_500), marker(3, 20_000)];
  expect(nearby(list, 10_200).near.map((m) => m.row)).toEqual([1, 2]);
  // Exactly two seconds away still counts.
  expect(nearby(list, 22_000).near.map((m) => m.row)).toEqual([3]);
  const far = nearby(list, 15_000);
  expect(far.near).toEqual([]);
  expect(far.before).toEqual({ marker: list[1], ms: 3_500 });
  expect(far.after).toEqual({ marker: list[2], ms: 5_000 });
  expect(nearby(list, 1_000).before).toBeUndefined();
  expect(nearby([], 0)).toEqual({
    near: [],
    before: undefined,
    after: undefined,
  });
});

test("a moment in a video never matches saves without a first-observed time", () => {
  const live = marker(1, 10_000);
  const list = [
    live,
    // A startup rescan analysed while a window was recording.
    marker(2, 20_000, { source: "rescan" }),
    // A date-only import read as UTC midnight.
    marker(3, 30_000, { source: "historical_import" }),
  ];
  expect(nearby(list, 20_500).near).toEqual([]);
  expect(nearby(list, 30_000).near).toEqual([]);
  const far = nearby(list, 25_000);
  expect(far.before).toEqual({ marker: live, ms: 15_000 });
  expect(far.after).toBeUndefined();
  expect(nearby(list.slice(1), 20_000)).toEqual({
    near: [],
    before: undefined,
    after: undefined,
  });
});

test("keyboard steps between saves stop at both ends", () => {
  const list = [marker(1, 0), marker(2, 1), marker(3, 2)];
  expect(step(list, undefined, 1)).toBe(0);
  expect(step(list, undefined, -1)).toBe(2);
  expect(step(list, 0, -1)).toBe(0);
  expect(step(list, 1, 1)).toBe(2);
  expect(step(list, 2, 1)).toBe(2);
  expect(step([], undefined, 1)).toBeUndefined();
});

test("an older request's answer is stale once a newer one is sent", () => {
  const seq = sequence();
  const first = seq.next();
  const second = seq.next();
  expect(seq.current(first)).toBe(false);
  expect(seq.current(second)).toBe(true);
  // Each counter keeps its own newest, but numbers rise across counters:
  // a timeline opened again never numbers below the one before it, which
  // the player would ignore.
  const again = sequence();
  const third = again.next();
  expect(third).toBeGreaterThan(second);
  expect(seq.current(second)).toBe(true);
  expect(again.current(third)).toBe(true);
});

test("request numbers start from the clock, so a reload keeps them rising", () => {
  const before = Date.now() * 1000;
  expect(sequence().next()).toBeGreaterThanOrEqual(before);
});

test("pages merge by row, track and job", () => {
  const first: Page = {
    markers: [marker(1, 100), marker(2, 200)],
    tracks: [track("a", [[0, 100]], [[50, 60]])],
    renders: [{ job: "j", state: "rendering", seconds: 60, layout: "split" }],
    next: "c1",
  };
  const second: Page = {
    markers: [marker(2, 200, { revision: 2, linked: "a" }), marker(3, 300)],
    tracks: [track("a", [[100, 200]], [[50, 60]]), track("b", [[0, 50]])],
    renders: [{ job: "j", state: "ready", seconds: 60, layout: "split" }],
  };
  const page = merge(merge(undefined, first), second);
  expect(page.markers.map((m) => [m.row, m.revision])).toEqual([
    [1, 1],
    [2, 2],
    [3, 1],
  ]);
  expect(page.tracks.find((t) => t.id === "a")).toMatchObject({
    spans: [{ start: 0, end: 200 }],
    gaps: [{ start: 50, end: 60, reason: "signal" }],
  });
  expect(page.tracks.map((t) => t.id)).toEqual(["a", "b"]);
  expect(page.renders).toEqual([second.renders[0]]);
  expect(page.next).toBeUndefined();
});

test("timelapse frames map back to their original ranges and moments", () => {
  const frames = [0, 1_000, 2_000, 3_000, 60_000, 61_000].map((at, output) => ({
    output: output * 10,
    at,
    track: "a",
  }));
  // The jump from 3 s to 60 s was left out of the result.
  expect(included(frames)).toEqual([
    { start: 0, end: 3_001 },
    { start: 60_000, end: 61_001 },
  ]);
  expect(included([])).toEqual([]);
  expect(frameAt(frames, 25)).toEqual(frames[2]);
  expect(frameAt(frames, 0)).toEqual(frames[0]);
  expect(frameAt(frames, 999)).toEqual(frames[5]);
});

test("expected length never stretches short footage", () => {
  expect(estimate(60, 3_600_000)).toBe(60);
  expect(estimate(60, 20_500)).toBe(20);
  expect(estimate(60, 1_999)).toBe(0);
});

test("a typed timelapse length is read whole and kept in range", () => {
  expect(lengthOf("120")).toBe(120);
  expect(lengthOf("12.6")).toBe(13);
  // Half-typed or cleared entries are not rewritten; they read as 5 s.
  expect(lengthOf("1")).toBe(5);
  expect(lengthOf("")).toBe(5);
  expect(lengthOf("abc")).toBe(5);
  expect(lengthOf("-30")).toBe(5);
  expect(lengthOf("99999")).toBe(3600);
});

test("zoom stays inside the session and the list is in time order", () => {
  const whole = { start: 0, end: 1_000 };
  expect(around(500, whole, 200)).toEqual({ start: 400, end: 600 });
  expect(around(10, whole, 200)).toEqual({ start: 0, end: 200 });
  expect(around(990, whole, 200)).toEqual({ start: 800, end: 1_000 });
  expect(around(500, whole, 5_000)).toEqual(whole);
  const list = entries(
    [marker(1, 100)],
    [track("a", [[100, 300]], [[150, 200]])],
  );
  expect(list.map((e) => e.kind + "@" + e.at)).toEqual([
    "save@100",
    "start@100",
    "gap@150",
    "end@300",
  ]);
});

test("media codes and gap reasons read in both languages", async () => {
  const { selectLanguage } = await import("../apps/desktop/src/i18n.js");
  const { gapText, mediaMessage } =
    await import("../apps/desktop/src/errorText.js");
  const codes = [
    "cancelled",
    "unsupported",
    "not_connected",
    "permission",
    "excluded",
    "expired",
    "no_scenes",
  ];
  // Every reason the native side can name, from media/run.rs GapReason.
  const reasons = [
    "paused",
    "signal",
    "permission",
    "target",
    "space",
    "encoder",
    "damaged",
    "clock",
  ];
  try {
    for (const language of ["ko", "en"] as const) {
      selectLanguage(language);
      const fallback = mediaMessage("constructor");
      for (const code of codes)
        expect(mediaMessage(code), code).not.toBe(fallback);
      const gap = gapText("other");
      for (const reason of reasons)
        expect(gapText(reason), reason).not.toBe(gap);
      // Media failures never claim that file recording stopped.
      expect(fallback).toMatch(
        language === "ko" ? /파일 기록은 계속돼요/ : /File recording continues/,
      );
    }
  } finally {
    selectLanguage("ko");
  }
});

test("a per-window build is followed until every job has ended", () => {
  const job = (id: string, state: JobStatus["state"], progress = 0) => ({
    job: id,
    state,
    progress,
  });
  let jobs: JobStatus[] = [job("j10", "queued"), job("j11", "queued")];
  // Both run; the single `render` names only the later one.
  let next = follow(jobs, {
    render: job("j11", "rendering", 0.2),
    renders: [job("j10", "rendering", 0.5), job("j11", "rendering", 0.2)],
  });
  expect(next.ended).toBe(false);
  expect(next.jobs.map((j) => j.progress)).toEqual([0.5, 0.2]);
  jobs = next.jobs;
  // The first ends while `render` still names the second: it is dropped
  // and the page reloads to show it, and the second is still followed.
  next = follow(jobs, {
    render: job("j11", "rendering", 0.6),
    renders: [job("j11", "rendering", 0.6)],
  });
  expect(next.ended).toBe(true);
  expect(next.jobs).toEqual([job("j11", "rendering", 0.6)]);
  expect(next.jobs.some((j) => !done(j.state))).toBe(true);
  jobs = next.jobs;
  next = follow(jobs, { render: job("j11", "ready", 1), renders: [] });
  expect(next.ended).toBe(true);
  expect(next.jobs).toEqual([job("j11", "ready", 1)]);
  expect(next.jobs.every((j) => done(j.state))).toBe(true);
  // Ended jobs stay as they are; an older status without `renders` still
  // reports its one render.
  next = follow([job("j1", "cancelled"), job("j2", "queued")], {
    render: job("j2", "rendering", 0.3),
  });
  expect(next).toEqual({
    jobs: [job("j1", "cancelled"), job("j2", "rendering", 0.3)],
    ended: false,
  });
});

test("selected application labels and legacy window numbers follow the language", () => {
  const before = language();
  try {
    const old = { alias: "창 3" };
    selectLanguage("en");
    expect(windowLabel(old)).toBe("Window 3");
    expect(
      windowLabel({ ...old, appDisplayName: "Studio 2", appIndex: 1 }),
    ).toBe("Studio 2 · 1");
    expect(windowLabel({ alias: "Secret - Document", ordinal: 4 })).toBe(
      "Window 4",
    );
    expect(windowLabel({ alias: "창 2 - private" })).toBe("Window");
    expect(windowLabel({ ...old, appDisplayName: "Codex" })).toBe("Codex");
    expect(windowLabel({ ...old, appDisplayName: "Codex", appIndex: 2 })).toBe(
      "Codex 2",
    );
    selectLanguage("ko");
    expect(windowLabel({ alias: "Window 3" })).toBe("창 3");
    expect(windowLabel({ ...old, appDisplayName: "그림판" })).toBe("그림판");
  } finally {
    selectLanguage(before);
  }
});
