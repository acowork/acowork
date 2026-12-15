/**
 * Source-scan contracts for the shell surfaces (ADR-130 §13).
 *
 * Rendered-DOM assertions are the wrong tool for both of these:
 *
 * - `AgentList` pulls in the Tauri dialog plugin, the Gateway API and three
 *   stores, so mounting `NodeGroupHeader` in jsdom is unrepresentative (same
 *   trade-off as `nodeGroupHeader.test.ts`). What matters is *which states
 *   produce a clickable icon*, and that is visible in the markup.
 * - `TerminalPane` needs a real xterm instance sized by layout; the
 *   `scrollback` ceiling is a literal in its options and nothing else can
 *   prove it is still there (ADR-130 §5.6/M6 — an unbounded scrollback turns
 *   `while true` into an OOM).
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const read = (rel: string) => readFileSync(resolve(here, rel), "utf8");

const header = (() => {
  const src = read("../agent-list/AgentList.tsx");
  return src.slice(src.indexOf("function NodeGroupHeader"));
})();

describe("node shell icon (ADR-130 D3)", () => {
  it("renders nothing for a denied caller or a Gateway without the field", () => {
    expect(header).toContain('shellAccess !== undefined && shellAccess !== "denied"');
  });

  it("renders nothing in the compact rail", () => {
    // The 64px rail cannot seat another glyph; the monitor already overflows.
    expect(header).toMatch(/shellAccess !== "denied" && !compact/);
  });

  it("makes only `granted` actionable", () => {
    expect(header).toContain('onClick={shellAccess === "granted" ? onOpenShell : undefined}');
    expect(header).toContain('disabled={shellAccess !== "granted"}');
  });

  it("keeps the reason reachable for the three unavailable states", () => {
    // A greyed icon with a tooltip beats "why is there no button?".
    expect(header).toContain("title={shellLabel}");
    expect(header).toContain("data-shell-access={shellAccess}");
  });

  it("reads the server-computed verdict, never the raw fields", () => {
    const src = read("../agent-list/AgentList.tsx");
    expect(src).toContain("shellAccess={group.node?.shell_access}");
    // `can_manage` is a *different* question (ADR-087); deriving shell access
    // from it is exactly the drift ADR-130 D3 removed.
    expect(src).not.toMatch(/onOpenShell=[^>]*can_manage/);
  });
});

describe("shell is a tab, not a window (ADR-130 §7.3)", () => {
  it("no floating host is mounted anywhere", () => {
    // The first cut rendered non-modal windows on top of the whole app: the
    // user could not chat while a shell was open. Regression guard — nothing
    // may reintroduce a window host or its geometry model.
    const layout = read("../layout/AppLayout.tsx");
    expect(layout).not.toContain("ShellWindowHost");
    expect(read("../editor/FileEditorPanel.tsx")).toContain("<ShellTabPane");
  });

  it("keeps every shell tab mounted, hiding the unfocused ones", () => {
    const panel = read("../editor/FileEditorPanel.tsx");
    // Unmounting on tab switch would drop the scrollback and the alt-screen a
    // full-screen program is holding; `hidden` is what makes switching cheap.
    expect(panel).toContain('filter((f) => f.kind === "shell")');
    expect(panel).toContain(': "hidden"');
  });

  it("binds session lifetime to tab lifetime in exactly one place", () => {
    const tabs = read("../../lib/shellTabs.ts");
    // Opening the tab starts the PTY; closing it (from *any* path: the X, close
    // others, close all) ends it. One subscription, not one wrapper per caller.
    expect(tabs).toContain("useFileEditorStore.subscribe");
    expect(tabs).toContain("closeShell(nodeId)");
    // The session store must not *import* the tab model, or the binding has
    // moved into the wrong layer (a doc comment naming it is fine — that is
    // how a reader learns where the other half lives).
    expect(read("../../stores/shellStore.ts")).not.toMatch(/from\s+"[^"]*fileEditorStore"/);
  });

  it("keeps transport details out of the components", () => {
    for (const file of ["./ShellTabPane.tsx", "./TerminalPane.tsx"]) {
      const src = read(file);
      expect(src).not.toContain("new WebSocket");
      expect(src).not.toContain("getGatewayUrl");
      expect(src).not.toContain("useAuthStore");
    }
  });
});

describe("TerminalPane", () => {
  it("caps scrollback", () => {
    expect(read("./TerminalPane.tsx")).toContain("scrollback: 5000");
  });

  /**
   * The bug the user hit: a full-screen `ls` left the prompt painted into the
   * middle of the listing and the viewport stuck above the bottom. Two causes,
   * both pinned here — a refit on every layout tick (the reflow that moves the
   * viewport happened *because* of the refit) and a viewport left above `baseY`
   * (from then on xterm stops following new output, so the shell looks frozen
   * mid-buffer while it keeps writing below).
   */
  it("coalesces refits to one per frame and re-pins the viewport after a fit", () => {
    const src = read("./TerminalPane.tsx");
    expect(src).toContain("requestAnimationFrame(runSync)");
    expect(src).toContain("cancelAnimationFrame(frame)");
    // Only when the user has not scrolled back deliberately.
    expect(src).toContain("buffer.viewportY >= buffer.baseY");
    expect(src).toContain("term.scrollToBottom()");
  });

  /**
   * The "blinking cursor, no prompt" hang: subscribing to output *replays* the
   * bytes the node sent before this pane mounted, and on Windows the very first
   * one is ConPTY's DSR (`ESC[6n`), which it will not paint past until answered.
   * xterm answers through `onData`, so a pane that subscribes first renders the
   * question into a void — intermittent, and gone after a reopen because by then
   * the DSR is not buffered any more. Ordering is the contract.
   */
  it("binds input before it replays buffered output", () => {
    const src = read("./TerminalPane.tsx");
    const input = src.indexOf("term.onData(");
    const output = src.indexOf("subscribeShellOutput(nodeId");
    expect(input).toBeGreaterThan(-1);
    expect(output).toBeGreaterThan(input);
  });

  it("keeps Ctrl+C as copy-or-SIGINT, never as a swallowed key", () => {
    const src = read("./TerminalPane.tsx");
    expect(src).toContain("attachCustomKeyEventHandler");
    expect(src).toContain("term.hasSelection()");
    expect(src).toContain("clearSelection");
  });

  /**
   * Ctrl+V, twice-moved target.
   *
   * First it was a pane paste *in addition to* xterm's own `paste` DOM
   * listener, so every paste arrived twice — a token pasted into the shell
   * became `TOKENTOKEN` and `gh auth login` rejected a token that never
   * existed, while the same token pasted into the Windows console worked.
   * Then the pane stopped pasting at all, which was only half a fix: xterm
   * maps Ctrl+V to 0x16 and sends it *first*, so a bash node ran readline's
   * quoted-insert, echoed `^V` and swallowed the text. It looked fine on a
   * Windows node purely because PSReadLine binds ^V to Paste.
   *
   * The one delivery that works on both is: preventDefault (no native `paste`
   * event, no 0x16) + `term.paste()` (xterm's pipeline keeps bracketed paste
   * and the `\r?\n -> \r` normalisation a raw-mode password prompt needs).
   */
  it("delivers a paste exactly once, through xterm's own pipeline", () => {
    const src = read("./TerminalPane.tsx");
    expect(src).toContain('key === "v"');
    expect(src).toContain("event.preventDefault()");
    expect(src).toContain("term.paste(");
    // `writeShellInput` here would skip bracketed paste and the `\r`
    // normalisation; it is the pane's key path, not its paste path.
    expect(src).not.toContain("writeShellInput(nodeId, encoder.encode(text");
  });
});