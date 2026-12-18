import { defineConfig } from "@playwright/test";
import type { HostOptions } from "./e2e/fixtures/test.js";

// The "sharing" project runs these shared specs again with the option on.
// Together they cover every step that reads the option and Settings opened
// in both languages.
const withSharing = [
  "idleResume",
  "journal",
  "language",
  "recordingIndex",
  "runningApps",
  "sessionApps",
  "sharingFlag",
].map((name) => `**/${name}.spec.ts`);

export default defineConfig<HostOptions>({
  testDir: "e2e",
  // Specs that belong to one edition only live in these folders and run
  // from that edition's own configuration.
  testIgnore: ["online/**", "official/**"],
  workers: 1,
  use: {
    locale: "ko-KR",
    baseURL: "http://127.0.0.1:1420",
    channel: process.env.HHH_EDGE ? "msedge" : undefined,
  },
  projects: [
    { name: "local", use: { sharing: false } },
    { name: "sharing", testMatch: withSharing, use: { sharing: true } },
  ],
  webServer: {
    command: "pnpm --filter @hhh/desktop dev",
    url: "http://127.0.0.1:1420",
    reuseExistingServer: false,
  },
});
