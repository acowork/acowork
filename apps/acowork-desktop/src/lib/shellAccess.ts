/**
 * ADR-130 §7.2: the tooltip a shell icon carries, derived from the Gateway's
 * own verdict.
 *
 * One owner for the mapping, because two surfaces render the same icon — the
 * sidebar's node banner and the workspace panel's toolbar — and the four
 * unavailable states have different fixes. A single generic "unavailable"
 * sends the user looking for the wrong one: "this node has no shell" is a
 * node upgrade, "offline" is the machine, "disabled" is the Gateway's kill
 * switch, and `denied` (folded into `default`) is a permission the caller
 * cannot grant themselves.
 *
 * The verdict is **server-computed** (ADR-130 D3): nothing here re-derives
 * whether the caller may open a shell, it only picks words for an answer that
 * already exists. A missing field means "a Gateway older than this feature",
 * never "denied".
 */
import type { ShellAccess } from "./types";

export function shellAccessLabelKey(access: ShellAccess | undefined): string {
  switch (access) {
    case "granted":
      return "agentList.nodeShell";
    case "node_offline":
      return "agentList.nodeShellOffline";
    case "node_unsupported":
      return "agentList.nodeShellUnsupported";
    case "gateway_disabled":
      return "agentList.nodeShellDisabled";
    default:
      return "agentList.nodeShellUnavailable";
  }
}
/**
 * Whether a surface should draw the icon at all, and in which form.
 *
 * Both surfaces that render it (the sidebar's node banner, the workspace
 * panel's toolbar) ask this, so they cannot drift into "one hides, one
 * greys out" for the same verdict:
 *
 *  - `undefined` → nothing. A Gateway older than ADR-130 offers no shell on any
 *    node; a permanently dead icon is worse than an honest absence.
 *  - `denied`    → nothing. A greyed icon is still a statement about a machine
 *    the caller may not be allowed to know about.
 *  - everything else → visible, enabled only for `granted`, so the tooltip has
 *    somewhere to name the reason instead of the icon vanishing unexplained.
 */
export function shellIconState(access: ShellAccess | undefined): {
  visible: boolean;
  enabled: boolean;
} {
  if (access === undefined || access === "denied") return { visible: false, enabled: false };
  return { visible: true, enabled: access === "granted" };
}
