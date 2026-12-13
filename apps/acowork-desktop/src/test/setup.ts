/**
 * Vitest global setup (wired via `test.setupFiles` in vitest.config.ts).
 *
 * jsdom ships no `ResizeObserver`, yet overlay-scroll surfaces (chat message
 * streams, the @ picker) now mount `OverlayScrollbar`, which observes the
 * viewport to size its thumb. A no-op stub keeps those mount tests running:
 * the observer never fires, metrics stay at their zero initial value, and the
 * custom thumb simply is not rendered — none of which those tests assert on.
 * Guarded so a future jsdom that implements it is left untouched.
 */

class ResizeObserverStub {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}

/**
 * jsdom ships no layout: every element measures 0, which the virtualized
 * surfaces correctly read as "hidden pane — render nothing". Tests that mount
 * a transcript therefore need a measurable viewport, exactly as a real
 * browser gives them. One shared default here instead of a per-file mock;
 * configurable so a test can still pin its own geometry (including 0).
 *
 * The viewport is only half of it: `VirtualRowList` finds that element through
 * the surface's `useStickToBottom` callback ref, merged into a `useCallback`
 * keyed on it. Mocking `lib/stickToBottom` with a fresh `{ current: null }` per
 * render changes that callback's identity, React detaches and re-attaches the
 * node every commit, and the virtualizer never binds — zero rows regardless of
 * the geometry below. The chat transcript suites therefore run the real hook.
 */
for (const [prop, px] of [
  ["offsetHeight", 600],
  ["offsetWidth", 800],
  ["clientHeight", 600],
  ["clientWidth", 800],
] as const) {
  Object.defineProperty(HTMLElement.prototype, prop, {
    configurable: true,
    get: () => px,
  });
}

if (typeof globalThis.ResizeObserver === "undefined") {
  globalThis.ResizeObserver = ResizeObserverStub as unknown as typeof ResizeObserver;
}

/**
 * jsdom's `Blob` has no `arrayBuffer()` in the version we run, yet the Create
 * Agent wizard reads a dropped skill ZIP with `await file.arrayBuffer()` —
 * exactly as the browser offers it. Without this shim every wizard test would
 * have to hand-roll a fake File, and the fake would be the thing under test.
 *
 * Implemented on top of `FileReader` (which jsdom does provide) so the bytes
 * come from the real Blob contents, not from a test fixture.
 */
if (typeof Blob !== "undefined" && typeof Blob.prototype.arrayBuffer !== "function") {
  Blob.prototype.arrayBuffer = function arrayBuffer(this: Blob): Promise<ArrayBuffer> {
    return new Promise<ArrayBuffer>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result as ArrayBuffer);
      reader.onerror = () => reject(reader.error);
      reader.readAsArrayBuffer(this);
    });
  };
}

/**
 * jsdom also ships no `Element.scrollIntoView`, which the @ picker calls to
 * follow its highlighted row. A no-op keeps the picker mountable; nothing
 * asserts on scroll position.
 */
if (typeof Element !== "undefined" && !Element.prototype.scrollIntoView) {
  Element.prototype.scrollIntoView = function scrollIntoView() {};
}

/**
 * jsdom is not a Tauri webview, so `window.__TAURI_INTERNALS__` does not exist
 * and every `@tauri-apps/api` call throws `Cannot read properties of undefined
 * (reading 'transformCallback')`.
 *
 * That throw happens inside a React effect, so it does not fail a test
 * directly — it surfaces as an unhandled rejection AFTER the test has already
 * passed, and Vitest counts the file as failed. `FileEditorPanel` mounts
 * `usePreviewBridge`, which subscribes to the native preview events; its test
 * mocks `UrlPreviewView` but not `lib/previewHost`, so the real `listen()`
 * ran and the whole desktop job went red with "453 test files passed" in the
 * log and exit code 1.
 *
 * The stub therefore provides the internals the API needs, with `invoke`
 * resolving to `undefined` (no native side exists to call) and
 * `transformCallback` handing back a unique id. A test that needs real
 * behaviour mocks the module it calls, which is the same contract the rest of
 * the suite already uses — this stub only covers the "nobody asserted on it"
 * path, so it must not become a place where real behaviour is faked.
 */
if (typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
  let callbackSeq = 0;
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
    transformCallback(callback: unknown): number {
      callbackSeq += 1;
      void callback;
      return callbackSeq;
    },
    unregisterCallback(): void {},
    invoke(): Promise<unknown> {
      return Promise.resolve(undefined);
    },
    convertFileSrc(path: string): string {
      return path;
    },
  };

  // The event plugin keeps its own registry. Without it, the unsubscribe
  // path (`_unlisten`) throws on the unmount of every component that
  // subscribed - a second unhandled rejection after the first one was fixed.
  (window as unknown as Record<string, unknown>).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener(): void {},
  };
}

