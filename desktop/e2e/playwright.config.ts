// The desktop's end to end specs (#313): the real React app in WebKit, with Tauri's IPC answered
// from recordings the Rust command layer produced (replay.ts). Runs in the Playwright container:
//   npx playwright test -c e2e/playwright.config.ts
import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  testMatch: "*-313.spec.ts",
  outputDir: "../test-results",
  workers: 2,
  forbidOnly: true,
  // WebKit on a busy container takes a while; the authoring spec is long.
  timeout: 90_000,
  reporter: [["list"]],
  use: { baseURL: "http://localhost:4313", viewport: { width: 1280, height: 800 }, trace: "retain-on-failure" },
  projects: [{ name: "webkit", use: { ...devices["Desktop Safari"], viewport: { width: 1280, height: 800 } } }],
  webServer: { command: "npx vite --port 4313 --strictPort", cwd: "..", url: "http://localhost:4313", reuseExistingServer: false },
});
