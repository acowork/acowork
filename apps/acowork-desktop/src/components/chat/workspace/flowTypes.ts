/**
 * Chat workspace flow — node model for the minimise-to-canvas view.
 *
 * Pair tree: Bot → Chat → Exec. Group tree: Group → Bot → Chat → Exec.
 * Opening any node leaves the canvas for the matching fullscreen surface.
 */
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";

export type FlowNodeKind = "agent" | "group" | "member" | "chat" | "exec";

export interface FlowNode {
  /** Stable id inside one canvas render. */
  id: string;
  kind: FlowNodeKind;
  parentId: string | null;
  title: string;
  subtitle?: string;
  /** Session / member is mid-turn. */
  live?: boolean;
  /** Turn finished out of view — same cue as the Chat-strip avatar dot. */
  unread?: boolean;
  /** Avatar fields for agent / member cards. */
  agentId?: string;
  avatar?: string | null;
  version?: string | null;
  builtinAvatar?: string | null;
  /** Group mosaic uses the session id. */
  groupSessionId?: string;
  /** Navigation payload. */
  entry: ChatWorkspaceEntry;
  sessionId?: string;
  /** Exec under a group member — which bot owns the session. */
  ownerAgentId?: string;
  /** Group Chat Source cite land-on row, when known from the transcript. */
  citeSeq?: number;
}

export interface FlowTree {
  rootId: string;
  nodes: FlowNode[];
}

export interface LaidOutNode extends FlowNode {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface ChatFlowOpenTarget {
  entry: ChatWorkspaceEntry;
  /** Deeper focus once the fullscreen surface is up. */
  focus?: {
    kind: "chat" | "exec" | "member";
    agentId?: string;
    sessionId?: string;
    /** Group Chat Source cite land-on row (ADR-135 §9.10 R2 #7). */
    citeSeq?: number;
  };
}
