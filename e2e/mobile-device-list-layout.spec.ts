import { once } from "node:events";
import * as fs from "node:fs";
import * as http from "node:http";
import type { AddressInfo } from "node:net";
import * as path from "node:path";
import { promisify } from "node:util";
import { expect, test, type Page } from "@playwright/test";
import { IPHONE_UA, assertZeroOverflow } from "./helpers/diagnostics";
import { WEB_DIST } from "./helpers/live-harness";

const IPAD_UA =
  "Mozilla/5.0 (iPad; CPU OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";

function mimeForExt(filePath: string): string {
  switch (path.extname(filePath).toLowerCase()) {
    case ".html":
      return "text/html; charset=utf-8";
    case ".js":
    case ".mjs":
      return "text/javascript; charset=utf-8";
    case ".css":
      return "text/css; charset=utf-8";
    case ".svg":
      return "image/svg+xml";
    case ".png":
      return "image/png";
    case ".woff2":
      return "font/woff2";
    case ".json":
      return "application/json; charset=utf-8";
    default:
      return "application/octet-stream";
  }
}

interface StaticServer {
  origin: string;
  port: number;
  close: () => Promise<void>;
}

async function startWebDistWithBeacon(): Promise<StaticServer> {
  if (!fs.existsSync(path.join(WEB_DIST, "index.html"))) {
    throw new Error(`Missing ${WEB_DIST}/index.html — run pnpm --filter @iwr/web build first`);
  }

  let port = 0;
  const server = http.createServer((req, res) => {
    const reqUrl = req.url ?? "/";
    if (reqUrl.startsWith("/iwr-beacon")) {
      res.writeHead(200, {
        "Content-Type": "application/json; charset=utf-8",
        "Access-Control-Allow-Origin": "*",
        "Cache-Control": "no-store",
      });
      res.end(
        JSON.stringify({
          t: "iwr-beacon",
          fingerprint: "1122334455667788",
          name: "Studio-Workstation-Long-Hostname-Pro-Max-Edition",
          platform: "macos",
          port,
          addrs: [`127.0.0.1:${port}`],
          mac: "AA:BB:CC:11:22:33",
        }),
      );
      return;
    }

    const cleanRel = decodeURIComponent(reqUrl.split("?")[0] || "/").replace(/^\/+/, "");
    const normalizedRoot = path.resolve(WEB_DIST);
    let target = path.resolve(normalizedRoot, cleanRel || "index.html");
    if (target !== normalizedRoot && !target.startsWith(normalizedRoot + path.sep)) {
      res.writeHead(403);
      res.end("Forbidden");
      return;
    }
    if (!fs.existsSync(target) || fs.statSync(target).isDirectory()) {
      target = path.join(normalizedRoot, "index.html");
    }
    res.writeHead(200, { "Content-Type": mimeForExt(target) });
    fs.createReadStream(target).pipe(res);
  });

  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  port = (server.address() as AddressInfo).port;
  const closeServer = promisify(server.close.bind(server));
  return {
    origin: `http://127.0.0.1:${port}`,
    port,
    close: () => closeServer(),
  };
}

async function seedDevicesStorage(page: Page, beaconPort: number, theme: "light" | "dark", language: "zh-CN" | "en" = "zh-CN") {
  await page.addInitScript(
    ({ port, th, lang }) => {
      const settings = {
        deviceName: "Test-Client",
        listenPort: 21120,
        lanDiscovery: true,
        allowIncoming: false,
        theme: th,
        language: lang,
      };
      window.localStorage.setItem("iwr.settings", JSON.stringify(settings));
      window.localStorage.setItem(
        "iwr.addressBook",
        JSON.stringify([
          {
            id: "ab-online-studio",
            alias: "Studio-Workstation-Ultra-Long-Display-Name-For-Truncation-Check",
            addr: `127.0.0.1:${port}`,
            fingerprint: "1122334455667788",
            mac: "AA:BB:CC:11:22:33",
            platform: "macos",
            note: "Primary studio workstation",
          },
          {
            id: "ab-offline-render",
            alias: "Render-Farm-Primary-Desktop-Node-With-Long-Alias",
            addr: "198.51.100.42:21120",
            fingerprint: "aabbccddeeff0011",
            mac: "AA:BB:CC:DD:EE:FF",
            platform: "windows",
            note: "GPU compute node",
          },
        ]),
      );
      window.localStorage.setItem(
        "iwr.recents",
        JSON.stringify([
          {
            addr: "203.0.113.19:21120",
            name: "Edge-Linux-Build-Server-With-Very-Long-Hostname-Alpha",
            fingerprint: "9988776655443322",
            platform: "linux",
            lastConnected: Date.now() - 10_000,
          },
          {
            addr: `127.0.0.1:${port}`,
            name: "Studio-Workstation-Long-Hostname-Pro-Max-Edition",
            fingerprint: "1122334455667788",
            platform: "macos",
            lastConnected: Date.now() - 30_000,
          },
        ]),
      );
    },
    { port: beaconPort, th: theme, lang: language },
  );
}

async function assertUnifiedTwoRowSingleLineActions(page: Page, label: string, minTouchHeight = 36) {
  const report = await page.evaluate((minH) => {
    const cards = Array.from(document.querySelectorAll<HTMLElement>(".iwr-device-card--unified"));
    const errors: string[] = [];
    if (cards.length === 0) {
      errors.push("Expected at least one .iwr-device-card--unified element");
      return { count: 0, errors };
    }

    for (let i = 0; i < cards.length; i++) {
      const card = cards[i]!;
      const cardRect = card.getBoundingClientRect();
      const row1 = card.querySelector<HTMLElement>(":scope > .iwr-list__main");
      const row2 = card.querySelector<HTMLElement>(":scope > .iwr-device-card__actions");
      if (!row1 || !row2) {
        errors.push(`card[${i}] missing Row 1 (.iwr-list__main) or Row 2 (.iwr-device-card__actions)`);
        continue;
      }

      const r1 = row1.getBoundingClientRect();
      const r2 = row2.getBoundingClientRect();

      // Row 1 strictly above Row 2, both enclosed inside the same card
      if (r1.top < cardRect.top - 1 || r1.bottom > cardRect.bottom + 1) {
        errors.push(`card[${i}] Row 1 vertical bounds outside card`);
      }
      if (r2.top < r1.bottom - 1) {
        errors.push(`card[${i}] Row 2 overlaps Row 1 (r2.top=${r2.top.toFixed(1)} < r1.bottom=${r1.bottom.toFixed(1)})`);
      }
      if (r2.bottom > cardRect.bottom + 2) {
        errors.push(`card[${i}] Row 2 bottom exceeds card bottom`);
      }

      // Name truncation stays within card bounds
      const nameEl = row1.querySelector<HTMLElement>(".iwr-list__name");
      if (nameEl) {
        const nr = nameEl.getBoundingClientRect();
        if (nr.right > cardRect.right + 1) {
          errors.push(`card[${i}] name overflows card right edge (${nr.right.toFixed(1)} > ${cardRect.right.toFixed(1)})`);
        }
      }

      // All visible buttons inside Row 2 sit on ONE single horizontal line (no 3rd-row wrap)
      const buttons = Array.from(row2.querySelectorAll<HTMLButtonElement>("button")).filter((btn) => {
        const s = window.getComputedStyle(btn);
        const br = btn.getBoundingClientRect();
        return s.display !== "none" && s.visibility !== "hidden" && br.width > 0 && br.height > 0;
      });
      if (buttons.length < 2) {
        errors.push(`card[${i}] expected >=2 visible buttons in Row 2, got ${buttons.length}`);
        continue;
      }

      const firstCenterY = buttons[0]!.getBoundingClientRect().top + buttons[0]!.getBoundingClientRect().height / 2;
      let prevRight = -Infinity;
      for (const btn of buttons) {
        const br = btn.getBoundingClientRect();
        const centerY = br.top + br.height / 2;
        if (Math.abs(centerY - firstCenterY) > 4) {
          errors.push(
            `card[${i}] button "${btn.getAttribute("aria-label") || btn.textContent?.trim()}" wrapped onto another row (centerY=${centerY.toFixed(1)} vs ${firstCenterY.toFixed(1)})`,
          );
        }
        if (br.left < cardRect.left - 1 || br.right > cardRect.right + 1) {
          errors.push(
            `card[${i}] button "${btn.getAttribute("aria-label") || btn.textContent?.trim()}" overflows card width [${br.left.toFixed(1)}..${br.right.toFixed(1)}] vs [${cardRect.left.toFixed(1)}..${cardRect.right.toFixed(1)}]`,
          );
        }
        if (br.left < prevRight - 1) {
          errors.push(
            `card[${i}] button "${btn.getAttribute("aria-label") || btn.textContent?.trim()}" overlaps previous button horizontally`,
          );
        }
        if (br.height < minH - 0.5) {
          errors.push(
            `card[${i}] button "${btn.getAttribute("aria-label") || btn.textContent?.trim()}" height ${br.height.toFixed(1)}px < ${minH}px`,
          );
        }
        prevRight = br.right;
      }
    }

    return { count: cards.length, errors };
  }, minTouchHeight);

  expect(report.count, `${label}: expected unified cards`).toBeGreaterThanOrEqual(4);
  expect(report.errors, `${label}: unified card layout issues:\n${report.errors.join("\n")}`).toEqual([]);
}

test.describe("Mobile & Responsive Device List Unified 2-Row Card Layout", () => {
  let srv: StaticServer | null = null;

  test.beforeAll(async () => {
    srv = await startWebDistWithBeacon();
  });

  test.afterAll(async () => {
    if (srv) {
      await srv.close();
      srv = null;
    }
  });

  const shotsDir = process.env.IWR_LAYOUT_SHOTS_DIR || "";

  for (const vp of [
    { label: "mobile-320x568", width: 320, height: 568, ua: IPHONE_UA, expectOverflowMenu: true, theme: "light" as const },
    { label: "mobile-375x812", width: 375, height: 812, ua: IPHONE_UA, expectOverflowMenu: true, theme: "light" as const },
    { label: "mobile-375x812-dark", width: 375, height: 812, ua: IPHONE_UA, expectOverflowMenu: true, theme: "dark" as const },
    { label: "mobile-390x844", width: 390, height: 844, ua: IPHONE_UA, expectOverflowMenu: true, theme: "light" as const },
    { label: "tablet-768x1024", width: 768, height: 1024, ua: IPAD_UA, expectOverflowMenu: false, theme: "light" as const },
  ]) {
    test(`${vp.label}: unified 2-row cards, single-row non-wrapping actions & zero overflow`, async ({ browser }) => {
      const context = await browser.newContext({
        viewport: { width: vp.width, height: vp.height },
        deviceScaleFactor: 2,
        isMobile: true,
        hasTouch: true,
        userAgent: vp.ua,
        colorScheme: vp.theme,
      });
      try {
        const page = await context.newPage();
        await seedDevicesStorage(page, srv!.port, vp.theme);
        await page.goto(`${srv!.origin}/#/devices`);

        await expect(page.locator(".iwr-devices")).toBeVisible();
        // Wait for LAN beacon peer + AddressBook + Recents to render
        await expect(page.getByRole("region", { name: "局域网在线" }).locator(".iwr-device-card")).toHaveCount(1);
        await expect(page.getByRole("region", { name: "地址簿" }).locator(".iwr-device-card")).toHaveCount(2);
        await expect(page.getByRole("region", { name: "最近连接" }).locator(".iwr-device-card")).toHaveCount(2);

        await assertZeroOverflow(page, vp.label);
        await assertUnifiedTwoRowSingleLineActions(page, vp.label, 36);

        if (shotsDir) {
          fs.mkdirSync(shotsDir, { recursive: true });
          await page.screenshot({
            path: path.join(shotsDir, `${vp.label}.png`),
            fullPage: true,
            animations: "disabled",
          });
        }

        const bookSection = page.getByRole("region", { name: "地址簿" });
        if (vp.expectOverflowMenu) {
          const moreBtn = bookSection.getByRole("button", { name: "更多操作" }).first();
          await expect(moreBtn).toBeVisible();
          await moreBtn.click();

          const menu = page.getByRole("menu", { name: "更多操作" });
          await expect(menu).toBeVisible();
          const menuBox = (await menu.boundingBox())!;
          expect(menuBox.x).toBeGreaterThanOrEqual(0);
          expect(menuBox.y).toBeGreaterThanOrEqual(0);
          expect(menuBox.x + menuBox.width).toBeLessThanOrEqual(vp.width + 1);
          expect(menuBox.y + menuBox.height).toBeLessThanOrEqual(vp.height + 1);
          await expect(menu.getByRole("menuitem", { name: "编辑" })).toBeVisible();
          await expect(menu.getByRole("menuitem", { name: "删除" })).toBeVisible();

          if (shotsDir && vp.label === "mobile-375x812") {
            await page.screenshot({
              path: path.join(shotsDir, `${vp.label}-menu-open.png`),
              animations: "disabled",
            });
          }

          await page.keyboard.press("Escape");
          await expect(menu).toBeHidden();
        } else {
          await expect(bookSection.getByRole("button", { name: "更多操作" })).toHaveCount(0);
          await expect(bookSection.getByRole("button", { name: "编辑" }).first()).toBeVisible();
          await expect(bookSection.getByRole("button", { name: "删除" }).first()).toBeVisible();
        }
      } finally {
        await context.close();
      }
    });
  }

  test("narrow web (375x812) & wide desktop (1280x800): unified mobile card on narrow web, zero regression on desktop", async ({
    browser,
  }) => {
    // Narrow web viewport (desktop UA resized to 375px)
    const narrowCtx = await browser.newContext({
      viewport: { width: 375, height: 812 },
      colorScheme: "light",
    });
    try {
      const page = await narrowCtx.newPage();
      await seedDevicesStorage(page, srv!.port, "light", "en");
      await page.goto(`${srv!.origin}/#/devices`);
      await expect(page.getByRole("region", { name: "Address book" }).locator(".iwr-device-card")).toHaveCount(2);
      await assertZeroOverflow(page, "narrow-web-375x812-en");
      await assertUnifiedTwoRowSingleLineActions(page, "narrow-web-375x812-en", 36);
      await expect(
        page.getByRole("region", { name: "Address book" }).getByRole("button", { name: "More actions" }).first(),
      ).toBeVisible();
      if (shotsDir) {
        fs.mkdirSync(shotsDir, { recursive: true });
        await page.screenshot({
          path: path.join(shotsDir, "narrow-web-375x812-en.png"),
          fullPage: true,
          animations: "disabled",
        });
      }
    } finally {
      await narrowCtx.close();
    }

    // Wide desktop viewport (1280x800)
    const desktopCtx = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      colorScheme: "light",
    });
    try {
      const page = await desktopCtx.newPage();
      await seedDevicesStorage(page, srv!.port, "light");
      await page.goto(`${srv!.origin}/#/devices`);
      await expect(page.getByRole("region", { name: "地址簿" }).locator(".iwr-device-card")).toHaveCount(2);
      await assertZeroOverflow(page, "desktop-1280x800");
      await expect(page.locator(".iwr-device-card--unified")).toHaveCount(0);
      await expect(page.getByRole("button", { name: "更多操作" })).toHaveCount(0);

      // Verify desktop 2-column Bento layout preserved (left LAN + right Address Book side by side)
      const lanBox = (await page.getByRole("region", { name: "局域网在线" }).boundingBox())!;
      const bookBox = (await page.getByRole("region", { name: "地址簿" }).boundingBox())!;
      expect(bookBox.x).toBeGreaterThan(lanBox.x + lanBox.width - 2);

      if (shotsDir) {
        fs.mkdirSync(shotsDir, { recursive: true });
        await page.screenshot({
          path: path.join(shotsDir, "desktop-1280x800.png"),
          animations: "disabled",
        });
      }
    } finally {
      await desktopCtx.close();
    }
  });
});
