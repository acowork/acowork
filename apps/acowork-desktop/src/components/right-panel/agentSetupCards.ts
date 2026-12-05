/**
 * agentSetupCards — Setup panel section order registry.
 *
 * Clean-style Setup uses flat SettingsSection blocks (no ExpandableRow
 * collapse). This list is the single source of truth for top-to-bottom
 * section order so tests can assert the migrated Tools / Debug cards stay
 * present without re-encoding collapse rules.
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
