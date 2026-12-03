/**
 * Which workspace a surface is working in — one rule, two readers.
 *
 * The right-hand workspace panel ([WorkspaceExplorer](../../components/workspace/WorkspaceExplorer.tsx))
 * and the oversize-text spill ([composerSpillSend](./composerSpillSend.ts))
 * must agree: if the panel and the composer disagree, a long message becomes a
 * file in a directory the human is not looking at, and "Add to Chat" chips point
 * at a workspace the tree is not showing. `resolveExplorerWorkspaceId` used to
 * live in the panel component; it is a data rule, not a rendering one, so it
 * lives here and the panel re-exports it.
 *
 *  - **Chat surface** → the Chat session's OWN workspace: its `session_config`
 *    draft pick, falling back to the execution session's (as a read-only display
 *    default when the chat has never picked) and then agent home. Picking there
 *    writes the Chat session's config and never a session workspace — an
 *    execution session is not re-pointed by a Chat-surface choice; the pick only
 *    seeds a session the router creates.
 *  - **Execution surface** → the active session's workspace (the real working
 *    directory), else agent home.
 */

/** Agent home — the workspace id the Runtime maps to its own `work_dir`. */
export const AGENT_HOME_WORKSPACE_ID = "__agent_home__";

export function resolveSurfaceWorkspaceId(
  activeSessionId: string | null,
  sessionWorkspaceMap: Record<string, string>,
  chatDraftWorkspace: string | null | undefined,
  onChatSurface: boolean,
): string {
  const sessionWs = activeSessionId
    ? (sessionWorkspaceMap[activeSessionId] ?? AGENT_HOME_WORKSPACE_ID)
    : AGENT_HOME_WORKSPACE_ID;
  if (onChatSurface) return chatDraftWorkspace ?? sessionWs;
  return sessionWs;
}