import { test as base, type Page } from "@playwright/test";
import { fileURLToPath } from "node:url";

export { expect } from "@playwright/test";

// The shared synthetic host for the desktop screens, with one option.
// `sharing` makes the host report the sharing flag. Specs that run in every
// edition assert local wording only when it is off; with it on they check
// only that the local controls still work. The "sharing" project in
// playwright.config.ts runs some specs with it on.
//
// A session started on this host gets no saves while it runs. Specs that close
// its result with the "완료" button rely on that: with sharing, the result of
// a session with saves may show other controls.
const local = fileURLToPath(new URL("./local.js", import.meta.url));

export type HostOptions = { sharing: boolean };

/** Installs the synthetic host on a page before its next navigation. */
export async function installHost(page: Page, { sharing }: HostOptions) {
  await page.addInitScript(
    (options) => {
      Reflect.set(window, "__hhhFixture", options);
    },
    { sharing },
  );
  await page.addInitScript({ path: local });
}

export const test = base.extend<
  HostOptions & {
    /** Installs the host on `page`; add further init scripts after it. */
    host: () => Promise<void>;
    /** Installs the host on `page` and opens `url`. */
    boot: (url?: string) => Promise<void>;
  }
>({
  sharing: [false, { option: true }],
  host: async ({ page, sharing }, use) => {
    await use(() => installHost(page, { sharing }));
  },
  boot: async ({ page, host }, use) => {
    await use(async (url = "/") => {
      await host();
      await page.goto(url);
    });
  },
});

/**
 * Opens Settings from the control at the end of the rail. That control
 * either opens Settings itself or opens a menu that holds a Settings item.
 * Both carry the same local label, which follows the interface language:
 * pass "Settings" when the interface is in English.
 */
export async function openSettings(
  page: Page,
  label: "설정" | "Settings" = "설정",
) {
  const settings = page.getByRole("button", { name: label, exact: true });
  const control = page.locator(".identity");
  // Wait until either is on the page. If the rail control is a closed menu
  // trigger (aria-expanded="false"), open its menu first.
  await control.or(settings).first().waitFor();
  if (
    (await control.count()) &&
    (await control.getAttribute("aria-expanded")) === "false"
  )
    await control.click();
  await settings.click();
}
