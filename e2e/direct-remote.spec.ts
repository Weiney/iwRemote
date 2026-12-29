import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { installDesktopBridge } from "./helpers/desktop-bridge";
import {
  IPHONE_UA,
  PNG_MAGIC,
  assertZeroOverflow,
  assertZeroVerticalScroll,
  readCanvasDiagnostics,
} from "./helpers/diagnostics";
import { SCREENSHOT_DIR, startLiveHarness, type LiveHarness } from "./helpers/live-harness";

const IPAD_UA =
  "Mozilla/5.0 (iPad; CPU OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";

const QA_CAPTURE_DIR =
  process.env.IWR_QA_CAPTURE_DIR ?? path.join(os.tmpdir(), "iwremote-qa-captures");

test.describe("iwRemote v3 Serverless Direct P2P & 7-Viewport Zero-Overflow E2E", () => {
  let harness: LiveHarness | null = null;

  test.afterEach(async () => {
    if (harness) {
      const active = harness;
      harness = null;
      await active.stop();
    }
  });

  test("Spec 1: Desktop Direct P2P control, wrong-password guard, input injection, and bidirectional file transfer", async ({
    browser,
  }) => {
    harness = await startLiveHarness();
    const { host, uiOrigin, tmpDir, hostDlDir, controllerDlDir, inputLogFile } = harness;

    // Seed a 96 KiB binary file in host downloads for controller download verification
    const hostSeedBytes = Buffer.alloc(96 * 1024);
    for (let i = 0; i < hostSeedBytes.length; i++) {
      hostSeedBytes[i] = (i * 31 + 17) & 0xff;
    }
    const hostSeedPath = path.join(hostDlDir, "host-report.bin");
    fs.writeFileSync(hostSeedPath, hostSeedBytes);

    // Prepare two distinct >64 KiB upload payloads with the same filename to verify multi-chunk upload + non-overwrite rename
    const uploadDir1 = path.join(tmpDir, "upload-src-1");
    const uploadDir2 = path.join(tmpDir, "upload-src-2");
    fs.mkdirSync(uploadDir1, { recursive: true });
    fs.mkdirSync(uploadDir2, { recursive: true });

    const uploadBytesV1 = Buffer.alloc(150 * 1024);
    const uploadBytesV2 = Buffer.alloc(140 * 1024);
    for (let i = 0; i < uploadBytesV1.length; i++) uploadBytesV1[i] = (i * 13 + 7) & 0xff;
    for (let i = 0; i < uploadBytesV2.length; i++) uploadBytesV2[i] = (251 - ((i * 19) & 0xff)) & 0xff;

    const uploadFile1 = path.join(uploadDir1, "payload.bin");
    const uploadFile2 = path.join(uploadDir2, "payload.bin");
    fs.writeFileSync(uploadFile1, uploadBytesV1);
    fs.writeFileSync(uploadFile2, uploadBytesV2);

    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      colorScheme: "dark",
    });
    try {
      await installDesktopBridge(context, {
        port: host.port,
        fingerprint: host.fingerprint,
        tempPassword: host.tempPassword,
        theme: "dark",
      });

      const page = await context.newPage();
      await page.goto(`${uiOrigin}/#/`);

      await expect(page.getByTestId("desktop-titlebar")).toBeVisible();
      await expect(page.locator(".iwr-host")).toBeVisible();
      await expect(page.locator(".iwr-connect")).toBeVisible();
      await expect(page.locator(".iwr-lan")).toContainText("LivingRoom Workstation");
      await expect(page.locator(".iwr-lan")).not.toContainText("LivingRoom-PC");
      await expect(page.locator(".iwr-recents")).not.toContainText("LivingRoom Workstation");

      // 1. Wrong password surfaces auth error from live Rust host
      await page.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
      await page.getByLabel("连接密码").fill("wrong9");
      await page.locator('.iwr-connect__form button[type="submit"]').click();

      const authAlert = page.locator('[role="dialog"] [role="alert"]');
      await expect(authAlert).toContainText("密码错误");

      // 2. Authenticate with real temporary password + check 记住密码 inside AuthDialog
      await page.locator("#iwr-viewer-auth-pw").fill(host.tempPassword);
      await page.locator('[role="dialog"] input[type="checkbox"]').check();
      await page.locator('[role="dialog"] button[type="submit"]').click();

      await expect(page.getByTestId("viewer-toolbar")).toBeVisible();

      // 3. Verify live encrypted 0x03 JPEG frames rendered onto <canvas data-testid="remote-canvas">
      await expect
        .poll(async () => readCanvasDiagnostics(page), { timeout: 15_000 })
        .toMatchObject({
          width: 1280,
          height: 720,
        });
      const diag = await readCanvasDiagnostics(page);
      expect(diag.nonZeroSamples).toBeGreaterThan(20);
      expect(diag.distinctColors).toBeGreaterThan(4);

      await page.mouse.move(640, 24);
      await expect(page.getByTestId("viewer-toolbar")).toBeVisible();
      await page.screenshot({
        path: path.join(SCREENSHOT_DIR, "v3-desktop-viewer.png"),
        animations: "disabled",
      });

      // 4. Inject mouse move, click, and keyboard key on <canvas> and verify Rust host JSONL log
      const stageBox = await page.getByTestId("viewer-stage").boundingBox();
      expect(stageBox).not.toBeNull();
      const clickX = stageBox!.x + stageBox!.width / 2;
      const clickY = stageBox!.y + stageBox!.height / 2;
      await page.mouse.move(clickX - 30, clickY - 20);
      await page.mouse.click(clickX, clickY);
      await page.keyboard.press("KeyA");

      await expect
        .poll(
          () => {
            if (!fs.existsSync(inputLogFile)) return { moveAbs: false, down: false, up: false, keyA: false };
            const lines = fs
              .readFileSync(inputLogFile, "utf8")
              .trim()
              .split(/\r?\n/)
              .filter(Boolean)
              .map((l) => JSON.parse(l) as { op: string; down?: boolean; code?: string });
            return {
              moveAbs: lines.some((e) => e.op === "moveAbs"),
              down: lines.some((e) => e.op === "mouseButton" && e.down === true),
              up: lines.some((e) => e.op === "mouseButton" && e.down === false),
              keyA:
                lines.some((e) => e.op === "key" && e.code === "KeyA" && e.down === true) &&
                lines.some((e) => e.op === "key" && e.code === "KeyA" && e.down === false),
            };
          },
          { timeout: 10_000 },
        )
        .toEqual({ moveAbs: true, down: true, up: true, keyA: true });

      // Verify Mouse Back (button=3) on remote canvas does NOT trigger browser history back out of #/view/*
      const viewHashBefore = await page.evaluate(() => window.location.hash);
      expect(viewHashBefore).toMatch(/^#\/view\//);
      await page.evaluate(() => {
        const canvas = document.querySelector('[data-testid="remote-canvas"]');
        if (!canvas) throw new Error("remote-canvas missing");
        const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 3 });
        const up = new MouseEvent("mouseup", { bubbles: true, cancelable: true, button: 3 });
        const aux = new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 3 });
        const downPrevented = !canvas.dispatchEvent(down);
        const upPrevented = !canvas.dispatchEvent(up);
        const auxPrevented = !canvas.dispatchEvent(aux);
        if (!downPrevented || !upPrevented || !auxPrevented) {
          throw new Error(`Mouse Back events not prevented: down=${downPrevented} up=${upPrevented} aux=${auxPrevented}`);
        }
      });
      expect(await page.evaluate(() => window.location.hash)).toBe(viewHashBefore);

      // 5. Open File Manager drawer, create remote folder, upload binary file twice (verifying non-overwrite rename), and download seed file
      await page.mouse.move(640, 24);
      await page.locator('[data-testid="viewer-toolbar"] button[aria-label="文件传输"]').click();
      const drawer = page.getByTestId("viewer-file-drawer");
      await expect(drawer).toBeVisible();
      await expect(drawer).toContainText("host-report.bin");

      // Create remote subfolder via 新建文件夹, enter it, then navigate back via 上一级
      await drawer.getByRole("button", { name: "新建文件夹" }).click();
      const mkdirInput = drawer.locator(".iwr-mkdir-bar__input");
      await expect(mkdirInput).toBeVisible();
      await mkdirInput.fill("e2e-sub");
      await mkdirInput.press("Enter");
      await expect(drawer).toContainText("e2e-sub", { timeout: 10_000 });
      expect(fs.existsSync(path.join(hostDlDir, "e2e-sub"))).toBe(true);
      await drawer.locator(".iwr-entry", { hasText: "e2e-sub" }).click();
      await expect(drawer).toContainText("e2e-sub");
      await drawer.getByRole("button", { name: "上一级" }).click();
      await expect(drawer).toContainText("host-report.bin", { timeout: 10_000 });

      const fcPromise1 = page.waitForEvent("filechooser");
      await drawer.getByRole("button", { name: "选择文件", exact: true }).click();
      const fc1 = await fcPromise1;
      await fc1.setFiles(uploadFile1);

      const uploadedDest1 = path.join(hostDlDir, "payload.bin");
      await expect
        .poll(() => (fs.existsSync(uploadedDest1) ? fs.statSync(uploadedDest1).size : -1), {
          timeout: 15_000,
        })
        .toBe(uploadBytesV1.length);
      expect(Buffer.compare(fs.readFileSync(uploadedDest1), uploadBytesV1)).toBe(0);

      // Second upload with same filename -> must save as payload (1).bin without overwriting payload.bin
      const fcPromise2 = page.waitForEvent("filechooser");
      await drawer.getByRole("button", { name: "选择文件", exact: true }).click();
      const fc2 = await fcPromise2;
      await fc2.setFiles(uploadFile2);

      const uploadedDest2 = path.join(hostDlDir, "payload (1).bin");
      await expect
        .poll(() => (fs.existsSync(uploadedDest2) ? fs.statSync(uploadedDest2).size : -1), {
          timeout: 15_000,
        })
        .toBe(uploadBytesV2.length);
      expect(Buffer.compare(fs.readFileSync(uploadedDest1), uploadBytesV1)).toBe(0);
      expect(Buffer.compare(fs.readFileSync(uploadedDest2), uploadBytesV2)).toBe(0);

      // Download host-report.bin from Rust host to Desktop controller download sink
      const seedRow = drawer.locator(".iwr-entry", { hasText: "host-report.bin" });
      await seedRow.getByRole("button", { name: "下载" }).click();

      const downloadedPath = path.join(controllerDlDir, "host-report.bin");
      await expect
        .poll(() => (fs.existsSync(downloadedPath) ? fs.statSync(downloadedPath).size : -1), {
          timeout: 15_000,
        })
        .toBe(hostSeedBytes.length);
      expect(Buffer.compare(fs.readFileSync(downloadedPath), hostSeedBytes)).toBe(0);

      // Click 打开所在位置 on completed download item and verify native revealDownload received saved path
      const revealBtn = drawer.getByRole("button", { name: "打开所在位置" }).first();
      await expect(revealBtn).toBeVisible();
      await revealBtn.click();
      await expect
        .poll(() =>
          page.evaluate(() => (window as unknown as { __IWR_E2E_REVEALED__?: string[] }).__IWR_E2E_REVEALED__ ?? []),
        )
        .toContain(downloadedPath);

      // Press Escape while FileDrawer is open -> closes drawer locally WITHOUT leaking Escape to host input log
      const escCountBefore = fs.existsSync(inputLogFile)
        ? fs
            .readFileSync(inputLogFile, "utf8")
            .trim()
            .split(/\r?\n/)
            .filter((l) => l.includes('"Escape"')).length
        : 0;
      await page.keyboard.press("Escape");
      await expect(drawer).toBeHidden();
      await page.waitForTimeout(150);
      const escCountAfter = fs.existsSync(inputLogFile)
        ? fs
            .readFileSync(inputLogFile, "utf8")
            .trim()
            .split(/\r?\n/)
            .filter((l) => l.includes('"Escape"')).length
        : 0;
      expect(escCountAfter).toBe(escCountBefore);

      // 5b. Open TerminalDrawer (@xterm/xterm@6.0.0 + live Rust PTY) and verify iOS Chinese IME U+00A0 space recovery
      await page.mouse.move(640, 24);
      await page.locator('[data-testid="viewer-toolbar"] button[aria-label="远程终端"]').click();
      const termDrawer = page.getByTestId("viewer-terminal-drawer");
      await expect(termDrawer).toBeVisible();
      await expect(termDrawer.locator(".iwr-term-tab__dot--ready")).toBeVisible({ timeout: 15_000 });
      const helperTextarea = termDrawer.locator(".xterm-helper-textarea");
      await expect(helperTextarea).toBeAttached({ timeout: 10_000 });
      await helperTextarea.focus();
      await page.keyboard.type("echo");
      await helperTextarea.evaluate(async (el) => {
        const ta = el as HTMLTextAreaElement;
        const dispatchNbsp = () => {
          ta.dispatchEvent(new KeyboardEvent("keydown", { key: "\u00a0", keyCode: 0, bubbles: true, cancelable: true }));
          ta.dispatchEvent(
            new InputEvent("beforeinput", { inputType: "insertText", data: "\u00a0", composed: true, bubbles: true }),
          );
          ta.dispatchEvent(
            new InputEvent("input", { inputType: "insertText", data: "\u00a0", composed: true, bubbles: true }),
          );
        };
        dispatchNbsp();
        ta.dispatchEvent(new CompositionEvent("compositionstart", { data: "", bubbles: true }));
        ta.value = "你好";
        ta.dispatchEvent(new CompositionEvent("compositionupdate", { data: "你好", bubbles: true }));
        await new Promise((r) => setTimeout(r, 15));
        ta.dispatchEvent(new CompositionEvent("compositionend", { data: "你好", bubbles: true }));
        await new Promise((r) => setTimeout(r, 15));
        dispatchNbsp();
      });
      await page.keyboard.type("iwr_ime_space_ok");
      await page.keyboard.press("Enter");
      await expect
        .poll(
          async () => {
            await termDrawer.getByTestId("terminal-header-copy-btn").click();
            const pre = termDrawer.getByTestId("terminal-selectable-output");
            const text = (await pre.count()) > 0 ? (await pre.textContent()) ?? "" : "";
            await termDrawer.getByTestId("terminal-copy-done-btn").click();
            return /^你好 iwr_ime_space_ok$/m.test(text);
          },
          { timeout: 10_000 },
        )
        .toBe(true);
      await page.getByTestId("viewer-terminal-drawer-backdrop").click();
      await expect(termDrawer).toBeHidden();

      // 6. Clean disconnect returns to Desktop Home, verify 1-click bookmark on DevicesPage, and host remains healthy
      await page.mouse.move(640, 24);
      await page.locator('[data-testid="viewer-toolbar"] button[aria-label="断开"]').click();
      await expect(page.locator(".iwr-host")).toBeVisible();

      await page.locator('a[href="#/devices"]').click();
      await expect(page.locator(".iwr-devices")).toBeVisible();
      const macBookRow = page.locator(".iwr-list__item", { hasText: "MacBook-Pro-M4" }).first();
      await macBookRow.getByRole("button", { name: "收藏至地址簿" }).click();
      const bookDialog = page.locator('[role="dialog"]');
      await expect(bookDialog).toBeVisible();
      await expect(bookDialog.locator('input[value="MacBook-Pro-M4"]')).toBeVisible();
      await bookDialog.getByRole("button", { name: "保存" }).click();
      await expect(bookDialog).toBeHidden();
      await expect(page.locator(".iwr-devices")).toContainText("MacBook-Pro-M4");

      const healthAfter = await fetch(`http://127.0.0.1:${host.port}/healthz`);
      expect(healthAfter.status).toBe(200);
    } finally {
      await context.close();
    }
  });

  test("Spec 2: iOS Mobile iwr:// deep link, fingerprint_mismatch guard, portrait/landscape VDD sync, Privacy Curtain, Workbench & Lossless PNG screenshot", async ({
    browser,
  }) => {
    harness = await startLiveHarness({ keepTempPassword: true });
    const { host, uiOrigin } = harness;

    const context = await browser.newContext({
      viewport: { width: 393, height: 852 },
      deviceScaleFactor: 2,
      isMobile: true,
      hasTouch: true,
      userAgent: IPHONE_UA,
      colorScheme: "dark",
      acceptDownloads: true,
    });

    try {
      const page = await context.newPage();

      // 1. Review Focus #1: Forged fingerprint must immediately abort with fingerprint_mismatch BEFORE authenticating
      await page.goto(
        `${uiOrigin}/#/connect?addr=127.0.0.1:${host.port}&fp=deadbeefcafebabe&pwd=${encodeURIComponent(host.tempPassword)}&vd=auto`,
      );
      await expect(page.locator(".iwr-connect")).toContainText("已识别直连配置");
      await page.locator('.iwr-connect__form button[type="submit"]').click();

      const mismatchAlert = page.locator('[data-testid="viewer-root"] [role="alert"]');
      await expect(mismatchAlert).toContainText("指纹校验失败");
      // Security: fingerprint mismatch intentionally hides 重新连接 to avoid retrying into an untrusted peer
      await expect(page.getByRole("button", { name: "重新连接" })).toHaveCount(0);
      await expect(page.locator("#iwr-viewer-auth-pw")).toHaveCount(0);
      await page.getByRole("button", { name: "关闭" }).click();
      await expect(page.locator(".iwr-connect")).toBeVisible();

      // Recoverable connection failure (unreachable port) exposes 重新连接 alongside 关闭
      await page.getByLabel("目标地址").fill("127.0.0.1:1");
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      await expect(page.getByRole("button", { name: "重新连接" })).toBeVisible({ timeout: 10_000 });
      await page.getByRole("button", { name: "关闭" }).click();
      await expect(page.locator(".iwr-connect")).toBeVisible();
      const staleRemove = page.locator('.iwr-recents button[aria-label="移除"]');
      if ((await staleRemove.count()) > 0) {
        await staleRemove.first().click();
      }

      // Seed 2 quick-connect devices in address book so left corner radial fan renders multi-device orbs + 新连接
      await page.evaluate(() => {
        window.localStorage.setItem(
          "iwr.addressBook",
          JSON.stringify([
            {
              id: "seed-mac",
              addr: "192.168.1.88:21120",
              fingerprint: "aabbccddeeff0011",
              alias: "Mac Studio",
              platform: "macos",
            },
            {
              id: "seed-linux",
              addr: "192.168.1.99:21120",
              fingerprint: "1122334455667788",
              alias: "Lab Linux",
              platform: "linux",
            },
          ]),
        );
      });
      await page.reload();
      await expect(page.locator(".iwr-connect")).toBeVisible();

      // 2. Real iwr:// deep link wakeup + Mobile Home screenshot
      const realDirectLink = `iwr://connect?addr=127.0.0.1:${host.port}&fp=${host.fingerprint}&pwd=${encodeURIComponent(host.tempPassword)}&vd=auto`;
      await page.evaluate((link) => {
        window.dispatchEvent(new CustomEvent("iwr:deep-link", { detail: link }));
      }, realDirectLink);

      await expect(page.locator(".iwr-connect")).toContainText("已识别直连配置");
      await assertZeroOverflow(page, "Mobile 393x852 Home (iwr:// recognized)");
      await page.screenshot({
        path: path.join(SCREENSHOT_DIR, "v4-mobile-393x852-home.png"),
        animations: "disabled",
      });

      // Connect and verify portrait virtual display (width < height) created on Rust host
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      const island = page.getByTestId("mobile-dynamic-island");
      await expect(island).toBeVisible();
      await expect(island).toContainText(/虚拟屏|Snug/);

      await expect
        .poll(
          async () => {
            const d = await readCanvasDiagnostics(page);
            return d.width > 0 && d.height > 0 && d.width < d.height && d.nonZeroSamples > 10;
          },
          { timeout: 15_000 },
        )
        .toBe(true);

      const portraitDims = await readCanvasDiagnostics(page);
      expect(portraitDims.width).toBe(1080);
      expect(portraitDims.height).toBe(2028);

      // Verify bottom Dynamic Island + Quick Dock Bar mutual-occlusion & symmetric edge-pebble morph
      const dockBar = page.getByTestId("mobile-dock-bar");
      await expect(dockBar).toBeVisible();
      await expect(island).not.toHaveClass(/iwr-island--collapsed/);
      await expect(dockBar).toHaveClass(/iwr-dock-bar--collapsed/);
      await expect
        .poll(async () => {
          const ib = await island.boundingBox();
          const db = await dockBar.boundingBox();
          if (!ib || !db) return false;
          return (
            ib.y > 500 &&
            Math.round(ib.height) === 54 &&
            Math.round(db.height) === 54 &&
            Math.round(db.width) === 54 &&
            ib.x + ib.width + 8 <= db.x
          );
        })
        .toBe(true);

      const snugBar = page.getByTestId("snug-stage-bar");
      await expect(snugBar).toBeVisible();
      const [canvasBox, snugBox, ib, db] = await Promise.all([
        page.locator(".iwr-stage__canvas").boundingBox(),
        snugBar.boundingBox(),
        island.boundingBox(),
        dockBar.boundingBox(),
      ]);
      expect(canvasBox).not.toBeNull();
      expect(snugBox).not.toBeNull();
      expect(ib).not.toBeNull();
      expect(db).not.toBeNull();
      expect(canvasBox!.y + canvasBox!.height).toBeLessThanOrEqual(snugBox!.y + 0.5);
      expect(snugBox!.y + snugBox!.height).toBeLessThanOrEqual(Math.min(ib!.y, db!.y) + 0.5);

      await dockBar.locator('button[aria-label="展开快捷栏"]').click();
      await expect(dockBar).not.toHaveClass(/iwr-dock-bar--collapsed/);
      await expect(island).toHaveClass(/iwr-island--collapsed/);
      await expect
        .poll(async () => {
          const ib = await island.boundingBox();
          const db = await dockBar.boundingBox();
          if (!ib || !db) return false;
          return (
            ib.x <= 32 &&
            Math.round(ib.height) === 54 &&
            Math.round(ib.width) === 54 &&
            Math.round(db.height) === 54 &&
            ib.x + ib.width + 8 <= db.x
          );
        })
        .toBe(true);

      await island.locator('button[aria-label="展开状态胶囊"]').click();
      await expect(island).not.toHaveClass(/iwr-island--collapsed/);
      await expect(dockBar).toHaveClass(/iwr-dock-bar--collapsed/);
      await expect
        .poll(async () => {
          const ib = await island.boundingBox();
          const db = await dockBar.boundingBox();
          if (!ib || !db) return false;
          return (
            ib.y > 500 &&
            Math.round(ib.height) === 54 &&
            Math.round(db.height) === 54 &&
            Math.round(db.width) === 54 &&
            ib.x + ib.width + 8 <= db.x
          );
        })
        .toBe(true);

      await page.screenshot({
        path: path.join(SCREENSHOT_DIR, "v4-mobile-393x852-viewer-portrait.png"),
        animations: "disabled",
      });

      // 3. Rotate iPhone viewport to 852x393 and assert live virtual display + canvas STAY locked in portrait
      await page.evaluate(async () => {
        if (document.fullscreenElement) await document.exitFullscreen().catch(() => {});
      });
      await page.setViewportSize({ width: 852, height: 393 });
      await page.waitForTimeout(350);
      const lockedPortrait = await readCanvasDiagnostics(page);
      expect(lockedPortrait.width).toBe(1080);
      expect(lockedPortrait.height).toBe(2028);
      expect(lockedPortrait.width).toBeLessThan(lockedPortrait.height);
      expect(lockedPortrait.nonZeroSamples).toBeGreaterThan(10);

      // Restore portrait viewport for sheet interactions
      await page.evaluate(async () => {
        if (document.fullscreenElement) await document.exitFullscreen().catch(() => {});
      });
      await page.setViewportSize({ width: 393, height: 852 });
      await expect
        .poll(async () => {
          const d = await readCanvasDiagnostics(page);
          return d.width === 1080 && d.height === 2028 && d.width < d.height;
        })
        .toBe(true);

      // 3b. Soft keyboard Chinese IME, iwr:keyboard-frame zero-gap positioning, and 1-tap anti-occlusion stage lift
      await dockBar.locator('button[aria-label="展开快捷栏"]').click();
      await dockBar.getByRole("button", { name: "键盘" }).click();
      const keybar = page.getByTestId("viewer-keybar");
      const softInput = page.getByTestId("viewer-soft-input");
      await expect(keybar).toBeVisible();
      expect(await softInput.evaluate((el) => el.tagName)).toBe("TEXTAREA");

      await page.evaluate(() => {
        (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
          insetBottom: 320,
          visible: true,
        };
        window.dispatchEvent(new Event("iwr:keyboard-frame"));
      });
      await expect(keybar).toHaveClass(/iwr-keybar--kb-open/);
      await expect
        .poll(async () => {
          const kbBox = await keybar.boundingBox();
          return kbBox ? Math.round(kbBox.y + kbBox.height) : -1;
        })
        .toBe(852 - 320);

      // Chinese Pinyin IME compositionend -> input(insertFromComposition) delivers "你好" to host
      await page.evaluate(() => {
        const el = document.querySelector<HTMLTextAreaElement>('[data-testid="viewer-soft-input"]');
        if (!el) throw new Error("viewer-soft-input missing");
        el.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
        el.dispatchEvent(new CompositionEvent("compositionupdate", { bubbles: true, data: "nihao" }));
        el.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "" }));
        el.value = "\u200B你好";
        el.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertFromComposition" }));
      });
      await expect
        .poll(() => {
          if (!fs.existsSync(harness!.inputLogFile)) return false;
          return fs.readFileSync(harness!.inputLogFile, "utf8").includes("你好");
        })
        .toBe(true);

      // 1-tap lift toggle lifts stage canvas above keybar and resets cleanly
      const liftBtn = page.getByTestId("viewer-keybar-lift");
      await liftBtn.click();
      await expect(liftBtn).toHaveAttribute("aria-pressed", "true");
      await expect
        .poll(async () => page.locator(".iwr-stage__canvas").evaluate((el) => (el as HTMLElement).style.transform))
        .toContain("translate(0px, -");
      await liftBtn.click();
      await expect(liftBtn).toHaveAttribute("aria-pressed", "false");

      // One-tap Paste syncs local clipboard image then sends Ctrl+V (KeyV)
      await page.evaluate(
        (pngArr) => {
          Reflect.set(window, "__IWR_TEST_CLIPBOARD_CONTENT__", {
            kind: "image",
            mime: "image/png",
            bytes: new Uint8Array(pngArr),
          });
        },
        [
          137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0, 0, 0, 114, 182,
          13, 36, 0, 0, 0, 19, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 12, 25, 24, 254, 131, 1, 0, 73,
          200, 9, 247, 20, 99, 50, 157, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ],
      );
      await keybar.locator('[data-chord="Paste"]').click();
      await expect
        .poll(() => {
          if (!fs.existsSync(harness!.inputLogFile)) return false;
          const lines = fs
            .readFileSync(harness!.inputLogFile, "utf8")
            .trim()
            .split(/\r?\n/)
            .filter(Boolean)
            .map((l) => JSON.parse(l) as { op: string; code?: string; down?: boolean });
          return (
            lines.some((e) => e.op === "key" && e.code === "KeyV" && e.down === true) &&
            lines.some((e) => e.op === "key" && e.code === "KeyV" && e.down === false)
          );
        })
        .toBe(true);
      await page.evaluate(() => {
        Reflect.deleteProperty(window, "__IWR_TEST_CLIPBOARD_CONTENT__");
      });

      await page.evaluate(() => {
        delete (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__;
        window.dispatchEvent(new Event("iwr:keyboard-frame"));
      });
      await keybar.getByRole("button", { name: "收起" }).click();
      await expect(keybar).toBeHidden();
      await island.locator('button[aria-label="展开状态胶囊"]').click();

      // 4. Toggle Audio Mute, Stats Overlay & Privacy Curtain in Mobile Control Center
      await island.locator(".iwr-island__main").click();
      const ccSheet = page.locator(".iwr-mobile-cc-sheet");
      await expect(ccSheet).toBeVisible();
      const muteTile = ccSheet.getByTestId("cc-audio-mute");
      await expect(muteTile).toBeVisible();
      await expect(muteTile).toHaveAttribute("aria-pressed", "false");
      await muteTile.click();
      await expect(muteTile).toHaveAttribute("aria-pressed", "true");
      await expect(muteTile).toContainText("已静音");
      await muteTile.click();
      await expect(muteTile).toHaveAttribute("aria-pressed", "false");

      await ccSheet.locator('button[aria-label="统计信息"]').click();

      const privacyTile = ccSheet.locator('button[aria-label="隐私屏"]');
      await expect(privacyTile).toHaveAttribute("aria-pressed", "false");
      await privacyTile.click();
      await expect(privacyTile).toHaveAttribute("aria-pressed", "true");
      await ccSheet.locator('button[aria-label="关闭弹窗"]').click();
      await expect(ccSheet).toBeHidden();
      await expect(island.locator(".iwr-island__icon")).toBeVisible();

      const statsOverlay = page.getByTestId("viewer-stats");
      await expect(statsOverlay).toBeVisible();
      const statsBox = await statsOverlay.boundingBox();
      expect(statsBox).not.toBeNull();
      expect(statsBox!.x).toBeGreaterThanOrEqual(0);
      expect(statsBox!.x + statsBox!.width).toBeLessThanOrEqual(page.viewportSize()!.width);
      expect(statsBox!.height).toBeLessThanOrEqual(34);

      // 4b. Stats HUD Redesign Verification: expand, telemetry cells/sparkline bounds, opacity slider, header drag & collapse
      fs.mkdirSync(QA_CAPTURE_DIR, { recursive: true });
      await statsOverlay.getByTestId("stats-expand-btn").click();
      await expect(statsOverlay).toHaveAttribute("data-expanded", "true");
      await expect(statsOverlay.locator(".iwr-stats__cell").first()).toBeVisible();
      expect(await statsOverlay.locator(".iwr-stats__cell").count()).toBeGreaterThanOrEqual(4);
      await expect(statsOverlay.locator(".iwr-stats__sparkline--card")).toBeVisible();
      const expandedStatsBox = await statsOverlay.boundingBox();
      expect(expandedStatsBox).not.toBeNull();
      expect(expandedStatsBox!.x).toBeGreaterThanOrEqual(0);
      expect(expandedStatsBox!.x + expandedStatsBox!.width).toBeLessThanOrEqual(393);

      await statsOverlay.getByTestId("stats-opacity-slider").fill("50");
      await expect
        .poll(() => statsOverlay.evaluate((el) => (el as HTMLElement).style.getPropertyValue("--iwr-stats-opacity")))
        .toBe("0.5");

      const statsBeforeDrag = (await statsOverlay.boundingBox())!;
      const statsHeaderBox = (await statsOverlay.locator(".iwr-stats__title-wrap").boundingBox())!;
      const dragStartX = statsHeaderBox.x + statsHeaderBox.width / 2;
      const dragStartY = statsHeaderBox.y + statsHeaderBox.height / 2;
      await page.mouse.move(dragStartX, dragStartY);
      await page.mouse.down();
      await page.mouse.move(dragStartX + 40, dragStartY + 50, { steps: 8 });
      await page.mouse.up();
      await expect
        .poll(async () => {
          const b = await statsOverlay.boundingBox();
          return b ? Math.round(b.y - statsBeforeDrag.y) : 0;
        })
        .toBeGreaterThanOrEqual(45);
      const statsAfterDrag = (await statsOverlay.boundingBox())!;
      expect(statsAfterDrag.x).toBeGreaterThanOrEqual(0);
      expect(statsAfterDrag.x + statsAfterDrag.width).toBeLessThanOrEqual(393);
      expect(Math.abs(statsAfterDrag.x - statsBeforeDrag.x - 40)).toBeLessThanOrEqual(2);
      expect(Math.abs(statsAfterDrag.y - statsBeforeDrag.y - 50)).toBeLessThanOrEqual(2);

      // Wait briefly for >=2 stats ticks so live jitter (±X.X ms) and sparkline waveform are populated
      await page.waitForTimeout(1100);
      await expect(statsOverlay.locator(".iwr-stats__rtt-jitter")).toHaveText(/抖动 ±\d+\.\d+ ms/, {
        timeout: 5_000,
      });

      await page.screenshot({
        path: path.join(QA_CAPTURE_DIR, "01-stats-hud-expanded.png"),
        animations: "disabled",
      });

      await statsOverlay.getByTestId("stats-collapse-btn").click();
      await expect(statsOverlay).toHaveAttribute("data-expanded", "false");
      const collapsedStatsBox = await statsOverlay.boundingBox();
      expect(collapsedStatsBox).not.toBeNull();
      expect(collapsedStatsBox!.height).toBeLessThanOrEqual(34);

      // 4c. Left Capsule Movement Lock (horizontal/diagonal drag) & Swipe-Up Toggle Verification
      const islandLockedStart = (await island.boundingBox())!;
      const islandMainBox = (await island.locator(".iwr-island__main").boundingBox())!;
      const hDragX = islandMainBox.x + islandMainBox.width - 6;
      const hDragY = islandMainBox.y + 8;
      await page.mouse.move(hDragX, hDragY);
      await page.mouse.down();
      await page.mouse.move(hDragX + 60, hDragY - 20, { steps: 6 });
      const islandDuringHorizDrag = (await island.boundingBox())!;
      expect(Math.abs(islandDuringHorizDrag.x - islandLockedStart.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(islandDuringHorizDrag.y - islandLockedStart.y)).toBeLessThanOrEqual(1);
      await page.mouse.up();
      const islandAfterHorizDrag = (await island.boundingBox())!;
      expect(Math.abs(islandAfterHorizDrag.x - islandLockedStart.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(islandAfterHorizDrag.y - islandLockedStart.y)).toBeLessThanOrEqual(1);
      await expect(ccSheet).toBeHidden();

      const touchCdp = await context.newCDPSession(page);
      const touchSwipeUp = async (locator: ReturnType<typeof page.getByTestId>, startX: number, startY: number) => {
        const x = Math.round(startX);
        const y0 = Math.round(startY);
        await touchCdp.send("Input.dispatchTouchEvent", {
          type: "touchStart",
          touchPoints: [{ x, y: y0, id: 1, radiusX: 10, radiusY: 10, force: 1 }],
        });
        const steps = 6;
        for (let step = 1; step <= steps; step++) {
          await touchCdp.send("Input.dispatchTouchEvent", {
            type: "touchMove",
            touchPoints: [{ x, y: Math.round(y0 - (56 * step) / steps), id: 1, radiusX: 10, radiusY: 10, force: 1 }],
          });
        }
        await expect(locator).toHaveAttribute("data-swipe-up-armed", "true");
        await touchCdp.send("Input.dispatchTouchEvent", {
          type: "touchEnd",
          touchPoints: [],
        });
      };

      try {
        const swipeUpX = islandLockedStart.x + islandLockedStart.width * 0.5;
        const swipeUpY = islandLockedStart.y + islandLockedStart.height * 0.5;
        await touchSwipeUp(island, swipeUpX, swipeUpY);
        await expect(statsOverlay).toBeHidden();

        await touchSwipeUp(island, swipeUpX, swipeUpY);
        await expect(statsOverlay).toBeVisible();

        const dockBox = (await dockBar.boundingBox())!;
        await touchSwipeUp(dockBar, dockBox.x + dockBox.width * 0.5, dockBox.y + dockBox.height * 0.5);
        await expect(ccSheet).toBeVisible();
        await ccSheet.locator('button[aria-label="关闭弹窗"]').click();
        await expect(ccSheet).toBeHidden();
      } finally {
        await touchCdp.detach().catch(() => {});
      }

      // 4d. Left & Right Capsule 320ms Long-Press Corner Radial Fan Verification
      const assertNoPairwiseOverlap = (
        boxes: Array<{ x: number; y: number; width: number; height: number }>,
        label: string,
      ) => {
        for (let i = 0; i < boxes.length; i++) {
          for (let j = i + 1; j < boxes.length; j++) {
            const a = boxes[i]!;
            const b = boxes[j]!;
            const ax = a.x + a.width / 2;
            const ay = a.y + a.height / 2;
            const bx = b.x + b.width / 2;
            const by = b.y + b.height / 2;
            const centerDist = Math.hypot(ax - bx, ay - by);
            const minNonOverlapDist = (a.width + b.width) / 2;
            expect(
              centerDist,
              `${label} circular orbs ${i} and ${j} must not overlap (dist=${centerDist.toFixed(1)}, min=${minNonOverlapDist})`,
            ).toBeGreaterThanOrEqual(minNonOverlapDist + 6);
          }
        }
      };

      await island.locator('button[aria-label="收起状态胶囊"]').click();
      await expect(island).toHaveClass(/iwr-island--collapsed/);
      await expect
        .poll(async () => {
          const ib = await island.boundingBox();
          return ib !== null && ib.x <= 16 && Math.round(ib.width) === 54 && Math.round(ib.height) === 54;
        })
        .toBe(true);
      const islandRadialBox = (await island.boundingBox())!;
      await page.mouse.move(islandRadialBox.x + islandRadialBox.width * 0.5, islandRadialBox.y + islandRadialBox.height * 0.5);
      await page.mouse.down();
      await page.waitForTimeout(380);
      const leftRadial = page.getByTestId("mobile-radial-menu-left");
      await expect(leftRadial).toBeVisible();
      await expect(page.getByTestId("mobile-radial-preview-left")).toBeVisible();
      await expect(island).toHaveClass(/iwr-island--radial-open/);
      await expect(dockBar).toHaveClass(/iwr-dock-bar--radial-open/);
      await expect(snugBar).toBeHidden();
      await page.waitForTimeout(340);
      const leftMenuItems = leftRadial.locator('[role="menuitem"]');
      const leftMenuCount = await leftMenuItems.count();
      expect(leftMenuCount).toBe(3);
      const leftBoxes: Array<{ x: number; y: number; width: number; height: number }> = [];
      for (let i = 0; i < leftMenuCount; i++) {
        const box = await leftMenuItems.nth(i).boundingBox();
        expect(box).not.toBeNull();
        expect(box!.x).toBeGreaterThanOrEqual(0);
        expect(box!.x + box!.width).toBeLessThanOrEqual(220);
        expect(box!.y).toBeGreaterThanOrEqual(852 - 230);
        leftBoxes.push(box!);
      }
      assertNoPairwiseOverlap(leftBoxes, "Left radial");
      await page.screenshot({
        path: path.join(QA_CAPTURE_DIR, "02-left-corner-radial-fan.png"),
        animations: "disabled",
      });
      await page.mouse.up();
      await page.getByTestId("mobile-radial-hub-left").click();
      await expect(leftRadial).toBeHidden();
      await expect(snugBar).toBeVisible();
      await expect(dockBar).not.toHaveClass(/iwr-dock-bar--radial-open/);
      await expect
        .poll(async () => {
          const ib = await island.boundingBox();
          const db = await dockBar.boundingBox();
          return (
            ib !== null &&
            db !== null &&
            db.x >= 393 - 70 &&
            Math.round(db.width) === 54 &&
            Math.round(db.height) === 54 &&
            Math.abs(db.y - ib.y) <= 1
          );
        })
        .toBe(true);

      const dockRadialBox = (await dockBar.boundingBox())!;
      await page.mouse.move(dockRadialBox.x + dockRadialBox.width * 0.5, dockRadialBox.y + dockRadialBox.height * 0.5);
      await page.mouse.down();
      await page.waitForTimeout(380);
      const rightRadial = page.getByTestId("mobile-radial-menu-right");
      await expect(rightRadial).toBeVisible();
      await expect(page.getByTestId("mobile-radial-preview-right")).toBeVisible();
      await expect(island).toHaveClass(/iwr-island--radial-open/);
      await expect(dockBar).toHaveClass(/iwr-dock-bar--radial-open/);
      await expect(snugBar).toBeHidden();
      await page.waitForTimeout(340);
      const rightMenuItems = rightRadial.locator('[role="menuitem"]');
      expect(await rightMenuItems.count()).toBe(5);
      const rightBoxes: Array<{ x: number; y: number; width: number; height: number }> = [];
      for (let i = 0; i < 5; i++) {
        const box = await rightMenuItems.nth(i).boundingBox();
        expect(box).not.toBeNull();
        expect(box!.x).toBeGreaterThanOrEqual(393 - 225);
        expect(box!.x + box!.width).toBeLessThanOrEqual(393);
        expect(box!.y).toBeGreaterThanOrEqual(852 - 235);
        rightBoxes.push(box!);
      }
      assertNoPairwiseOverlap(rightBoxes, "Right radial");
      await page.screenshot({
        path: path.join(QA_CAPTURE_DIR, "03-right-corner-radial-fan.png"),
        animations: "disabled",
      });
      await page.mouse.up();
      await page.getByTestId("mobile-radial-hub-right").click();
      await expect(rightRadial).toBeHidden();
      await expect(snugBar).toBeVisible();
      await island.locator('button[aria-label="展开状态胶囊"]').click();
      await expect(island).not.toHaveClass(/iwr-island--collapsed/);

      // 5. Open Snug App Console via SnugStageBar handle, verify resolution & All Apps tab, and trigger left-half snap on simulated host window win-1003
      await page.getByTestId("snug-bar-handle").click();
      const wbSheet = page.locator(".iwr-workbench-sheet");
      await expect(wbSheet).toBeVisible();
      await expect(wbSheet.getByTestId("workbench-res-chip")).toContainText("1080×2028");
      await wbSheet.getByTestId("workbench-tab-apps").click();
      await expect(wbSheet.getByTestId("workbench-app-grid")).toBeVisible();
      await wbSheet.getByTestId("workbench-tab-running").click();
      const notepadRow = wbSheet.locator('[data-window-id="win-1003"]');
      await expect(notepadRow).toContainText("Notes.md - Notepad");
      await expect(notepadRow).toContainText("已最小化");
      await notepadRow.locator('button[aria-label="左半"]').click();
      await wbSheet.locator('button[aria-label="刷新"]').click();
      await expect(wbSheet.locator('[role="listitem"]').first()).toHaveAttribute("data-window-id", "win-1003");
      await expect(notepadRow).not.toContainText("已最小化");
      await wbSheet.locator('button[aria-label="关闭弹窗"]').click();
      await expect(wbSheet).toBeHidden();

      // 6. Capture Lossless PNG Screenshot via Control Center over binary channel 0x05 and verify 8-byte PNG signature
      await island.locator(".iwr-island__main").click();
      await expect(ccSheet).toBeVisible();
      const downloadPromise = page.waitForEvent("download");
      await ccSheet.locator('button[aria-label="无损截图"]').click();
      const download = await downloadPromise;
      const dlFilePath = await download.path();
      expect(dlFilePath).toBeTruthy();
      const pngBytes = fs.readFileSync(dlFilePath!);
      expect(pngBytes.length).toBeGreaterThan(256);
      expect(pngBytes.subarray(0, 8).equals(PNG_MAGIC)).toBe(true);

      // Disconnect cleanly
      await island.locator(".iwr-island__hangup").click();
      await expect(page.locator(".iwr-connect")).toBeVisible();

      // 7. Verify requireAuthForSavedPassword defaults to true in Settings (and toggles cleanly), save connection password, and verify local auth gate
      await page.locator('a[href="#/settings"]').click();
      const advToggle = page.getByTestId("settings-advanced-toggle");
      if ((await advToggle.count()) > 0) {
        await advToggle.click();
      }
      const requireAuthSwitch = page.getByRole("switch", { name: "使用已保存连接密码时需本机验证" });
      await expect(requireAuthSwitch).toBeVisible();
      await expect(requireAuthSwitch).toBeChecked();
      await requireAuthSwitch.click();
      await expect(requireAuthSwitch).not.toBeChecked();
      await requireAuthSwitch.click();
      await expect(requireAuthSwitch).toBeChecked();

      await page.locator('a[href="#/"]').click();
      await page.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
      await page.getByLabel("连接密码").fill(host.tempPassword);
      await page.getByLabel("记住密码").check();
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      await expect(page.getByTestId("remote-lock-overlay")).toBeVisible({ timeout: 15_000 });
      await expect
        .poll(() =>
          page.evaluate(() => Boolean(window.localStorage.getItem("iwr.savedPasswords")?.includes("127.0.0.1"))),
        )
        .toBe(true);
      await page.locator(".iwr-lock-card__min").click();
      await expect(island).toBeVisible();
      await island.locator(".iwr-island__hangup").click();
      await expect(page.locator(".iwr-connect")).toBeVisible();

      // Re-entering address with requireAuthForSavedPassword=true must NOT leak plaintext into input
      await page.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
      const gatedPwInput = page.getByLabel("连接密码");
      await expect(gatedPwInput).toHaveAttribute("placeholder", "已保存密码（连接时验证本机身份）");
      await expect(gatedPwInput).toHaveValue("");

      // Canceled local auth blocks connection cleanly
      await page.evaluate(() => {
        (window as unknown as { __IWR_TEST_LOCAL_AUTH__?: string }).__IWR_TEST_LOCAL_AUTH__ = "canceled";
      });
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      await page.waitForTimeout(150);
      await expect(page.locator(".iwr-connect")).toBeVisible();

      // Allowed local auth unlocks saved connection password AND auto-unlocks OS credential with ONLY ONE prompt
      await page.evaluate((fp) => {
        delete (window as unknown as { __IWR_TEST_LOCAL_AUTH__?: string }).__IWR_TEST_LOCAL_AUTH__;
        (window as unknown as { __e2eLocalAuthPromptCount?: number }).__e2eLocalAuthPromptCount = 0;

        // Keep connection password stored by IP-only (remove fingerprint key if saved)
        const rawSaved = window.localStorage.getItem("iwr.savedPasswords");
        if (rawSaved) {
          const parsed = JSON.parse(rawSaved) as Record<string, string>;
          delete parsed[fp];
          window.localStorage.setItem("iwr.savedPasswords", JSON.stringify(parsed));
        }

        // Seed auto-unlock OS credential for host fingerprint using obfuscated UTF-8 base64 payload
        const payloadJson = JSON.stringify({ password: "e2e-os-unlock-pw", autoUnlock: true });
        const bytes = new TextEncoder().encode(payloadJson);
        let bin = "";
        for (const b of bytes) bin += String.fromCharCode(b);
        window.localStorage.setItem(
          "iwr.unlockCreds.v1",
          JSON.stringify({
            [fp]: { v: 1, alg: "obfuscated", data: btoa(bin), autoUnlock: true },
          }),
        );

        Object.defineProperty(window, "PublicKeyCredential", {
          configurable: true,
          writable: true,
          value: { isUserVerifyingPlatformAuthenticatorAvailable: async () => true },
        });
        Object.defineProperty(navigator, "credentials", {
          configurable: true,
          value: {
            create: async () => {
              (window as unknown as { __e2eLocalAuthPromptCount: number }).__e2eLocalAuthPromptCount += 1;
              return { rawId: new Uint8Array([1, 2, 3, 4]).buffer };
            },
            get: async () => {
              (window as unknown as { __e2eLocalAuthPromptCount: number }).__e2eLocalAuthPromptCount += 1;
              return { id: "cred-e2e" };
            },
          },
        });
      }, host.fingerprint);

      await page.locator('.iwr-connect__form button[type="submit"]').click();
      await expect(page.getByTestId("remote-lock-overlay")).toBeVisible({ timeout: 15_000 });
      // Wait for auto-unlock attempt to complete (reveals manual input after fake host rejects dummy OS password)
      await expect(page.getByLabel("系统解锁密码")).toBeVisible({ timeout: 10_000 });
      const promptCountAfterFirstConnect = await page.evaluate(
        () => (window as unknown as { __e2eLocalAuthPromptCount?: number }).__e2eLocalAuthPromptCount ?? 0,
      );
      expect(promptCountAfterFirstConnect).toBe(1);

      await page.locator(".iwr-lock-card__min").click();
      await expect(island).toBeVisible();
      await island.locator(".iwr-island__hangup").click();
      await expect(page.locator(".iwr-connect")).toBeVisible();

      // Reconnecting after disconnect (clearLocalAuthSession) prompts local owner auth again (total = 2)
      await page.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      await expect(page.getByTestId("remote-lock-overlay")).toBeVisible({ timeout: 15_000 });
      await expect(page.getByLabel("系统解锁密码")).toBeVisible({ timeout: 10_000 });
      const promptCountAfterReconnect = await page.evaluate(
        () => (window as unknown as { __e2eLocalAuthPromptCount?: number }).__e2eLocalAuthPromptCount ?? 0,
      );
      expect(promptCountAfterReconnect).toBe(2);

      await page.locator(".iwr-lock-card__min").click();
      await expect(island).toBeVisible();
      await island.locator(".iwr-island__hangup").click();
      await expect(page.locator(".iwr-connect")).toBeVisible();
      await page.evaluate(() => {
        window.localStorage.removeItem("iwr.unlockCreds.v1");
        window.localStorage.removeItem("iwr.webauthnCredId.v1");
        (window as unknown as { __IWR_TEST_LOCAL_AUTH__?: string }).__IWR_TEST_LOCAL_AUTH__ = "allow";
      });

      // Verify iPadOS supports portrait -> landscape rotation with live virtual display resize
      const ipadContext = await browser.newContext({
        viewport: { width: 820, height: 1180 },
        deviceScaleFactor: 2,
        isMobile: true,
        hasTouch: true,
        userAgent: IPAD_UA,
        colorScheme: "dark",
      });
      await ipadContext.addInitScript(() => {
        (window as unknown as { __IWR_TEST_LOCAL_AUTH__?: string }).__IWR_TEST_LOCAL_AUTH__ = "allow";
      });
      try {
        const ipadPage = await ipadContext.newPage();
        await ipadPage.goto(
          `${uiOrigin}/#/connect?addr=127.0.0.1:${host.port}&fp=${host.fingerprint}&pwd=${encodeURIComponent(host.tempPassword)}&vd=auto`,
        );
        await expect(ipadPage.locator(".iwr-connect")).toContainText("已识别直连配置");
        await ipadPage.locator('.iwr-connect__form button[type="submit"]').click();

        // Auto-lock on disconnect leaves the host locked until unlocked or minimized
        await expect(ipadPage.getByTestId("remote-lock-overlay")).toBeVisible({ timeout: 15_000 });
        await ipadPage.locator(".iwr-lock-card__min").click();
        await expect(ipadPage.getByTestId("remote-lock-pill")).toBeVisible();

        await expect
          .poll(
            async () => {
              const d = await readCanvasDiagnostics(ipadPage);
              return d.width === 1640 && d.height === 2360 && d.width < d.height && d.nonZeroSamples > 10;
            },
            { timeout: 15_000 },
          )
          .toBe(true);

        await ipadPage.evaluate(async () => {
          if (document.fullscreenElement) await document.exitFullscreen().catch(() => {});
        });
        await ipadPage.setViewportSize({ width: 1180, height: 820 });
        await expect
          .poll(
            async () => {
              const d = await readCanvasDiagnostics(ipadPage);
              return d.width === 2360 && d.height === 1640 && d.width > d.height && d.nonZeroSamples > 10;
            },
            { timeout: 15_000 },
          )
          .toBe(true);
      } finally {
        await ipadContext.close();
      }

      // Also smoke-verify compiled @iwr/mobile Capacitor bundle boots cleanly
      await page.goto(`${uiOrigin}/mobile/#/`);
      await expect(page.locator(".iwr-mobile-header")).toBeVisible();
      await assertZeroOverflow(page, "Capacitor @iwr/mobile bundle 393x852");
    } finally {
      await context.close();
    }
  });

  test("Spec 2b: Mobile top-stack simultaneous reconnecting banner and toast non-overlap", async ({ browser }) => {
    harness = await startLiveHarness({ keepTempPassword: true });
    const { host, uiOrigin } = harness;

    const context = await browser.newContext({
      viewport: { width: 393, height: 852 },
      deviceScaleFactor: 2,
      isMobile: true,
      hasTouch: true,
      userAgent: IPHONE_UA,
      colorScheme: "dark",
      acceptDownloads: true,
    });

    try {
      const page = await context.newPage();
      await page.goto(
        `${uiOrigin}/#/connect?addr=127.0.0.1:${host.port}&fp=${host.fingerprint}&pwd=${encodeURIComponent(host.tempPassword)}&vd=auto`,
      );
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      const island = page.getByTestId("mobile-dynamic-island");
      const dockBar = page.getByTestId("mobile-dock-bar");
      await expect(island).toBeVisible();
      await expect(dockBar).toBeVisible();

      // Wait until virtual display + physical display are both registered, then trigger a real display-switch toast
      await expect(island.getByTestId("island-screen-index")).toBeVisible({ timeout: 15_000 });
      await island.locator(".iwr-island__main").click();
      const ccSheet = page.locator(".iwr-mobile-cc-sheet");
      await expect(ccSheet).toBeVisible();
      await ccSheet.getByTestId("cc-switch-display").click();
      await ccSheet.locator('button[aria-label="关闭弹窗"]').click();
      await expect(ccSheet).toBeHidden();

      const topStack = page.getByTestId("viewer-top-stack");
      const toast = topStack.locator(".iwr-toast").first();
      await expect(toast).toContainText("已切换至");

      await harness.killHostAbruptly();

      const banner = topStack.getByTestId("viewer-reconnecting-banner");
      await expect(banner).toBeVisible({ timeout: 10_000 });
      await expect(toast).toContainText("已切换至");

      const [bannerBox, toastBox] = await Promise.all([banner.boundingBox(), toast.boundingBox()]);
      expect(bannerBox).not.toBeNull();
      expect(toastBox).not.toBeNull();
      expect(bannerBox!.x).toBeGreaterThanOrEqual(0);
      expect(bannerBox!.x + bannerBox!.width).toBeLessThanOrEqual(393);
      expect(toastBox!.x).toBeGreaterThanOrEqual(0);
      expect(toastBox!.x + toastBox!.width).toBeLessThanOrEqual(393);
      expect(bannerBox!.y + bannerBox!.height + 6).toBeLessThanOrEqual(toastBox!.y);

      fs.mkdirSync(QA_CAPTURE_DIR, { recursive: true });
      await page.screenshot({
        path: path.join(QA_CAPTURE_DIR, "04-top-stack-non-overlap.png"),
        animations: "disabled",
      });
    } finally {
      await context.close();
    }
  });

  test("Spec 3: Paper & Pebble v4 Multi-Viewport, Tray Popover & Micro-Capsule Zero-Overflow Audit", async ({
    browser,
  }) => {
    harness = await startLiveHarness({ keepTempPassword: true });
    const { host, uiOrigin } = harness;

    const desktopViewports: Array<{
      label: string;
      width: number;
      height: number;
      scale?: number;
      homeShot?: string;
      alsoDarkShot?: string;
      defaultMainShots?: boolean;
      assertZeroScroll?: boolean;
      extraShots?: boolean;
    }> = [
      { label: "Desktop 700x460 (Min Main)", width: 700, height: 460, assertZeroScroll: true },
      {
        label: "Desktop 740x470 (Default Main)",
        width: 740,
        height: 470,
        homeShot: "v4-desktop-740x470-home-light.png",
        alsoDarkShot: "v4-desktop-740x470-home-dark.png",
        defaultMainShots: true,
        assertZeroScroll: true,
      },
      { label: "Desktop 860x540", width: 860, height: 540, assertZeroScroll: true },
      { label: "Desktop 1040x680", width: 1040, height: 680, assertZeroScroll: true },
      { label: "Desktop 1040x680 @1.25x", width: 1040, height: 680, scale: 1.25 },
      { label: "Desktop 832x544 @1.25x (1040x680 / 1.25 OS DPI)", width: 832, height: 544, scale: 1.25, assertZeroScroll: true },
      {
        label: "Desktop 1280x800",
        width: 1280,
        height: 800,
        homeShot: "v4-desktop-1280x800-home-light.png",
        assertZeroScroll: true,
        extraShots: true,
      },
    ];

    for (const vp of desktopViewports) {
      const context = await browser.newContext({
        viewport: { width: vp.width, height: vp.height },
        deviceScaleFactor: vp.scale ?? 1,
        colorScheme: "light",
      });

      try {
        await installDesktopBridge(context, {
          port: host.port,
          fingerprint: host.fingerprint,
          tempPassword: host.tempPassword,
          theme: "light",
          seedDevices: true,
        });

        const page = await context.newPage();
        await page.goto(`${uiOrigin}/#/`);
        await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
        await expect(page.locator(".iwr-host")).toBeVisible();
        await expect(page.locator(".iwr-connect")).toBeVisible();

        // Audit default Home (Paper Stone Light) — zero horizontal overflow, zero vertical scroll, and bottom-filled alignment!
        await assertZeroOverflow(page, `${vp.label} Home (Light)`);
        if (vp.assertZeroScroll) {
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} Home (Light)`);
        }
        if (vp.width >= 700) {
          const cmdbarBox = (await page.locator(".iwr-cmdbar").boundingBox())!;
          expect(cmdbarBox.height, `${vp.label} Home command bar must remain single-row`).toBeLessThanOrEqual(40);
          const contentBox = (await page.locator(".iwr-content").boundingBox())!;
          const hostBox = (await page.locator(".iwr-host").boundingBox())!;
          const peersBox = (await page.locator(".iwr-connect__peers").boundingBox())!;
          const contentBottom = contentBox.y + contentBox.height;
          expect(contentBottom - (hostBox.y + hostBox.height), `${vp.label} Home HostCard must fill to bottom`).toBeLessThanOrEqual(20);
          expect(contentBottom - (peersBox.y + peersBox.height), `${vp.label} Home PeersCard must fill to bottom`).toBeLessThanOrEqual(20);
          expect(Math.abs((hostBox.y + hostBox.height) - (peersBox.y + peersBox.height)), `${vp.label} Home columns must bottom-align`).toBeLessThanOrEqual(2);
        }

        if (vp.homeShot) {
          await page.mouse.move(2, 2);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, vp.homeShot),
            animations: "disabled",
          });
        }

        // Also audit expanded virtual display presets bar
        const snugSwitch = page.locator(".iwr-snug-bar .iwr-switch");
        await snugSwitch.click();
        await expect(page.locator(".iwr-snug-bar__presets")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} Home Virtual Display Expanded (Light)`);
        if (vp.assertZeroScroll && vp.height >= 460) {
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} Home Virtual Display Expanded (Light)`);
        }
        await snugSwitch.click();

        // ShareLinkDialog modal audit
        await page.getByRole("button", { name: "分享链接" }).click();
        await expect(page.locator(".iwr-modal")).toBeVisible();
        await expect(page.getByTestId("share-qr-svg")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} ShareLinkDialog`);
        if (vp.extraShots) {
          await page.mouse.move(2, 2);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, "v4-desktop-share-qr.png"),
            animations: "disabled",
          });
        }
        await page.locator('.iwr-modal button[aria-label="关闭弹窗"]').click();
        await expect(page.locator(".iwr-modal")).toBeHidden();

        // VirtualDisplayModal audit (both preset & custom 3-input state)
        await page.getByRole("button", { name: "新建虚拟屏" }).click();
        await expect(page.locator(".iwr-modal")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} VirtualDisplayModal (preset)`);
        await page.locator(".iwr-modal .iwr-segmented__btn", { hasText: "自定义" }).click();
        await expect(page.locator(".iwr-vdd-modal__custom")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} VirtualDisplayModal (custom)`);
        await page.locator('.iwr-modal button[aria-label="关闭弹窗"]').click();
        await expect(page.locator(".iwr-modal")).toBeHidden();

        // DevicesPage audit (Full-frame 2-column Bento: LAN + Recents left, AddressBook right)
        await page.locator('a[href="#/devices"]').click();
        await expect(page.locator(".iwr-devices")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} DevicesPage`);
        if (vp.assertZeroScroll) {
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} DevicesPage (all)`);
        }
        const devicesBox = await page.locator(".iwr-devices").boundingBox();
        const expectedFrameMinWidth = Math.min(vp.width, 880) - 8;
        expect(devicesBox!.width, `${vp.label} DevicesPage must utilize full desktop frame`).toBeGreaterThanOrEqual(
          expectedFrameMinWidth,
        );
        if (vp.width >= 700) {
          const searchBox = (await page.locator(".iwr-search__input").boundingBox())!;
          const minSearchW = vp.width >= 740 ? 290 : 250;
          expect(searchBox.width, `${vp.label} DevicesPage search input must have unclipped width`).toBeGreaterThanOrEqual(
            minSearchW,
          );
          const contentBox = (await page.locator(".iwr-content").boundingBox())!;
          const contentBottom = contentBox.y + contentBox.height;
          const leftBottomCard = (await page.locator(".iwr-devices__col > .iwr-devices__card").last().boundingBox())!;
          const rightBookCard = (await page.locator(".iwr-devices__bento > .iwr-devices__card").boundingBox())!;
          expect(
            contentBottom - (leftBottomCard.y + leftBottomCard.height),
            `${vp.label} DevicesPage left column must fill to bottom`,
          ).toBeLessThanOrEqual(20);
          expect(
            contentBottom - (rightBookCard.y + rightBookCard.height),
            `${vp.label} DevicesPage right AddressBook card must fill to bottom`,
          ).toBeLessThanOrEqual(20);
          expect(
            Math.abs(leftBottomCard.y + leftBottomCard.height - (rightBookCard.y + rightBookCard.height)),
            `${vp.label} DevicesPage 2-column Bento must bottom-align`,
          ).toBeLessThanOrEqual(2);

          // Single-filter tab with 1 item must stretch to fill to the bottom with zero scroll
          await page.locator(".iwr-devices__filter .iwr-segmented__btn", { hasText: "最近连接" }).click();
          await assertZeroOverflow(page, `${vp.label} DevicesPage (Recents filter)`);
          if (vp.assertZeroScroll) {
            await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} DevicesPage (Recents filter)`);
          }
          const singleCard = (await page.locator(".iwr-devices__bento--single .iwr-devices__card").boundingBox())!;
          expect(
            Math.abs(contentBottom - (singleCard.y + singleCard.height)),
            `${vp.label} DevicesPage single card must fill to bottom`,
          ).toBeLessThanOrEqual(20);
          await page.locator(".iwr-devices__filter .iwr-segmented__btn", { hasText: "全部" }).click();
        }
        if (vp.defaultMainShots) {
          await page.mouse.move(2, 2);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, "v4-desktop-740x470-devices-light.png"),
            animations: "disabled",
          });
        }
        if (vp.extraShots) {
          await page.mouse.move(2, 2);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, "v4-desktop-devices.png"),
            animations: "disabled",
          });
        }

        // SettingsPage audit: full-frame 2-column Core Bento (zero scroll + bottom-anchored footer) + expanded 高级选项 accordion
        await page.locator('a[href="#/settings"]').click();
        await expect(page.locator(".iwr-settings")).toBeVisible();
        const advToggle = page.getByTestId("settings-advanced-toggle");
        await expect(advToggle).toHaveAttribute("aria-expanded", "false");
        await assertZeroOverflow(page, `${vp.label} SettingsPage (personal)`);
        const settingsBox = await page.locator(".iwr-settings").boundingBox();
        expect(settingsBox!.width, `${vp.label} SettingsPage must utilize full desktop frame`).toBeGreaterThanOrEqual(
          expectedFrameMinWidth,
        );
        if (vp.assertZeroScroll) {
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} SettingsPage (personal)`);
        }
        if (vp.width >= 700) {
          const contentBox = (await page.locator(".iwr-content").boundingBox())!;
          const coreCards = page.locator(".iwr-settings__core");
          await expect(coreCards).toHaveCount(2);
          const leftCore = (await coreCards.nth(0).boundingBox())!;
          const rightCore = (await coreCards.nth(1).boundingBox())!;
          expect(Math.abs(leftCore.y - rightCore.y), `${vp.label} SettingsPage Core cards must top-align`).toBeLessThanOrEqual(2);
          expect(
            Math.abs(leftCore.y + leftCore.height - (rightCore.y + rightCore.height)),
            `${vp.label} SettingsPage Core cards must bottom-align`,
          ).toBeLessThanOrEqual(2);
          const footerBox = (await page.getByTestId("settings-footer").boundingBox())!;
          expect(
            contentBox.y + contentBox.height - (footerBox.y + footerBox.height),
            `${vp.label} SettingsPage footer must anchor near bottom`,
          ).toBeLessThanOrEqual(20);
        }
        if (vp.defaultMainShots) {
          await page.mouse.move(2, 2);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, "v4-desktop-740x470-settings-light.png"),
            animations: "disabled",
          });
        }
        if (vp.extraShots) {
          await page.mouse.move(2, 2);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, "v4-desktop-settings.png"),
            animations: "disabled",
          });
        }

        // Verify custom quality bitrate/fps rows also fit cleanly with zero scroll
        await page.locator(".iwr-settings__core .iwr-segmented__btn", { hasText: "自定义" }).click();
        await assertZeroOverflow(page, `${vp.label} SettingsPage (custom quality)`);
        if (vp.assertZeroScroll) {
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} SettingsPage (custom quality)`);
        }
        await page.locator(".iwr-settings__core .iwr-segmented__btn", { hasText: "均衡" }).click();

        await advToggle.click();
        await expect(advToggle).toHaveAttribute("aria-expanded", "true");
        await expect(page.getByLabel("直连监听端口")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} SettingsPage (advanced expanded)`);
        if (vp.extraShots) {
          await page.mouse.move(2, 2);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, "v4-desktop-settings-advanced.png"),
            animations: "disabled",
          });
        }

        // Graphite Ink Dark theme check at 740x470 default window (zero vertical scroll across all 3 tabs!)
        if (vp.alsoDarkShot) {
          await page.locator('a[href="#/"]').click();
          await expect(page.locator(".iwr-host")).toBeVisible();
          await page.locator('button[aria-label="切换主题"]').click();
          await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
          await page.mouse.move(2, 2);
          await assertZeroOverflow(page, `${vp.label} Home (Dark)`);
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} Home (Dark)`);
          await page.screenshot({
            path: path.join(SCREENSHOT_DIR, vp.alsoDarkShot),
            animations: "disabled",
          });

          await page.locator('a[href="#/devices"]').click();
          await assertZeroOverflow(page, `${vp.label} DevicesPage (Dark)`);
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} DevicesPage (Dark)`);
          await page.locator('a[href="#/settings"]').click();
          await assertZeroOverflow(page, `${vp.label} SettingsPage (Dark)`);
          await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} SettingsPage (Dark)`);
        }

        // Live ViewerPage audit at this viewport
        await page.goto(`${uiOrigin}/#/`);
        await page.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
        await page.getByLabel("连接密码").fill(host.tempPassword);
        await page.locator('.iwr-connect__form button[type="submit"]').click();
        await expect(page.getByTestId("viewer-toolbar")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} ViewerPage`);
        await page.mouse.move(Math.floor(vp.width / 2), 20);
        await page.locator('[data-testid="viewer-toolbar"] button[aria-label="断开"]').click();
        await expect(page.locator(".iwr-host")).toBeVisible();
      } finally {
        await context.close();
      }
    }

    // Real-world Empty LAN + Empty AddressBook + 1 Recent DevicesPage check at default 740x470
    const emptyDevContext = await browser.newContext({
      viewport: { width: 740, height: 470 },
      colorScheme: "light",
    });
    try {
      await installDesktopBridge(emptyDevContext, {
        port: host.port,
        fingerprint: host.fingerprint,
        tempPassword: host.tempPassword,
        theme: "light",
        emptyLanAndBook: true,
      });
      const emptyDevPage = await emptyDevContext.newPage();
      await emptyDevPage.goto(`${uiOrigin}/#/devices`);
      await expect(emptyDevPage.locator(".iwr-devices")).toBeVisible();
      await assertZeroOverflow(emptyDevPage, "Desktop 740x470 DevicesPage (Empty LAN & Book)");
      await assertZeroVerticalScroll(emptyDevPage, ".iwr-content", "Desktop 740x470 DevicesPage (Empty LAN & Book)");
      await emptyDevPage.mouse.move(2, 2);
      await emptyDevPage.screenshot({
        path: path.join(SCREENSHOT_DIR, "v4-desktop-740x470-devices-empty-light.png"),
        animations: "disabled",
      });
    } finally {
      await emptyDevContext.close();
    }

    // Auxiliary Desktop Windows: Magpie TrayPopover (396x508), ApprovalWindow (360x184) & Morphing ControlBar (540x38 <-> 184x32)
    const auxContext = await browser.newContext({
      viewport: { width: 396, height: 508 },
      colorScheme: "light",
    });
    try {
      await installDesktopBridge(auxContext, {
        port: host.port,
        fingerprint: host.fingerprint,
        tempPassword: host.tempPassword,
        theme: "light",
        seedDevices: true,
      });
      const auxPage = await auxContext.newPage();

      // 1. Magpie-style System Tray Popover (#/tray at 396x508)
      await auxPage.goto(`${uiOrigin}/#/tray`);
      await expect(auxPage.getByTestId("tray-popover")).toBeVisible();
      await expect(auxPage.locator(".iwr-tray__split")).toBeVisible();
      await assertZeroOverflow(auxPage, "Desktop TrayPopover 396x508 (Light Connect)");
      await auxPage.mouse.move(2, 2);
      await auxPage.screenshot({
        path: path.join(SCREENSHOT_DIR, "v4-desktop-tray-popover.png"),
        animations: "disabled",
        omitBackground: true,
      });

      // Toggle QR ticket drawer inside tray popover
      await auxPage.getByRole("button", { name: "扫码直连" }).click();
      await expect(auxPage.getByTestId("tray-qr-svg")).toBeVisible();
      await assertZeroOverflow(auxPage, "Desktop TrayPopover 396x508 (QR Expanded)");
      await auxPage.screenshot({
        path: path.join(SCREENSHOT_DIR, "v4-desktop-tray-qr.png"),
        animations: "disabled",
        omitBackground: true,
      });
      await auxPage.getByRole("button", { name: "扫码直连" }).click();

      // Switch tabs: 设备簿 & 偏好
      const trayTabs = auxPage.locator(".iwr-tray__tabs");
      await trayTabs.getByRole("button", { name: "设备簿" }).click();
      await expect(auxPage.locator(".iwr-tray__devices-card")).toBeVisible();
      await assertZeroOverflow(auxPage, "Desktop TrayPopover 396x508 (Devices)");

      await trayTabs.getByRole("button", { name: "偏好" }).click();
      await expect(auxPage.locator(".iwr-tray__prefs-card")).toBeVisible();
      await assertZeroOverflow(auxPage, "Desktop TrayPopover 396x508 (Prefs)");

      // Dark theme preview for TrayPopover
      await auxPage.getByRole("switch", { name: "主题" }).click();
      await expect(auxPage.locator("html")).toHaveAttribute("data-theme", "dark");
      await trayTabs.getByRole("button", { name: "远程连接" }).click();
      await assertZeroOverflow(auxPage, "Desktop TrayPopover 396x508 (Dark Connect)");
      await auxPage.screenshot({
        path: path.join(SCREENSHOT_DIR, "v4-desktop-tray-popover-dark.png"),
        animations: "disabled",
        omitBackground: true,
      });

      // 2. Lightweight ApprovalWindow (360x184) on a fresh Page so Chromium never retains stale compositor tiles
      const approvalPage = await auxContext.newPage();
      try {
        await approvalPage.setViewportSize({ width: 360, height: 184 });
        await approvalPage.goto(`${uiOrigin}/#/approve/req-e2e-1`);
        await expect(approvalPage.locator(".iwr-approve")).toBeVisible();
        await expect(approvalPage.locator(".iwr-approve")).toContainText("iPhone 16 Pro");
        await expect(approvalPage.locator(".iwr-approve")).toContainText("192.168.1.88");
        await expect(approvalPage.locator(".iwr-approve")).not.toContainText("54321");
        await assertZeroOverflow(approvalPage, "Desktop ApprovalWindow 360x184");
        await approvalPage.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
        await approvalPage.screenshot({
          path: path.join(SCREENSHOT_DIR, "v4-desktop-approval.png"),
          animations: "disabled",
          omitBackground: true,
        });
      } finally {
        await approvalPage.close();
      }

      // 3. Hover-Morphing Obsidian ControlBar (540x38 expanded -> 184x32 quiet) on a fresh Page
      const barPage = await auxContext.newPage();
      try {
        await barPage.setViewportSize({ width: 540, height: 38 });
        await barPage.goto(`${uiOrigin}/#/control-bar`);
        const bar = barPage.locator(".iwr-bar");
        await expect(bar).toHaveAttribute("data-expanded", "true");
        await expect(bar).toContainText("远控中");
        await expect(bar).toContainText("iPhone 16 Pro");
        await expect(bar).toContainText("192.168.1.88");
        await expect(bar).not.toContainText("54321");
        await expect(bar).toContainText("虚拟屏");
        await expect(bar).toContainText("隐私屏");
        const nameTruncated = await barPage.locator(".iwr-bar__name").evaluate((el) => el.scrollWidth > el.clientWidth);
        expect(nameTruncated).toBe(false);
        await assertZeroOverflow(barPage, "Desktop ControlBar 540x38 (Expanded)");
        await barPage.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
        await barPage.screenshot({
          path: path.join(SCREENSHOT_DIR, "v4-desktop-control-bar-expanded.png"),
          animations: "disabled",
          omitBackground: true,
        });

        // Wait for 2.6s auto-collapse to quiet obsidian micro-capsule at 184x32
        await expect(bar).toHaveAttribute("data-expanded", "false", { timeout: 6_000 });
        await barPage.setViewportSize({ width: 184, height: 32 });
        await assertZeroOverflow(barPage, "Desktop ControlBar 184x32 (Quiet)");
        await barPage.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
        await barPage.screenshot({
          path: path.join(SCREENSHOT_DIR, "v4-desktop-control-bar-quiet.png"),
          animations: "disabled",
          omitBackground: true,
        });
      } finally {
        await barPage.close();
      }
    } finally {
      await auxContext.close();
    }

    // Mobile Portrait (393x852) & Landscape (852x393) Zero-Overflow Audit across Home, Devices, Settings, Viewer
    for (const mvp of [
      { label: "Mobile 393x852 Portrait", width: 393, height: 852 },
      { label: "Mobile 852x393 Landscape", width: 852, height: 393 },
    ]) {
      const mContext = await browser.newContext({
        viewport: { width: mvp.width, height: mvp.height },
        deviceScaleFactor: 2,
        isMobile: true,
        hasTouch: true,
        userAgent: IPHONE_UA,
        colorScheme: "light",
      });
      try {
        const mPage = await mContext.newPage();
        await mPage.goto(`${uiOrigin}/#/`);
        await expect(mPage.locator(".iwr-connect")).toBeVisible();
        await assertZeroOverflow(mPage, `${mvp.label} Home`);

        await mPage.locator('a[href="#/devices"]').click();
        await expect(mPage.locator(".iwr-devices")).toBeVisible();
        await assertZeroOverflow(mPage, `${mvp.label} DevicesPage`);

        await mPage.locator('a[href="#/settings"]').click();
        await expect(mPage.locator(".iwr-settings")).toBeVisible();
        await assertZeroOverflow(mPage, `${mvp.label} SettingsPage (personal)`);
        await expect(mPage.getByLabel("直连监听端口")).toHaveCount(0);
        const advToggle = mPage.getByTestId("settings-advanced-toggle");
        if ((await advToggle.count()) > 0) {
          await advToggle.click();
          await expect(mPage.getByRole("switch", { name: "使用已保存连接密码时需本机验证" })).toBeVisible();
          await assertZeroOverflow(mPage, `${mvp.label} SettingsPage (advanced)`);
        }

        await mPage.locator('a[href="#/"]').click();
        await mPage.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
        await mPage.getByLabel("连接密码").fill(host.tempPassword);
        await mPage.locator('.iwr-connect__form button[type="submit"]').click();
        await expect(mPage.getByTestId("mobile-dynamic-island")).toBeVisible();
        await assertZeroOverflow(mPage, `${mvp.label} ViewerPage`);
        await mPage.locator(".iwr-island__hangup").click();
        await expect(mPage.locator(".iwr-connect")).toBeVisible();
      } finally {
        await mContext.close();
      }
    }
  });

  test("Spec 4: Virtual Display Dependency Onboarding, Live Hot-Probe & 700x460 Zero-Scroll Audit", async ({
    browser,
  }) => {
    harness = await startLiveHarness({ keepTempPassword: true });
    const { host, uiOrigin } = harness;

    for (const vp of [
      { label: "Desktop 700x460", width: 700, height: 460 },
      { label: "Desktop 740x470", width: 740, height: 470 },
    ]) {
      const context = await browser.newContext({
        viewport: { width: vp.width, height: vp.height },
        colorScheme: "light",
      });
      try {
        await installDesktopBridge(context, {
          port: host.port,
          fingerprint: host.fingerprint,
          tempPassword: host.tempPassword,
          theme: "light",
          seedDevices: true,
          platform: "windows",
          vdSupported: false,
          vdDriver: "none",
        });

        const page = await context.newPage();
        await page.goto(`${uiOrigin}/#/`);
        await expect(page.locator(".iwr-host")).toBeVisible();

        // 1. First launch auto-opens VirtualDisplaySetupModal and passes zero-overflow audit
        const setupModal = page.getByRole("dialog", { name: "自适应虚拟屏配置" });
        await expect(setupModal).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} VirtualDisplaySetupModal (auto-open)`);

        // 2. Clicking 暂不配置 closes modal, persists vddGuideSeen, renders inline banner, and passes zero-overflow + zero-vertical-scroll
        await setupModal.getByRole("button", { name: "暂不配置" }).click();
        await expect(setupModal).toBeHidden();
        await expect
          .poll(() =>
            page.evaluate(() => {
              const raw = window.sessionStorage.getItem("__iwr_e2e_desktop__:settings");
              return raw ? Boolean((JSON.parse(raw) as { vddGuideSeen?: boolean }).vddGuideSeen) : false;
            }),
          )
          .toBe(true);

        const hostCard = page.locator(".iwr-host");
        await expect(hostCard.locator(".iwr-vdd-guide-inline")).toBeVisible();
        await assertZeroOverflow(page, `${vp.label} Home (VDD inline guide)`);
        await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} Home (VDD inline guide)`);

        // 3. Live hot-probe updates HostCard to 虚拟屏就绪 while keeping zero-overflow & zero-vertical-scroll
        await page.evaluate(() => {
          const setVdState = (
            window as unknown as {
              __IWR_E2E_SET_VD_STATE__?: (patch: { supported: boolean; driver: "vdd" }) => void;
            }
          ).__IWR_E2E_SET_VD_STATE__;
          if (!setVdState) throw new Error("__IWR_E2E_SET_VD_STATE__ missing");
          setVdState({ supported: true, driver: "vdd" });
        });

        await expect(hostCard.locator(".iwr-vdd-guide-inline")).toBeHidden();
        await expect(hostCard).toContainText("虚拟屏就绪");
        await assertZeroOverflow(page, `${vp.label} Home (VDD hot-probe ready)`);
        await assertZeroVerticalScroll(page, ".iwr-content", `${vp.label} Home (VDD hot-probe ready)`);
      } finally {
        await context.close();
      }
    }
  });

  test("Spec 5: Desktop 3-layer reciprocal-control & self-connection guard blocks desktop modes while allowing File mode", async ({
    browser,
  }) => {
    harness = await startLiveHarness({ keepTempPassword: true });
    const { host, uiOrigin } = harness;

    // 1. Reciprocal control: live host is currently controlling this desktop in `control` mode
    const reciprocalCtx = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      colorScheme: "light",
    });
    try {
      await installDesktopBridge(reciprocalCtx, {
        port: host.port,
        fingerprint: host.fingerprint,
        tempPassword: host.tempPassword,
        seedDevices: true,
        hostSessions: [
          {
            sessionId: "in-reciprocal-1",
            controller: {
              id: "peer-ctl-0001",
              name: "LivingRoom-PC",
              platform: "windows",
              hostFingerprint: host.fingerprint,
            },
            remoteAddr: "192.0.2.50:55000",
            mode: "control",
            startedAt: Date.now() - 10_000,
            state: "connected",
          },
        ],
      });

      const page = await reciprocalCtx.newPage();
      await page.goto(`${uiOrigin}/#/`);
      await expect(page.locator(".iwr-lan")).toContainText("正在控制本机");

      // Layer 1: LAN row desktop connect button is disabled, while File Transfer icon button remains enabled
      const lanItem = page.locator(".iwr-lan .iwr-list__item").first();
      await expect(lanItem.locator("button.iwr-list__main")).toBeDisabled();
      await expect(lanItem.getByRole("button", { name: "文件传输" })).toBeEnabled();

      // Layer 2: Bare-IP viewer launch (no pre-known fingerprint) aborts pre-password with reciprocal_control message
      await page.goto(`${uiOrigin}/#/`);
      await page.evaluate(
        async ({ port, pwd }) => {
          const bridge = (
            window as unknown as {
              __IWR_NATIVE__?: { invoke(method: string, params?: unknown): Promise<unknown> };
            }
          ).__IWR_NATIVE__;
          await bridge?.invoke("viewer.open", {
            sessionId: "e2e-reciprocal-bare-ip",
            addr: `127.0.0.1:${port}`,
            mode: "control",
            password: pwd,
          });
        },
        { port: host.port, pwd: host.tempPassword },
      );
      await expect(page.locator(".iwr-v-alert--error")).toContainText("正在远程控制本机");
    } finally {
      await reciprocalCtx.close();
    }

    // 2. Self-connection: simulated desktop localHostFingerprint matches target live host.fingerprint
    const selfCtx = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      colorScheme: "light",
    });
    try {
      await installDesktopBridge(selfCtx, {
        port: host.port,
        fingerprint: host.fingerprint,
        localHostFingerprint: host.fingerprint,
        tempPassword: host.tempPassword,
        seedDevices: false,
        emptyLanAndBook: true,
      });

      const page = await selfCtx.newPage();
      await page.goto(`${uiOrigin}/#/`);
      await expect(page.locator(".iwr-connect")).toBeVisible();

      // Bare-IP desktop control to self aborts pre-password with self_connection & hides retry button
      await page.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
      await page.getByLabel("连接密码").fill(host.tempPassword);
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      await expect(page.locator(".iwr-v-alert--error")).toContainText("不能远程控制本机桌面");
      await expect(page.getByRole("button", { name: "重新连接" })).toHaveCount(0);

      // File mode to self still connects cleanly to the live Rust host!
      await page.goto(`${uiOrigin}/#/`);
      await page.getByLabel("目标地址").fill(`127.0.0.1:${host.port}`);
      await page.getByLabel("连接密码").fill(host.tempPassword);
      await page.locator(".iwr-connect__mode-seg").getByRole("button", { name: "文件传输" }).click();
      await page.locator('.iwr-connect__form button[type="submit"]').click();
      await expect(page.getByTestId("viewer-file-drawer")).toBeVisible({ timeout: 15_000 });
    } finally {
      await selfCtx.close();
    }
  });
});
