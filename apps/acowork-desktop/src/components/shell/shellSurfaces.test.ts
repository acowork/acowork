/**
 * Source-scan contracts for the shell surfaces (ADR-129 §13).
 *
 * Rendered-DOM assertions are the wrong tool for both of these:
 *
 * - `AgentList` pulls in the Tauri dialog plugin, the Gateway API and three
 *   stores, so mounting `NodeGroupHeader` in jsdom is unrepresentative (same
 *   trade-off as `nodeGroupHeader.test.ts`). What matters is *which states
 *   produce a clickable icon*, and that is visible in the markup.
 * - `TerminalPane` needs a real xterm instance sized by layout; the
 *   `scrollback` ceiling is a literal in its options and nothing else can
 *   prove it is still there (ADR-129 §5.6/M6 — an unbounded scrollback turns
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

describe("node shell icon (ADR-129 D3)", () => {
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
    // from it is exactly the drift ADR-129 D3 removed.
    expect(src).not.toMatch(/onOpenShell=[^>]*can_manage/);
  });
});

describe("shell host mounting", () => {
  it("is mounted once, beside the other app-wide hosts", () => {
    const layout = read("../layout/AppLayout.tsx");
    expect(layout).toContain("<ShellWindowHost />");
    expect(layout.match(/<ShellWindowHost \/>/g)).toHaveLength(1);
  });

  it("keeps transport details out of the components", () => {
    // §7.4: a component that opens its own socket would bypass the store's
    // one-window-per-node rule and the token handoff.
    for (const file of ["./ShellWindowHost.tsx", "./TerminalPane.tsx"]) {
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

  it("keeps Ctrl+C as copy-or-SIGINT, never as a swallowed key", () => {
    const src = read("./TerminalPane.tsx");
    expect(src).toContain("attachCustomKeyEventHandler");
    expect(src).toContain("term.hasSelection()");
    expect(src).toContain("clearSelection");
  });
});