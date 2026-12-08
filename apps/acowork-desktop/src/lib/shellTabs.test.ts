/**
 * The shell ⇄ tab binding (ADR-130 §7.3).
 *
 * Moving a shell from a floating window to an editor tab moved a *lifecycle*
 * with it: the tab is now the only thing that says "somebody is using this
 * machine", so "tab closed" must mean "PTY closed". These tests pin that
 * equivalence in both directions, because the failure mode is silent — a node
 * keeps one of its four PTY slots until the 20-minute idle timeout, and the
 * user's only clue is a session list they will never open.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => {
  const conn = {
    send: vi.fn(),
    resize: vi.fn(),
    close: vi.fn(),
    stats: { bytesIn: 0, bytesOut: 0 },
  };
  return { conn, connectShell: vi.fn() };
});

vi.mock("./shellConnection", () => ({
  connectShell: h.connectShell.mockImplementation(async () => h.conn),
}));

// Partial: other modules in the graph import this logger's level API.
vi.mock("./logger", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./logger")>()),
  log: { trace: vi.fn(), debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}));

vi.mock("./session/tokens", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./session/tokens")>();
  return { ...actual, acquire: async () => "token-1" };
});

import { useFileEditorStore } from "../stores/fileEditorStore";
import { useShellStore } from "../stores/shellStore";
import { openNodeShellTab, watchShellTabs } from "./shellTabs";
import { markTerminalPaneMounted, __resetShellPanesForTests } from "./shellPanes";
import { log } from "./logger";

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

const shellTabs = () =>
  useFileEditorStore.getState().openFiles.filter((f) => f.kind === "shell");

beforeEach(() => {
  // Through the store, not `setState`: `closeShell` is what clears the
  // module-level "requested directory" bookkeeping, so a test that skips it
  // would carry one case's cwd into the next.
  useShellStore.getState().closeShell("node-1");
  useFileEditorStore.setState({ openFiles: [], activeFileId: null });
  useShellStore.setState({ sessions: {}, sessionLists: {} });
  h.connectShell.mockClear();
  h.conn.close.mockClear();
});

describe("openNodeShellTab", () => {
  it("opens one tab and starts one session", async () => {
    openNodeShellTab("node-1", "box-1");
    await flush();

    expect(shellTabs()).toHaveLength(1);
    // The tab is named after the node — the strip shows a machine, not a path.
    expect(shellTabs()[0].fileName).toBe("box-1");
    expect(shellTabs()[0].shellNodeId).toBe("node-1");
    expect(useFileEditorStore.getState().activeFileId).toBe("shell:node-1");
    expect(useShellStore.getState().sessions["node-1"]).toBeTruthy();
  });

  it("focuses the existing tab instead of opening a second one", async () => {
    openNodeShellTab("node-1", "box-1");
    await flush();
    // Focus something else the way another tab would, then click again.
    useFileEditorStore.setState({ activeFileId: null });

    openNodeShellTab("node-1", "box-1");
    await flush();

    expect(shellTabs()).toHaveLength(1);
    expect(useFileEditorStore.getState().activeFileId).toBe("shell:node-1");
    expect(h.connectShell).toHaveBeenCalledTimes(1);
  });

  // ADR-130 §7.1: the workspace panel passes the directory it is showing, so the
  // prompt lands where the user is looking instead of the node's home.
  it("passes the workspace directory through to the session", async () => {
    openNodeShellTab("node-1", "box-1", { cwd: "/home/dev/proj" });
    await flush();

    expect(h.connectShell).toHaveBeenCalledTimes(1);
    expect(h.connectShell.mock.calls[0][0]).toMatchObject({ nodeId: "node-1", cwd: "/home/dev/proj" });
  });

  // The tab id is `shell:<nodeId>`, so the panel icon and the sidebar banner
  // icon are the *same* terminal. A second click must not restart it with the
  // new cwd either — a running shell does not teleport, and killing it to
  // honour a directory would throw away the user's scrollback and its children.
  it("reuses a live session instead of restarting it in the new directory", async () => {
    openNodeShellTab("node-1", "box-1", { cwd: "/a" });
    await flush();
    openNodeShellTab("node-1", "box-1", { cwd: "/b" });
    await flush();

    expect(h.connectShell).toHaveBeenCalledTimes(1);
    expect(h.connectShell.mock.calls[0][0]).toMatchObject({ cwd: "/a" });
    expect(h.conn.close).not.toHaveBeenCalled();
  });

  it("opens at the node's own default when no directory is known", async () => {
    openNodeShellTab("node-1", "box-1");
    await flush();

    expect(h.connectShell.mock.calls[0][0].cwd).toBeUndefined();
  });

  it("does not disturb file tabs that are already open", async () => {
    useFileEditorStore.setState({
      openFiles: [
        {
          id: "a:w:/x.ts",
          agentId: "a",
          workspaceId: "w",
          relPath: "x.ts",
          fileName: "x.ts",
          content: "",
          originalContent: "",
          loading: false,
          saving: false,
          language: "typescript",
          dirty: false,
          mode: "edit",
          kind: "file",
        },
      ],
      activeFileId: "a:w:/x.ts",
    });

    openNodeShellTab("node-1", "box-1");
    await flush();

    expect(useFileEditorStore.getState().openFiles).toHaveLength(2);
    expect(useFileEditorStore.getState().activeFileId).toBe("shell:node-1");
  });
});

/**
 * "The tab is open, the session is healthy, and nothing is drawing it."
 *
 * Nothing else can report this: the pane that would log is the one missing.
 * The watchdog must therefore be precise in both directions — it fires when no
 * pane attaches, and it stays quiet when the user has simply closed the tab.
 */
describe("the pane watchdog", () => {
  const advance = (ms: number) => vi.advanceTimersByTime(ms);

  beforeEach(() => {
    __resetShellPanesForTests();
    vi.mocked(log.warn).mockClear();
  });

  const paneWarnings = () =>
    vi.mocked(log.warn).mock.calls.filter(([msg]) => String(msg).includes("no terminal pane mounted"));

  it("warns when a tab outlives its pane", async () => {
    vi.useFakeTimers();
    try {
      openNodeShellTab("node-1", "box-1");
      advance(3_000);
      expect(paneWarnings()).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stays quiet once a pane attaches", async () => {
    vi.useFakeTimers();
    try {
      openNodeShellTab("node-1", "box-1");
      markTerminalPaneMounted("node-1");
      advance(3_000);
      expect(paneWarnings()).toHaveLength(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stays quiet when the tab was closed again", async () => {
    vi.useFakeTimers();
    try {
      openNodeShellTab("node-1", "box-1");
      // Closing the tab is a legitimate reason for no pane to exist.
      useFileEditorStore.setState({ openFiles: [], activeFileId: null });
      advance(3_000);
      expect(paneWarnings()).toHaveLength(0);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("watchShellTabs", () => {
  it("ends the session when its tab is closed", async () => {
    const stop = watchShellTabs();
    openNodeShellTab("node-1", "box-1");
    await flush();

    // Close through the *store* — the same call the × button, "close others"
    // and "close all" all funnel through.
    useFileEditorStore.setState({ openFiles: [], activeFileId: null });
    await flush();

    expect(useShellStore.getState().sessions["node-1"]).toBeUndefined();
    // The socket is what makes the node reap the child.
    expect(h.conn.close).toHaveBeenCalled();
    stop();
  });

  it("leaves a session alone when an unrelated tab closes", async () => {
    const stop = watchShellTabs();
    openNodeShellTab("node-1", "box-1");
    await flush();

    const files = useFileEditorStore.getState().openFiles;
    useFileEditorStore.setState({ openFiles: files, activeFileId: "shell:node-1" });
    await flush();

    expect(useShellStore.getState().sessions["node-1"]).toBeTruthy();
    expect(h.conn.close).not.toHaveBeenCalled();
    stop();
  });

  it("stops watching once unsubscribed", async () => {
    const stop = watchShellTabs();
    openNodeShellTab("node-1", "box-1");
    await flush();
    stop();

    useFileEditorStore.setState({ openFiles: [], activeFileId: null });
    await flush();

    expect(useShellStore.getState().sessions["node-1"]).toBeTruthy();
  });
});