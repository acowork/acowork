/**
 * The two questions "Add workspace → Browse" asks, answered separately.
 *
 * They used to share one boolean, and that is what broke: reachability (is the
 * node's `http_endpoint` loopback?) was read as "the agent runs on the
 * Gateway's machine", so a remote node that advertises a loopback endpoint —
 * a relay device, or an `advertise_host` that fell back — had its `?target=`
 * dropped. The browse then listed the *Gateway's* filesystem while the user
 * was picking a path for the remote agent, and (before the Gateway learned to
 * resolve a targetless browse to its own node row) answered `403 forbidden`
 * to everyone but an admin.
 *
 * 1. **Which machine?** — only the agent's node id answers this, and it is
 *    forwarded whenever the agent has one. Never inferred from an endpoint:
 *    a wrong guess silently browses the wrong machine.
 * 2. **May the OS folder dialog be used?** — only when the path would be
 *    picked on the machine this Desktop runs on: a local Gateway *and* a node
 *    answering on loopback. This decides the dialog, nothing else.
 */
import { isLoopbackGatewayUrl } from "../../lib/gatewayUrl";
import type { GatewayMode } from "../../lib/types";

/** The `?target=` to forward: the node the agent runs on, or `undefined` for
 * "the Gateway's own machine" (no node, or the pre-node-service `local`
 * pseudo-id). */
export function browseTargetFor(nodeId: string | undefined): string | undefined {
  if (!nodeId || nodeId === "local") return undefined;
  return nodeId;
}

/**
 * Should Browse open the OS folder dialog (a path on this Desktop's machine)?
 *
 * `false` means the in-app RemoteFolderPicker, which names the target node and
 * therefore works for every topology: gateway-local, LAN node, and a remote
 * node whose endpoint happens to be loopback.
 *
 * An unknown node / missing endpoint answers `false` as well — the picker is
 * the honest choice when we cannot tell, and it now always carries the node id.
 */
export function browseUsesOsDialog(
  gatewayMode: GatewayMode,
  nodeId: string | undefined,
  nodes: { node_id: string; http_endpoint?: string }[],
): boolean {
  // A remote or relay Gateway is not this machine, so its paths are not
  // this filesystem's paths.
  if (gatewayMode !== "local") return false;
  if (!nodeId || nodeId === "local") return true;
  const node = nodes.find((n) => n.node_id === nodeId);
  if (!node?.http_endpoint) return false;
  return isLoopbackGatewayUrl(node.http_endpoint);
}
