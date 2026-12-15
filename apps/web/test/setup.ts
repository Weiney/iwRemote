if (typeof window !== "undefined") {
  try {
    if (!globalThis.localStorage || typeof globalThis.localStorage.clear !== "function") {
      const mem = new Map<string, string>();
      const shim: Storage = {
        get length() {
          return mem.size;
        },
        clear() {
          mem.clear();
        },
        getItem(k) {
          return mem.has(String(k)) ? mem.get(String(k))! : null;
        },
        key(i) {
          return Array.from(mem.keys())[i] ?? null;
        },
        removeItem(k) {
          mem.delete(String(k));
        },
        setItem(k, v) {
          mem.set(String(k), String(v));
        },
      };
      Object.defineProperty(globalThis, "localStorage", {
        value: shim,
        configurable: true,
        writable: true,
      });
      Object.defineProperty(window, "localStorage", {
        value: shim,
        configurable: true,
        writable: true,
      });
    }
  } catch {
    /* ignore */
  }
}
