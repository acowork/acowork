/**
 * Shell ⇄ tab binding (ADR-130 §7.3).
 *
 * A shell is shown as a tab in the editor pane, so two stores have to agree:
 * `fileEditorStore` owns *tabs* and knows nothing about PTYs,
 * `shellStore` owns *sessions* and knows nothing about tabs. This module is
 * the only place that couples them, in one direction each way:
 *
 *   open a shell tab   →  start (or reuse) that node's session
 *   close a shell tab  →  end that node's session
 *
 * Why a subscription instead of wrapping every close path: tabs are closed
 * from the × button, "close others", "close all", a batch-confirm dialog and
 * (in time) any other caller. A wrapper would have to be remembered by each
 * one; comparing `openFiles` before/after catches the *fact* that the tab is
 * gone regardless of who removed it. `shellStore` has no import of this file,
 * so the dependency graph stays acyclic: business glue → both models.
 */
import { useFileEditorStore } from "../stores/fileEditorStore";
import { useShellStore } from "../stores/shellStore";
import { hasTerminalPane } from "./shellPanes";
import { log } from "./logger";

/** `shell:<nodeId>` — the tab id this module owns. */
const SHELL_TAB_PREFIX = "shell:";

/**
 * Show `nodeId`'s shell: open (or focus) its tab, then make sure a session is
 * running for it. Both halves are idempotent, so a double click — or a tab
 * that survived a reconnect — never spawns a second PTY on the machine.
 *
 * `opts.cwd` is the directory the prompt should start in (ADR-130 §7.1) — the
 * workspace panel passes the workspace root so its shell icon opens *in* the
 * workspace. It lands only when no session exists yet for that node: the tab
 * id is `shell:<nodeId>`, so an already-open shell is focused rather than
 * re-rooted.
 */
export function openNodeShellTab(
  nodeId: string,
  nodeName: string,
  opts?: { cwd?: string },
): void {
  useFileEditorStore.getState().openShellTab(nodeId, nodeName);
  useShellStore.getState().openShell(nodeId, nodeName, opts);
  watchForPaneThatNeverMounted(nodeId);
}

/** How long a tab may exist with no terminal attached before we say so. */
const PANE_ATTACH_DEADLINE_MS = 2_000;

/**
 * "The tab is open, the PTY is running, and nothing is rendering it."
 *
 * A pane that never mounts produces no log line anywhere — the session is
 * healthy, the node is sending bytes, and the editor shows an empty area. The
 * only party that can report the *absence* is the one that opened the tab, so
 * this is a watchdog rather than a pane-side diagnostic.
 *
 * Being late is not a failure (a slow first paint is normal); never arriving
 * is, and that is all this reports.
 */
function watchForPaneThatNeverMounted(nodeId: string): void {
  setTimeout(() => {
    const session = useShellStore.getState().sessions[nodeId];
    const tab = useFileEditorStore
      .getState()
      .openFiles.find((f) => f.kind === "shell" && f.shellNodeId === nodeId);
    if (!tab) return; // the user closed it again — nothing to render, by design
    if (!session || hasTerminalPane(nodeId)) return;
    log.warn("[shell] shell tab is open but no terminal pane mounted", {
      nodeId,
      status: session.status,
      waitedMs: PANE_ATTACH_DEADLINE_MS,
    });
  }, PANE_ATTACH_DEADLINE_MS);
}

/** The node ids of open shell tabs, in tab order. */
function shellNodeIdsOf(files: ReadonlyArray<{ id: string; kind: string }>): string[] {
  return files
    .filter((f) => f.kind === "shell")
    .map((f) => f.id.slice(SHELL_TAB_PREFIX.length));
}

/**
 * Keep session lifetime equal to tab lifetime. Returns an unsubscribe.
 *
 * Mounted once, from the app layout: a module-level side effect would run
 * (and keep a subscription alive) in every test that imports a store.
 */
export function watchShellTabs(): () => void {
  return useFileEditorStore.subscribe((state, prev) => {
    if (state.openFiles === prev.openFiles) return;
    const open = new Set(shellNodeIdsOf(state.openFiles));
    for (const nodeId of shellNodeIdsOf(prev.openFiles)) {
      if (open.has(nodeId)) continue;
      // The tab is gone: the PTY is what the tab was *for*. This closes the
      // socket, which makes the node reap the child — a shell nobody can see
      // must not keep holding one of the machine's four slots.
      useShellStore.getState().closeShell(nodeId);
    }
  });
}