import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
const read = (name: string) =>
  readFileSync("apps/desktop/src-tauri/" + name, "utf8");
test("every desktop handler is explicitly granted to the bundled main window only", () => {
  const handler = read("src/lib.rs")
    .split("tauri::generate_handler![")[1]
    .split("]")[0];
  const commands = handler
    .split(",")
    .map((x) => x.trim().split("::").at(-1)!)
    .filter(Boolean)
    .sort();
  const manifest = read("build.rs")
    .split("const COMMANDS: &[&str] = &[")[1]
    .split("]")[0];
  const declared = [...manifest.matchAll(/"(\w+)"/g)].map((m) => m[1]).sort();
  const acl = JSON.parse(read("capabilities/main.json"));
  expect(commands).toContain("scene_action");
  expect(acl.windows).toEqual(["main"]);
  expect(acl.local).toBe(true);
  expect(acl.remote).toBeUndefined();
  expect(declared).toEqual(commands);
  expect(acl.permissions.sort()).toEqual(
    commands.map((x) => "allow-" + x.replaceAll("_", "-")).sort(),
  );
});
test("only local scene actions are exposed", () => {
  const story = read("src/story.rs");
  expect(story).not.toMatch(/"publish"|"preview"|account:|approval:/);
  expect(story).toContain('"verify"');
  expect(read("build.rs")).not.toMatch(
    /publish_action|publish_session_apps|share_work/,
  );
});

test("only explicit, local comparison actions can read regions", () => {
  for (const name of [
    "comparison_regions",
    "comparison_policy",
    "recording_links",
  ]) {
    expect(read("build.rs")).toContain('"' + name + '"');
    expect(read("capabilities/main.json")).toContain(
      "allow-" + name.replaceAll("_", "-"),
    );
  }
});
