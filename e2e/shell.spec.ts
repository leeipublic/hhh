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
