import { test, expect } from "@playwright/test";

test("scrollbar activity belongs only to the scrolled surface", async ({
  page,
}) => {
  await page.goto("/");
  await page.waitForSelector("#root > *");
  await page.evaluate(() => {
    for (const id of ["outer", "inner"]) {
      const node = document.createElement("div");
      node.id = id;
      node.style.cssText =
        "position:fixed;top:0;left:0;height:80px;width:80px;overflow:auto";
      node.innerHTML = "<p style='height:400px'>sample</p>";
      (document.querySelector("#outer") || document.body).append(node);
    }
    document.getElementById("inner")!.scrollTop = 50;
  });
  const inner = page.locator("#inner");
  await expect(inner).toHaveAttribute("data-scrolling", "true");
  await expect(page.locator("#outer")).not.toHaveAttribute(
    "data-scrolling",
    "true",
  );
  await expect(inner).not.toHaveAttribute("data-scrolling", "true");
  await expect(inner).toHaveJSProperty("scrollTop", 50);
  await expect(page.locator("#window-bar")).toHaveCount(0);
});

test("the app root fills the window, less the caption bar when there is one", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1100, height: 740 });
  await page.addInitScript({ path: "e2e/fixtures/local.js" });
  await page.goto("/");
  const root = page.locator(".appRoot");
  await expect(root.locator(".nowCard")).toBeVisible();
  const measure = () =>
    root.evaluate((el) => {
      const view = el.lastElementChild!.getBoundingClientRect();
      return {
        display: getComputedStyle(el).display,
        height: el.getBoundingClientRect().height,
        viewBottom: view.bottom,
      };
    });
  expect(await measure()).toEqual({
    display: "flex",
    height: 740,
    viewBottom: 740,
  });
  // The integrated Windows caption bar is 32 pixels tall above the root.
  await page.evaluate(() => {
    const bar = document.createElement("div");
    bar.id = "window-bar";
    document.body.prepend(bar);
    document.documentElement.classList.add("integrated");
  });
  expect(await measure()).toEqual({
    display: "flex",
    height: 708,
    viewBottom: 740,
  });
});
