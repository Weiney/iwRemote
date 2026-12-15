/**
 * Returns true on iPadOS devices (classic iPad UA, iPadOS desktop-class Safari UA with touch,
 * or tablet-sized physical screen >= 700pt on the shorter edge).
 */
export function isIPadDevice(): boolean {
  const nav = typeof navigator !== "undefined" ? navigator : undefined;
  const ua = nav?.userAgent ?? "";
  if (/iPad/i.test(ua)) return true;
  if (/Macintosh/i.test(ua) && (nav?.maxTouchPoints ?? 0) > 1) return true;
  if (typeof window !== "undefined" && window.screen) {
    const minSide = Math.min(window.screen.width || 0, window.screen.height || 0);
    if (minSide >= 700) return true;
  }
  return false;
}
