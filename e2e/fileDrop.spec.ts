import { test, expect } from "@playwright/test";
// A file dropped anywhere outside an editor target must not make the webview
// navigate to it, which would replace the app with the file.

test("a file dropped outside an editor cannot navigate the window", async ({
  page,
}) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.goto("/");
  await expect(
    page.getByRole("button", { name: "기록 시작", exact: true }),
  ).toBeVisible();
  const prevented = await page.evaluate(() =>
    ["dragover", "drop"].map((type) => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File(["synthetic"], "private.txt"));
      const event = new DragEvent(type, {
        bubbles: true,
        cancelable: true,
        dataTransfer,
      });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    }),
  );
  expect(prevented).toEqual([true, true]);
  expect(new URL(page.url()).pathname).toBe("/");
});
