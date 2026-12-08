/**
 * Which nodes currently have a *mounted* terminal pane.
 *
 * The store deliberately does not model "where a session is shown" (ADR-130
 * §7.3 — the tab model owns that), so "a session is running but nothing has
 * ever rendered it" is invisible from the session table. That is exactly the
 * failure this registry makes observable: a shell tab whose xterm never
 * mounted shows a blank editor and produces no error anywhere.
 *
 * It is a counter, not a boolean, because a remount (reconnect, tab re-key)
 * overlaps the new pane's mount with the old pane's cleanup, and the
 * overlapping order is not guaranteed.
 */

const mounted = new Map<string, number>();

/** Called from the pane's effect — before the emulator is opened. */
export function markTerminalPaneMounted(nodeId: string): void {
  mounted.set(nodeId, (mounted.get(nodeId) ?? 0) + 1);
}

/** Called from the same effect's cleanup. */
export function markTerminalPaneUnmounted(nodeId: string): void {
  const next = (mounted.get(nodeId) ?? 0) - 1;
  if (next > 0) mounted.set(nodeId, next);
  else mounted.delete(nodeId);
}

/** Is anything on screen actually rendering this node's terminal? */
export function hasTerminalPane(nodeId: string): boolean {
  return (mounted.get(nodeId) ?? 0) > 0;
}

/** Test hook: drop the registry between cases. */
export function __resetShellPanesForTests(): void {
  mounted.clear();
}