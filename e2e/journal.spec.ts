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
  await button("탐색").click();
  await button("기록으로 돌아가기").click();
  await button("일시정지").click();
  await expect(page.locator(".nowCard")).toContainText("일시정지");
  await button("재개").click();
  await button("기록 중지").click();
  await expect(
    page.getByRole("status").filter({ hasText: "이 기기에 저장됨" }),
  ).toBeVisible();
  await expect(page.locator(".resultPage")).toContainText("파일 저장 0건");
  await expect(page.locator(".resultPage")).toContainText(
    "이 프로젝트의 지원 형식 파일(AI, BLEND",
  );
  await button("타임라인").click();
  await expect(page.locator(".trace")).toContainText("일시정지");
  await expect(page.getByRole("button", { name: /게시|공유/ })).toHaveCount(0);
  await button("완료").click();
  await expect(button("기록 시작")).toBeVisible();
  await button("탐색").click();
  await button("파일별").click();
  await button("저장본 분석").click();
  await expect(button("기록 내보내기")).toHaveCount(4);
  await page
    .locator('[data-observation="4"]')
    .getByRole("button", { name: "기록 내보내기" })
    .click();
  await expect.poll(() => exported).toEqual([{ id: "p", rowId: 4 }]);
});
