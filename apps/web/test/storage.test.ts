import { beforeEach, describe, expect, it } from "vitest";
import { localStorageKV, normalizeKeyboardPopupMode, normalizePersistedViewer, normalizeTouchMode } from "../src/storage";

describe("localStorageKV", () => {
  beforeEach(() => localStorage.clear());

  it("reads, writes and removes values in window.localStorage", async () => {
    const kv = localStorageKV();
    expect(await kv.get("iwr.test")).toBeNull();
    await kv.set("iwr.test", "v1");
    expect(localStorage.getItem("iwr.test")).toBe("v1");
    expect(await kv.get("iwr.test")).toBe("v1");
    await kv.remove("iwr.test");
    expect(localStorage.getItem("iwr.test")).toBeNull();
  });

  it("survives window.localStorage getter throwing SecurityError without crashing and falls back to in-memory Map", async () => {
    const origDesc = Object.getOwnPropertyDescriptor(window, "localStorage");
    const globalOrigDesc = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    const throwSecurity = () => {
      throw new DOMException("The operation is insecure.", "SecurityError");
    };
    try {
      Object.defineProperty(window, "localStorage", { configurable: true, get: throwSecurity });
      Object.defineProperty(globalThis, "localStorage", { configurable: true, get: throwSecurity });

      // Must not throw synchronously during construction!
      const kv = localStorageKV();
      expect(await kv.get("iwr.sec")).toBeNull();
      await kv.set("iwr.sec", "mem-val");
      expect(await kv.get("iwr.sec")).toBe("mem-val");
      await kv.remove("iwr.sec");
      expect(await kv.get("iwr.sec")).toBeNull();
    } finally {
      if (origDesc) Object.defineProperty(window, "localStorage", origDesc);
      if (globalOrigDesc) Object.defineProperty(globalThis, "localStorage", globalOrigDesc);
    }
  });

  it("falls back to in-memory Map when Storage.setItem throws QuotaExceededError", async () => {
    const backing = new Map<string, string>([["iwr.quota", "stale"]]);
    const quotaStore: Storage = {
      get length() {
        return backing.size;
      },
      clear() {
        backing.clear();
      },
      getItem(key: string) {
        return backing.get(key) ?? null;
      },
      key(index: number) {
        return Array.from(backing.keys())[index] ?? null;
      },
      removeItem(key: string) {
        backing.delete(key);
      },
      setItem() {
        throw new DOMException("Quota exceeded", "QuotaExceededError");
      },
    };

    const kv = localStorageKV(quotaStore);
    expect(await kv.get("iwr.quota")).toBe("stale");
    await kv.set("iwr.quota", "fresh-in-memory");
    expect(await kv.get("iwr.quota")).toBe("fresh-in-memory");
    await kv.remove("iwr.quota");
    expect(await kv.get("iwr.quota")).toBeNull();
  });

  it("normalizes legacy viewer.touchMode 'snug' to 'inertial' and validates persisted viewer fields", () => {
    expect(normalizeTouchMode("snug", "touchpad")).toBe("inertial");
    expect(normalizeTouchMode("inertial", "touchpad")).toBe("inertial");
    expect(normalizeTouchMode("touch", "touchpad")).toBe("touch");
    expect(normalizeTouchMode("touchpad", "inertial")).toBe("touchpad");
    expect(normalizeTouchMode("unknown", "touchpad")).toBe("touchpad");

    expect(normalizeKeyboardPopupMode("auto")).toBe("auto");
    expect(normalizeKeyboardPopupMode("pill")).toBe("pill");
    expect(normalizeKeyboardPopupMode("manual")).toBe("manual");
    expect(normalizeKeyboardPopupMode("bogus", "pill")).toBe("pill");

    expect(
      normalizePersistedViewer(
        {
          scaleMode: "original",
          showStats: true,
          touchMode: "snug",
          keyboardPopupMode: "pill",
          outputScalePermille: 500,
          shortcutGrabEnabled: false,
        },
        {
          scaleMode: "fit",
          showStats: false,
          touchMode: "touchpad",
          keyboardPopupMode: "auto",
          outputScalePermille: 1000,
          shortcutGrabEnabled: true,
        },
      ),
    ).toEqual({
      scaleMode: "original",
      showStats: true,
      touchMode: "inertial",
      keyboardPopupMode: "pill",
      outputScalePermille: 500,
      shortcutGrabEnabled: false,
    });

    expect(
      normalizePersistedViewer(
        { scaleMode: "original", showStats: true, touchMode: "snug", keyboardPopupMode: "invalid", outputScalePermille: 999 },
        {
          scaleMode: "fit",
          showStats: false,
          touchMode: "touchpad",
          keyboardPopupMode: "auto",
          outputScalePermille: 1000,
          shortcutGrabEnabled: true,
        },
      ),
    ).toEqual({
      scaleMode: "original",
      showStats: true,
      touchMode: "inertial",
      keyboardPopupMode: "auto",
      outputScalePermille: 1000,
      shortcutGrabEnabled: true,
    });
  });
});
