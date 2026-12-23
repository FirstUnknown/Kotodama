// Tauri 2 <-> Kotodama frontend IPC bridge.
// Exposes the same `window.pywebview.api` contract expected by `app.js`
// and forwards backend Tauri events into `window.onBackendEvent`.
(function () {
  if (!window.__TAURI__ || !window.__TAURI__.core) return;

  const invoke = window.__TAURI__.core.invoke;
  const listen = window.__TAURI__.event && window.__TAURI__.event.listen;

  const apiProxy = new Proxy(
    {},
    {
      get(_target, method) {
        if (typeof method !== "string") return undefined;
        return (...args) => invoke("api_dispatch", { method, args });
      },
    }
  );

  window.pywebview = { api: apiProxy };

  if (listen) {
    listen("backend-event", (event) => {
      if (typeof window.onBackendEvent === "function") {
        window.onBackendEvent(event.payload);
      }
    });
    listen("close-requested", () => {
      if (typeof window.onCloseRequested === "function") {
        window.onCloseRequested();
      }
    });
  }

  window.addEventListener("DOMContentLoaded", () => {
    setTimeout(() => {
      window.dispatchEvent(new Event("pywebviewready"));
    }, 0);
  });
})();
