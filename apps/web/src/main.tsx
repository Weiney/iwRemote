import { mountIwrApp } from "@iwr/ui";
import type { PlatformAdapter } from "@iwr/protocol";
import { createBrowserAdapter } from "./browser-adapter";
import { createNativeDesktopAdapter } from "./native-adapter";
import { localStorageKV } from "./storage";
import { version } from "../package.json";

export function resolveAdapter(): PlatformAdapter {
  if (typeof window !== "undefined" && window.__IWR_NATIVE__) {
    return createNativeDesktopAdapter(window.__IWR_NATIVE__);
  }

  const ua = typeof navigator !== "undefined" ? navigator.userAgent : "";
  const isIPadOS = /Macintosh/i.test(ua) && typeof navigator !== "undefined" && navigator.maxTouchPoints > 1;
  const isMobile =
    (typeof window !== "undefined" &&
      Boolean(window.matchMedia?.("(pointer: coarse)").matches) &&
      window.innerWidth <= 900) ||
    /iPhone|iPad|iPod|Android/i.test(ua) ||
    isIPadOS;

  const mobilePlatform =
    /iPhone|iPad|iPod/i.test(ua) || isIPadOS
      ? "ios"
      : /Android/i.test(ua)
        ? "android"
        : "web";

  return createBrowserAdapter({
    storage: localStorageKV(),
    kind: isMobile ? "mobile" : "web",
    platform: isMobile ? mobilePlatform : "web",
    appVersion: version,
  });
}

const rootEl = typeof document !== "undefined" ? document.getElementById("root") : null;
if (rootEl) {
  mountIwrApp(rootEl, resolveAdapter());
}
