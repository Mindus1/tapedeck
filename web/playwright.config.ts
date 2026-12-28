// System and acceptance tests: headless Chromium against the static export. Each worker has a backend of its own
// (its own port, config and recordings folder), so tests in different workers never see each other's data.
// `pnpm test:e2e` builds the export first.
import { defineConfig, devices } from "@playwright/test";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const WORKERS = 4;
// The first worker's port, the others take the ones after it; fixtures.ts reads it too.
process.env.E2E_PORT ??= "8097";
const PORT = Number(process.env.E2E_PORT);
// set once by the main process; the workers it starts inherit it
process.env.TAPEDECK_E2E ??= mkdtempSync(join(tmpdir(), "tapedeck-e2e-"));
const dir = process.env.TAPEDECK_E2E;

export default defineConfig({
  testDir: "tests/e2e",
  workers: WORKERS,
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  // on a shared runner a test can run into its time limit; one that passes the second time is reported as flaky
  retries: process.env.CI ? 1 : 0,
  // CI: annotations, and an HTML report to download
  reporter: process.env.CI ? [["list"], ["github"], ["html", { open: "never" }]] : "list",
  use: {
    ...devices["Desktop Chrome"],
    viewport: { width: 1920, height: 1080 },
    locale: "en-US",
    headless: true,
    launchOptions: { args: ["--mute-audio"] },
    trace: "retain-on-failure",
  },
  webServer: Array.from({ length: WORKERS }, (_, worker) => ({
    command: "cargo run --quiet --manifest-path ../backend/Cargo.toml",
    url: `http://127.0.0.1:${PORT + worker}/api/auth/me`,
    timeout: 600_000,
    reuseExistingServer: false,
    env: {
      BIND: `127.0.0.1:${PORT + worker}`,
      CONFIG_DIR: join(dir, String(worker), "config"),
      RECORDINGS_DIR: join(dir, String(worker), "recordings"),
      WEB_DIR: join(process.cwd(), "out"),
      // the backend's own requests (Twitch, YouTube) go nowhere: the tests never reach a real service
      HTTP_PROXY: "http://127.0.0.1:9",
      HTTPS_PROXY: "http://127.0.0.1:9",
      NO_PROXY: "127.0.0.1,localhost",
    },
  })),
});
