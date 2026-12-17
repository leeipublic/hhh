import { expect, test, type Locator } from "@playwright/test";

test.use({ locale: "en-US", viewport: { width: 1100, height: 740 } });

test.beforeEach(async ({ page }) => {
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.goto("/");
});

async function aligned(help: Locator) {
  await expect(help).toBeVisible();
  const { gap, offset, size } = await help.evaluate((button) => {
    const label = button.previousElementSibling!.getBoundingClientRect();
    const ring = button.querySelector("span")!.getBoundingClientRect();
    return {
      gap: ring.left - label.right,
      offset: Math.abs((ring.top + ring.bottom - label.top - label.bottom) / 2),
      size: ring.width,
    };
  });
  expect(gap).toBeGreaterThanOrEqual(0);
  expect(gap).toBeLessThanOrEqual(10);
  expect(offset).toBeLessThanOrEqual(1);
  expect(size).toBeLessThanOrEqual(16);
}

test("running apps recover missing icons and scroll above the account", async ({
  page,
}, info) => {
  await page.evaluate(() => {
    const api = Reflect.get(window, "__TAURI_INTERNALS__");
    const invoke = api.invoke;
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 32;
    const ctx = canvas.getContext("2d")!;
    ctx.fillStyle = "#428562";
    ctx.fillRect(0, 0, 32, 32);
    const png = canvas.toDataURL();
    const apps = Array.from({ length: 24 }, (_, i) => ({
      name: "App " + (i + 1),
      iconKey: "app-" + i,
    }));
    let count = 0;
    api.invoke = async (cmd: string, args?: { key?: string }) => {
      if (cmd === "app_icon") {
        if (args?.key === "app-0" && ++count <= 2)
          return count === 1 ? null : "data:image/png;base64,AA==";
        return png;
      }
      const result = await invoke(cmd, args);
      return cmd === "state" ? { ...result, apps } : result;
    };
  });
  const rail = page.locator(".rail");
  const toggle = rail.getByRole("button", {
    name: "Running apps",
    exact: true,
  });
  const help = rail.getByRole("button", { name: "Running apps help" });
  const list = rail.locator(".openApps");
  await expect(list.locator(".tile img")).toHaveCount(24);
  await aligned(help);
  await help.click();
  await expect(page.getByRole("tooltip")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("tooltip")).toBeHidden();
  await expect(list).toBeVisible();
  await toggle.click();
  await expect(list).toBeHidden();
  await aligned(help);
  await expect(rail.locator(".group")).toHaveCSS("min-height", "0px");
  await toggle.click();
  for (const height of [740, 480]) {
    await page.setViewportSize({ width: 1100, height });
    await aligned(help);
    await list.evaluate((el) => {
      el.scrollTop = el.scrollHeight;
    });
    await expect(list.locator(".appname").last()).toBeInViewport();
    const footer = rail.locator(":scope > .dock, :scope > .identity");
    expect(
      await footer.evaluate((el) => {
        const style = getComputedStyle(el);
        return (
          style.borderTopWidth === "0px" ||
          style.borderTopColor === "rgba(0, 0, 0, 0)"
        );
      }),
    ).toBe(true);
    await expect(footer).not.toHaveCSS("background-color", "rgba(0, 0, 0, 0)");
    const box = await list.boundingBox();
    expect(box!.y + box!.height).toBeLessThanOrEqual(
      (await footer.boundingBox())!.y,
    );
    expect(await list.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
    await rail.screenshot({ path: info.outputPath("rail-" + height + ".png") });
  }
});

test("work log, preferences and live timing help sit beside their labels", async ({
  page,
}) => {
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await aligned(button("Scope and supported formats help"));
  await button("Settings").click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Work log" })
    .click();
  await aligned(page.locator("dialog .question"));
  await button("Close settings").click();
  await button("Start recording").click();
  await button("Record files and apps").click();
  await aligned(button("Timing help"));
});
