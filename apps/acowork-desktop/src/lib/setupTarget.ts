/**
 * ADR-135 D15: Setup can target the primary agent or a named subagent.
 * Child config lives under `{work_dir}/subagents/<name>/workspace/`;
 * Runtime/Gateway accept `?subagent=<name>` on config/tools routes.
 */

/** Append `?subagent=` when Setup is editing a child host. */
export function withSetupTargetQuery(
  url: string,
  setupTarget: string | null | undefined,
): string {
  if (!setupTarget) return url;
  const sep = url.includes("?") ? "&" : "?";
  return `${url}${sep}subagent=${encodeURIComponent(setupTarget)}`;
}

/**
 * localStorage / in-memory key for a Setup profile slot.
 * Primary stays `agentId`; a child is `agentId::sub:<name>` so the two
 * never share one AgentProfileSettings object.
 */
export function setupProfileStorageKey(
  agentId: string,
  setupTarget: string | null | undefined,
): string {
  if (!setupTarget) return agentId;
  return `${agentId}::sub:${setupTarget}`;
}
