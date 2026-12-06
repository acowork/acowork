/**
 * agentSetupCards — Setup panel section order registry.
 *
 * Clean-style Setup uses collapsible SettingsSection blocks (title row +
 * chevron, body revealed on click). This list is the single source of
 * truth for top-to-bottom section order so tests can assert the migrated
 * Tools / Debug cards stay present without re-encoding collapse rules.
 */

/** Every level-1 section the Setup panel renders, in render order. */
export type AgentSetupCardId =
  | "agentInfo"
  | "permissions"
  | "sessionParams"
  | "modelParams"
  | "chatRouter"
  | "promptsSkills"
  | "builtinTools"
  | "mcpServers";

/** Top-to-bottom section order. */
export const AGENT_SETUP_CARDS: readonly AgentSetupCardId[] = [
  "agentInfo",
  "permissions",
  "sessionParams",
  "modelParams",
  "chatRouter",
  "promptsSkills",
  "builtinTools",
  "mcpServers",
];

/**
 * Default open state per Setup section — the Setup panel is a two-level
 * tree (title row + chevron), so only Bot Info starts expanded; every
 * other section waits for the user to open it.
 */
export const AGENT_SETUP_DEFAULT_OPEN: Record<AgentSetupCardId, boolean> = {
  agentInfo: true,
  permissions: false,
  sessionParams: false,
  modelParams: false,
  chatRouter: false,
  promptsSkills: false,
  builtinTools: false,
  mcpServers: false,
};
