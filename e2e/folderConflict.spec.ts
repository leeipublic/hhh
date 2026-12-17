import { test, expect } from "@playwright/test";
for (const kind of ["inside", "contains"])
  test("explain " + kind, async ({ page }) => {
    await page.addInitScript({ path: "e2e/fixtures/local.js" });
    await page.addInitScript((kind) => {
      const api = Reflect.get(window, "__TAURI_INTERNALS__"),
        orig = api.invoke;
      api.invoke = (cmd: string, args: any) =>
        cmd === "choose_folder"
          ? Promise.resolve({
              kind,
              selectedName: "Empty",
              projects:
                kind === "inside"
                  ? [{ id: "x", name: "Parent" }]
                  : [
                      { id: "a", name: "book" },
                      { id: "b", name: "bookmark" },
                    ],
            })
          : orig(cmd, args);
    }, kind);
    await page.goto("/");
    const button = page
      .getByRole("button", { name: /폴더 추가|폴더 선택/ })
      .first();
    await button.click();
    const d = page.getByRole("dialog");
    await expect(d).toContainText(kind === "inside" ? "Parent" : "bookmark");
    await page.keyboard.press("Escape");
    await expect(d).toBeHidden();
    await expect(button).toBeFocused();
  });
