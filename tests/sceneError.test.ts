import { expect, test } from "vitest";
import { sceneError } from "../apps/desktop/src/sceneError.js";
test("diagnoses album access without exposing raw device errors", () => {
  expect(sceneError("scene_action not allowed: PRIVATE")).toContain("권한");
  expect(sceneError("scene_action not allowed: PRIVATE")).not.toContain(
    "PRIVATE",
  );
  expect(sceneError("key_missing")).toContain("키");
  expect(sceneError("schema")).toContain("버전");
  expect(sceneError("root_changed")).toContain("폴더");
  expect(sceneError("storage")).toContain("디스크");
  expect(sceneError("PRIVATE")).toBeUndefined();
});
