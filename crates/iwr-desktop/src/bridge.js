(function () {
  if (window !== window.top || window.__IWR_NATIVE__) return;

  let nextId = 1;
  const pending = new Map();
  const listeners = new Set();

  Object.defineProperty(window, "__IWR_NATIVE_DISPATCH__", {
    configurable: true,
    enumerable: false,
    writable: false,
    value: function (msg) {
      if (!msg || typeof msg !== "object") return;

      if (msg.type === "response" && typeof msg.id === "number") {
        const entry = pending.get(msg.id);
        if (!entry) return;
        pending.delete(msg.id);
        if (msg.ok) {
          entry.resolve(msg.result);
        } else {
          entry.reject(new Error(typeof msg.error === "string" ? msg.error : "IPC error"));
        }
        return;
      }

      if (msg.type === "event" && typeof msg.event === "string") {
        for (const cb of Array.from(listeners)) {
          try {
            cb({ event: msg.event, payload: msg.payload });
          } catch (err) {
            console.error("[iwr-native] listener error:", err);
          }
        }
      }
    },
  });

  Object.defineProperty(window, "__IWR_NATIVE__", {
    configurable: true,
    enumerable: true,
    writable: false,
    value: Object.freeze({
      invoke(method, params) {
        return new Promise((resolve, reject) => {
          if (!window.ipc || typeof window.ipc.postMessage !== "function") {
            reject(new Error("Native IPC bridge is unavailable"));
            return;
          }
          const id = nextId++;
          pending.set(id, { resolve, reject });
          try {
            window.ipc.postMessage(
              JSON.stringify({
                id,
                method: String(method),
                params: params === undefined ? {} : params,
              })
            );
          } catch (err) {
            pending.delete(id);
            reject(err);
          }
        });
      },
      onEvent(cb) {
        if (typeof cb !== "function") return function () {};
        listeners.add(cb);
        return function () {
          listeners.delete(cb);
        };
      },
    }),
  });
})();
