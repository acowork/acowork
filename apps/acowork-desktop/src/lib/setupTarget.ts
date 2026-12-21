/**
 * ADR-135 D15: Setup can target the primary agent or a named subagent.
 * Child config lives under `{work_dir}/subagents/<name>/workspace/`;
 * Runtime/Gateway accept `?subagent=<name>` on config/tools routes.
 *
 * Prompts/Skills browse the restricted package workspace. When Setup
 * targets a child, Desktop uses a synthetic workspace id
 * (`__agent_package__:<name>`); Runtime swaps `package_dir` to that
 * child's definition root so the tree shows the child's prompts/skills
 * (no primary `chat.md`).
 */

export const PACKAGE_WORKSPACE_PRIMARY = "__agent_package__";

/** Package workspace id for Prompts/Skills — primary or `__agent_package__:<name>`. */
export function packageWorkspaceId(
  setupTarget: string | null | undefined,
): string {
  if (!setupTarget) return PACKAGE_WORKSPACE_PRIMARY;
  return `${PACKAGE_WORKSPACE_PRIMARY}:${setupTarget}`;
}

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
