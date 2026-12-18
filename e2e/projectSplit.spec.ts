import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures/test.js";
test("split requires confirmation and a native token", async ({
  page,
  host,
}) => {
  await host();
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
  await expect(d.getByRole("alert")).toHaveText(
    "분리 상태를 확인하고 폴더를 다시 선택해 주세요.",
  );
  expect(
    JSON.parse((await page.locator("body").getAttribute("data-split"))!),
  ).toEqual({ token: "once", revision: 9 });
});
// The mocked split fails with `code`; returns the open dialog.
async function failSplit(page: Page, code: string, narrow = false) {
  await page.addInitScript((code: string) => {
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
      if (cmd === "split_project") throw code;
      if (cmd === "cancel_split") return;
      return orig(cmd, args);
    };
  }, code);
  await page.goto("/");
  // A narrow window keeps the project list behind a button.
  if (narrow) await page.getByRole("button", { name: "File list" }).click();
  await page
    .getByRole("button", {
      name: /폴더 추가|폴더 선택|Add folder|Choose folder/,
    })
    .first()
    .click();
  return page.getByRole("dialog");
}
test("a failed split shows the cause", async ({ page, host }) => {
  await host();
  const d = await failSplit(page, "storage");
  await d.getByRole("button", { name: "독립 프로젝트로 등록" }).click();
  await d.getByRole("button", { name: "분리 확인" }).click();
  await expect(d.getByRole("alert")).toHaveText(
    "저장 위치의 권한과 여유 공간을 확인하세요. 다시 시도하려면 폴더를 다시 선택하세요.",
  );
  // The only way on is to select a folder again.
  await expect(d.getByRole("button", { name: "다른 폴더 선택" })).toBeVisible();
});
test.describe("in English on a narrow window", () => {
  test.use({ locale: "en-US", viewport: { width: 360, height: 640 } });
  test("a failed split shows the cause", async ({ page, host }) => {
    await host();
    const d = await failSplit(page, "busy", true);
    await d.getByRole("button", { name: "Register separately" }).click();
    await d.getByRole("button", { name: "Confirm split" }).click();
    const alert = d.getByRole("alert");
    await expect(alert).toHaveText(
      "Make sure the parent project has finished recording, importing, and indexing and shows no error, then select the folder again.",
    );
    const box = (await alert.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(360);
  });
});
