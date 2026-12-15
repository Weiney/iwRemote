import * as fs from "node:fs";
import * as path from "node:path";
import { defineConfig } from "@playwright/test";

function resolveChromiumChannel(): "msedge" | "chrome" | undefined {
  if (process.platform === "win32") {
    const pwCache = path.join(process.env.LOCALAPPDATA || "", "ms-playwright");
    if (!fs.existsSync(pwCache)) {
      if (fs.existsSync("C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe")) {
        return "msedge";
      }
      if (fs.existsSync("C:/Program Files/Google/Chrome/Application/chrome.exe")) {
        return "chrome";
      }
    }
  } else if (process.platform === "darwin") {
    const pwCache = path.join(process.env.HOME || "", "Library/Caches/ms-playwright");
    const hasHeadlessShell =
      fs.existsSync(pwCache) &&
      fs.readdirSync(pwCache).some((entry) => entry.startsWith("chromium_headless_shell"));
    if (!hasHeadlessShell && fs.existsSync("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")) {
      return "chrome";
    }
  }
  return undefined;
}

const channel = resolveChromiumChannel();

export default defineConfig({
  testDir: "./e2e",
  timeout: 90_000,
  expect: {
    timeout: 15_000,
  },
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: "list",
  use: {
    browserName: "chromium",
    ...(channel ? { channel } : {}),
    headless: true,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
});
