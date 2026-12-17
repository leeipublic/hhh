import { expect, test } from "@playwright/test";
test("split requires confirmation and a native token", async ({ page }) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.addInitScript(() => {
    const api = Reflect.get(window, "__TAURI_INTERNALS__"),
      orig = api.invoke;
    api.invoke = async (cmd: string, args: any) => {
      if (cmd === "choose_folder")
        return {
          kind: "inside",
          selectedName: "book",
          projects: [{ name: "Parent", id: "x" }],
          splitToken: "once",
          revision: 9,
        };
      if (cmd === "split_project") {
        document.body.dataset.split = JSON.stringify(args);
        throw "stale";
      }
      if (cmd === "cancel_split") return;
      return orig(cmd, args);
    };
  });
  await page.goto("/");
  const add = page.getByRole("button", { name: /폴더 추가|폴더 선택/ }).first();
  await add.click();
  const d = page.getByRole("dialog");
  const split = d.getByRole("button", { name: "독립 프로젝트로 등록" });
  await split.click();
  await expect(d).toContainText("이전 기록");
  await page.keyboard.press("Escape");
  await expect(d).toBeHidden();
  expect(await page.locator("body").getAttribute("data-split")).toBeNull();
  await add.click();
  await split.click();
  await d.getByRole("button", { name: "분리 확인" }).click();
  await expect(d).toContainText("다시 선택");
  expect(
    JSON.parse((await page.locator("body").getAttribute("data-split"))!),
  ).toEqual({ token: "once", revision: 9 });
});
