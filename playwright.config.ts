import { defineConfig } from "@playwright/test";
export default defineConfig({
  testDir: "e2e",
  workers: 1,
  use: {
    locale: "ko-KR",
    baseURL: "http://127.0.0.1:1420",
    channel: process.env.HHH_EDGE ? "msedge" : undefined,
  },
  webServer: {
    command: "pnpm --filter @hhh/desktop dev",
    url: "http://127.0.0.1:1420",
    reuseExistingServer: false,
  },
});
