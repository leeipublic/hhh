import { expect, test } from "vitest";
import { suggest, type Frame } from "../apps/desktop/src/story.js";

const frame = (id: number, palette: number[], extra: Partial<Frame> = {}) =>
  ({
    id,
    version: id,
    source: "observed",
    date: "",
    favorite: false,
    palette,
    ...extra,
  }) as Frame;
const ids = (list: Frame[]) => suggest(list).map((choice) => choice.id);

// A→B→A: the middle B is the only frame that shows B, so it outranks larger
// one-way palette changes. Whether B was abandoned is left to the author.
test("the middle of a return to an earlier state is suggested", () => {
  const frames = [
    frame(1, [0]),
    frame(2, [100]),
    frame(3, [200]),
    frame(4, [300]),
    frame(5, [400]),
    frame(6, [500]),
    frame(7, [520]),
    frame(8, [500]),
    frame(9, [600]),
  ];
  expect(ids(frames)).toContain(7);
  // Without the return, the small step is the first to go.
  const plain = frames.map((f) => (f.id === 8 ? { ...f, palette: [540] } : f));
  expect(ids(plain)).not.toContain(7);
});

// A small local edit (one changed region, no palette change) keeps one place
// even when broad colour changes fill every other slot.
test("a small local change is not pushed out by colour changes", () => {
  const frames = [frame(1, [0])];
  for (let id = 2; id <= 9; id++) frames.push(frame(id, [id * 100]));
  frames.splice(5, 0, frame(20, [500], { regions: 1 }));
  frames.push(frame(10, [1000]));
  const chosen = ids(frames);
  expect(chosen).toHaveLength(6);
  expect(chosen).toContain(20);
  expect(chosen[0]).toBe(1);
  expect(chosen.at(-1)).toBe(10);
  expect(ids(frames.map((f) => ({ ...f, regions: undefined })))).not.toContain(
    20,
  );
});

test("only matching saved states on the visible chain can reveal an intermediate", async () => {
  const { matchingSave } = await import("../apps/desktop/src/story.js");
  const rows = new Map([
    [1, { id: 1 }],
    [2, { id: 2, previous: 1 }],
    [
      3,
      {
        id: 3,
        previous: 2,
        detail_v2: { basis: 2, facts: { same_pixels: 1 } },
      },
    ],
  ]) as unknown as Map<number, import("../apps/desktop/src/log.js").Row>;
  const check = () => matchingSave(rows.get(3)!, rows);
  expect(check()).toBe("same_pixels");
  rows.get(2)!.correction = "separated";
  expect(check()).toBeUndefined();
  rows.delete(2);
  expect(check()).toBeUndefined();
});
