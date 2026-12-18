import { test, expect } from "@playwright/test";
// The fixture mirrors runtime/work.rs. With "always", every resume adds apps,
// except that a person's stop of app recording holds for the rest of that
// session, through automatic resumes after idle. A new start clears it.
test("apps stopped for a session stay off after an idle resume until a new start", async ({
  page,
}) => {
  await page.clock.install();
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.goto("/");
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  const card = page.locator(".nowCard");
  const stopApps = button("앱 기록만 중단");
  // Pause after one idle minute, resume on activity, and always record apps.
  await button("설정").click();
  await button("작업 기록").click();
  await page.getByRole("checkbox", { name: "자동 일시정지" }).check();
  await button("1분").click();
  await expect(button("1분")).toHaveAttribute("aria-pressed", "true");
  await expect(
    page.getByRole("checkbox", { name: "활동이 감지되면 자동 재개" }),
  ).toBeChecked();
  await button("앱 활동").click();
  await page.getByRole("radio", { name: "항상 함께 기록하기" }).click();
  await button("설정 닫기").click();
  // Idles out with no input, then any key resumes. Reports whether apps record.
  const idleAndBack = async () => {
    await page.mouse.move(0, 0);
    await page.clock.fastForward("01:05");
    await expect(card).toHaveAttribute("data-phase", "auto");
    await expect(card).toContainText("활동이 감지되면 이어서 기록해요.");
    await expect(stopApps).toHaveCount(0);
    await page.keyboard.press("Shift");
    await expect(card).toHaveAttribute("data-phase", "running");
  };

  await button("기록 시작").click();
  await expect(card).toHaveAttribute("data-phase", "running");
  await expect(stopApps).toBeVisible();
  await stopApps.click();
  await expect(stopApps).toHaveCount(0);
  await expect(card).toHaveAttribute("data-phase", "running");
  await idleAndBack();
  // The stop holds through the automatic resume.
  await expect(card).toContainText("파일만 기록");
  await expect(stopApps).toHaveCount(0);

  // A new start records apps again, and so does the next automatic resume.
  await button("기록 중지").click();
  await button("완료").click();
  await button("기록 시작").click();
  await expect(stopApps).toBeVisible();
  await idleAndBack();
  await expect(stopApps).toBeVisible();
});
