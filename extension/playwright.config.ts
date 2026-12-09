import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./browser-tests",
  testMatch: "**/*.pw.ts",
  use: { baseURL: "http://127.0.0.1:4179", browserName: "chromium", headless: true, launchOptions: { channel: "chrome" } },
  webServer: { command: "node test-server.mjs", port: 4179, reuseExistingServer: !process.env.CI },
});
