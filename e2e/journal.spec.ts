import { test, expect } from "@playwright/test";
test("local session, pause, resume, stop, inspect and export", async ({
  page,
}) => {
  const exported: { id: string; rowId: number }[] = [];
  await page.exposeFunction("savedRow", (r: { id: string; rowId: number }) =>
    exported.push(r),
  );
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await page.goto("/");
  await button("기록 시작").click();
  await button("파일만 기록").click();
  await button("일시정지").click();
  await expect(page.locator(".nowCard")).toContainText("일시정지");
  await button("재개").click();
  await button("기록 중지").click();
  await expect(button("기록 시작")).toBeVisible();
  await page.locator(".sessionRow").first().click();
  await expect(page.locator(".trace")).toContainText("일시정지");
  await expect(page.getByRole("button", { name: /게시|공유/ })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await button("저장본 분석").click();
  await expect(button("기록 내보내기")).toHaveCount(4);
  await page
    .locator('[data-observation="4"]')
    .getByRole("button", { name: "기록 내보내기" })
    .click();
  await expect.poll(() => exported).toEqual([{ id: "p", rowId: 4 }]);
});
