import { expect, type Page } from "@playwright/test";

export const PNG_MAGIC = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
export const IPHONE_UA =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

export async function assertZeroOverflow(page: Page, contextLabel: string): Promise<void> {
  const issues = await page.evaluate(() => {
    const violations: string[] = [];

    const isVisible = (el: Element): boolean => {
      if (!(el instanceof HTMLElement || el instanceof SVGElement)) return false;
      if (el.closest(".iwr-sr-only")) return false;
      if (el.classList.contains("iwr-sr-only") || el.classList.contains("iwr-keysink")) return false;
      const style = window.getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden" || Number(style.opacity) === 0) {
        return false;
      }
      const rect = el.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0;
    };

    const describeEl = (el: Element): string => {
      const tag = el.tagName.toLowerCase();
      const cls =
        typeof el.className === "string" && el.className.trim()
          ? `.${el.className.trim().split(/\s+/).slice(0, 3).join(".")}`
          : "";
      const txt = (el.textContent || "").trim().replace(/\s+/g, " ").slice(0, 28);
      return `${tag}${cls}${txt ? `("${txt}")` : ""}`;
    };

    const docEl = document.documentElement;
    if (docEl.scrollWidth > docEl.clientWidth + 1) {
      violations.push(
        `documentElement scrollWidth (${docEl.scrollWidth}) > clientWidth (${docEl.clientWidth})`,
      );
    }

    const containerSelectors = [
      ".iwr-shell",
      ".iwr-content",
      ".iwr-card",
      ".iwr-cmdbar",
      ".iwr-snug-bar",
      ".iwr-dock-bar",
      ".iwr-setting",
      ".iwr-segmented",
      ".iwr-modal",
      ".iwr-window",
      ".iwr-tray",
      ".iwr-tray__body",
      ".iwr-approve",
      ".iwr-bar-root",
      ".iwr-bar",
    ];

    for (const sel of containerSelectors) {
      for (const el of Array.from(document.querySelectorAll(sel))) {
        if (!isVisible(el)) continue;
        const htmlEl = el as HTMLElement;
        if (htmlEl.scrollWidth > htmlEl.clientWidth + 1) {
          violations.push(
            `${sel} [${describeEl(el)}] scrollWidth (${htmlEl.scrollWidth}) > clientWidth (${htmlEl.clientWidth})`,
          );
        }
      }
    }

    const childSelectors = "button, input, .iwr-addr-chip, .iwr-segmented, .iwr-pill";
    const parentSelectors = [".iwr-modal", ".iwr-card", ".iwr-tray"];

    for (const child of Array.from(document.querySelectorAll(childSelectors))) {
      if (!isVisible(child)) continue;
      const childRect = child.getBoundingClientRect();
      for (const pSel of parentSelectors) {
        const parent = child.closest(pSel);
        if (!parent || !isVisible(parent)) continue;
        const parentRect = parent.getBoundingClientRect();
        if (childRect.right > parentRect.right + 2 || childRect.left < parentRect.left - 2) {
          violations.push(
            `child ${describeEl(child)} [${Math.round(childRect.left)}..${Math.round(childRect.right)}] overflows ${pSel} [${Math.round(parentRect.left)}..${Math.round(parentRect.right)}]`,
          );
        }
      }
    }

    return violations;
  });

  expect(issues, `Zero-overflow audit failed at ${contextLabel}:\n${issues.join("\n")}`).toEqual([]);
}

export async function assertZeroVerticalScroll(
  page: Page,
  selector: string,
  contextLabel: string,
): Promise<void> {
  const metrics = await page.locator(selector).evaluate((el) => ({
    scrollHeight: (el as HTMLElement).scrollHeight,
    clientHeight: (el as HTMLElement).clientHeight,
  }));
  expect(
    metrics.scrollHeight,
    `Zero-vertical-scroll audit failed at ${contextLabel}: ${selector} scrollHeight (${metrics.scrollHeight}) > clientHeight (${metrics.clientHeight})`,
  ).toBeLessThanOrEqual(metrics.clientHeight + 1);
}

export async function readCanvasDiagnostics(page: Page) {
  return page.evaluate(() => {
    const canvas = document.querySelector('[data-testid="remote-canvas"]') as HTMLCanvasElement | null;
    if (!canvas || canvas.width === 0 || canvas.height === 0) {
      return { width: 0, height: 0, nonZeroSamples: 0, distinctColors: 0 };
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return { width: canvas.width, height: canvas.height, nonZeroSamples: 0, distinctColors: 0 };
    }
    const colors = new Set<string>();
    let nonZero = 0;
    const sampleGrid = 6;
    for (let gy = 0; gy < sampleGrid; gy++) {
      for (let gx = 0; gx < sampleGrid; gx++) {
        const sx = Math.min(canvas.width - 1, Math.floor(((gx + 0.5) * canvas.width) / sampleGrid));
        const sy = Math.min(canvas.height - 1, Math.floor(((gy + 0.5) * canvas.height) / sampleGrid));
        const px = ctx.getImageData(sx, sy, 1, 1).data;
        if (px[0]! > 0 || px[1]! > 0 || px[2]! > 0) {
          nonZero++;
        }
        colors.add(`${px[0]},${px[1]},${px[2]}`);
      }
    }
    return {
      width: canvas.width,
      height: canvas.height,
      nonZeroSamples: nonZero,
      distinctColors: colors.size,
    };
  });
}
