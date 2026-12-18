import { expect, test } from "vitest";
import { suggest, type Frame } from "../apps/desktop/src/story.js";

// Scene suggestions keep the first, the last and a favourite even when the
// sampled palette shows no change between versions.
test("three choices remain when small changes miss the sampled palette", () => {
  const frames: Frame[] = [];
  for (let version = 1; version <= 8; version++)
    frames.push({
      id: version,
      version,
      source: "observed",
      date: "",
      favorite: version === 5,
      palette: [0],
    });
  const ids = (list: Frame[]) => suggest(list).map((choice) => choice.id);
  expect(ids(frames)).toEqual([1, 5, 8]);
  expect(ids(frames.slice(0, 4))).toHaveLength(3);
  expect(ids(frames.slice(0, 1))).toEqual([1]);
});
