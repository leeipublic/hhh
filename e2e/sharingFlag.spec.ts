import { expect, test } from "./fixtures/test.js";

// The `sharing` option reaches the host, so a project that sets it runs the
// shared specs with the flag on. The "sharing" project in playwright.config.ts
// runs this file and some shared specs that way; their steps name only local
// controls, so they also show that the local screens still work with it.
test("the host reports the sharing option it was given", async ({
  page,
  boot,
  sharing,
}) => {
  await boot();
  const reported = await page.evaluate(async () => {
    const state = await Reflect.get(window, "__TAURI_INTERNALS__").invoke(
      "state",
    );
    return state.sharing ?? false;
  });
  expect(reported).toBe(sharing);
  // The local screen is up either way.
  await expect(page.locator(".nowCard")).toContainText("지원 파일 2개");
  await expect(
    page.getByRole("button", { name: "기록 시작", exact: true }),
  ).toBeVisible();
});
