// Injected into the page before any app script (Playwright `addInitScript`).
//
// Outside a Tauri webview `window.__TAURI_INTERNALS__` does not exist, and the
// desktop stores import `@tauri-apps/api/core` at module scope — the first
// `invoke()` would throw. This is the same minimal stub as `src/test/setup.ts`
// so an L3 page can mount the REAL components and stores in a plain browser;
// no native side exists, so every command resolves to `undefined`.
//
// Test-only: this file is never imported by the app bundle.
(() => {
  if (window.__TAURI_INTERNALS__) return;
  let seq = 0;
  window.__TAURI_INTERNALS__ = {
    transformCallback(callback) {
      seq += 1;
      void callback;
      return seq;
    },
    unregisterCallback() {},
    invoke() {
      return Promise.resolve(undefined);
    },
    convertFileSrc(path) {
      return path;
    },
  };
  // The event plugin keeps its own registry; without it the unsubscribe path
  // throws on the unmount of every component that subscribed.
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
})();
