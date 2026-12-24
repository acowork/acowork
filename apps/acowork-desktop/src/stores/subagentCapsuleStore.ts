/**
 * ADR-135 P3: secondary capsules for in-package subagent sessions.
 *
 * Bound to the current parent *execution* session — never enters
 * `openSessionIds` / Session tab strip (D12 U5/U6). Closing a capsule is
 * a view-only action (D13 R5); Runtime is notified so reclaim pins clear.
 */

import { create } from "zustand";
import { getGatewayUrl } from "../lib/config";

/** ADR-135 D12 U1 / U8 — session_state vocabulary on the light bubble / capsule. */
export type SubagentLiveStatus =
  | "running"
  | "waiting_approval"
  | "idle"
  | "failed";

export type SubagentCapsule = {
  name: string;
  childSessionId: string;
  /** Latest assistant summary at open time (from the sync tool result). */
  summary: string;
  parentSessionId: string;
  /** Last known live status (U1/U8); optional for older open capsules. */
  liveStatus?: SubagentLiveStatus;
};

type AgentCapsuleState = {
  /** Capsules opened under each parent exec session id. */
  byParent: Record<string, SubagentCapsule[]>;
  /** Active capsule key `${parentSessionId}::${name}`, or null = parent view. */
  activeKey: string | null;
  /**
   * ADR-135 §9.10 R2 #7, the second hop: the execute session a chat surface's
   * delegation bubble opened, drawn read-only over the transcript. Null = none.
   */
  agentSessionId: string | null;
};

type SubagentCapsuleStore = {
  agents: Record<string, AgentCapsuleState>;
  openCapsule: (
    agentId: string,
    capsule: SubagentCapsule,
  ) => void;
  closeCapsule: (
    agentId: string,
    parentSessionId: string,
    name: string,
  ) => void;
  setActive: (agentId: string, key: string | null) => void;
  /** Open / close the read-only execute-session view (R2 #7 second hop). */
  openAgentSession: (agentId: string, sessionId: string) => void;
  closeAgentSession: (agentId: string) => void;
  clearParent: (agentId: string, parentSessionId: string) => void;
  /** ADR-135 U8: update live status / attention on an open capsule. */
  patchCapsule: (
    agentId: string,
    parentSessionId: string,
    name: string,
    patch: Partial<Pick<SubagentCapsule, "liveStatus" | "summary">>,
  ) => void;
};

const EMPTY: AgentCapsuleState = { byParent: {}, activeKey: null, agentSessionId: null };

/**
 * Stable empties for subscribers.
 *
 * A zustand selector that returns a fresh literal is a new snapshot on every
 * check: `useSyncExternalStore` re-renders, re-checks, sees a different
 * snapshot again, and React aborts the component with "Maximum update depth
 * exceeded". So a component that reads a not-yet-existing agent's capsules
 * (the normal state on a cold start, before any `intent_send` has run) must
 * fall back to these, never to `?? {}` / `?? []`.
 */
export const NO_CAPSULES_BY_PARENT: Record<string, SubagentCapsule[]> = EMPTY.byParent;

export const NO_CAPSULES: SubagentCapsule[] = [];

function capsuleKey(parentSessionId: string, name: string): string {
  return `${parentSessionId}::${name}`;
}

/** Parse ADR-135 in-process intent_send tool result text. */
export function parseInProcessSubagentResult(
  content: string,
): { name: string; sessionId: string; conversationId?: string; reply: string } | null {
  // Current (ADR-135 D8): reply body first, envelope footer after `---`.
  const footer = content.match(
    /\n---\nSubagent '([^']+)' \(delivery: in-process, session_id: ([^,)\s]+)(?:, conversation_id: ([^,)\s]+))?\)[^\n]*\s*$/,
  );
  if (footer && footer.index !== undefined) {
    return {
      name: footer[1],
      sessionId: footer[2],
      conversationId: footer[3] || undefined,
      reply: content.slice(0, footer.index).replace(/\s+$/, ""),
    };
  }
  // Legacy: envelope header then body (pre-Done-channel format).
  const m = content.match(
    /^Subagent '([^']+)' replied \(delivery: in-process, session_id: ([^,)\s]+)(?:, conversation_id: ([^,)\s]+))?\)[^\n]*\n([\s\S]*)$/,
  );
  if (!m) return null;
  return {
    name: m[1],
    sessionId: m[2],
    conversationId: m[3] || undefined,
    reply: m[4] ?? "",
  };
}

/** `intent_send` call JSON → specialist name when `target` is `subagent:<name>`. */
export function parseSubagentTargetFromCall(content: string): string | null {
  try {
    const params = JSON.parse(content || "{}") as { target?: unknown };
    const target = typeof params.target === "string" ? params.target.trim() : "";
    if (!target.startsWith("subagent:")) return null;
    const name = target.slice("subagent:".length).trim();
    return name || null;
  } catch {
    return null;
  }
}

export function subagentStatusLabel(status: SubagentLiveStatus): string {
  switch (status) {
    case "running":
      return "running";
    case "waiting_approval":
      return "waiting approval";
    case "idle":
      return "idle";
    case "failed":
      return "failed";
  }
}

async function notifyCapsule(
  agentId: string,
  name: string,
  action: "open" | "close",
): Promise<void> {
  try {
    await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/subagents/${encodeURIComponent(name)}/capsule/${action}`,
      { method: "POST" },
    );
  } catch {
    // Best-effort pin for D13; UI still works if Runtime is mid-reclaim.
  }
}

/**
 * ADR-135 §9.10 R2 #7 — the second hop: the bot's own (execute) session, read
 * only. The chat surface's delegation bubble opens the execute session this
 * way, so both hops of the reference entry are read-only.
 */
export async function fetchAgentSessionMessages(
  agentId: string,
  sessionId: string,
): Promise<{ messages: unknown[]; readonly: boolean; total?: number } | null> {
  try {
    const res = await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/sessions/${encodeURIComponent(sessionId)}/messages?from_tail=true&limit=100`,
    );
    if (!res.ok) return null;
    const body = await res.json();
    return {
      messages: Array.isArray(body.messages) ? body.messages : [],
      readonly: true,
      total: typeof body.total === "number" ? body.total : undefined,
    };
  } catch {
    return null;
  }
}

export async function fetchSubagentMessages(
  agentId: string,
  name: string,
  sessionId: string,
): Promise<{ messages: unknown[]; readonly: boolean; total?: number } | null> {
  try {
    const res = await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/subagents/${encodeURIComponent(name)}/sessions/${encodeURIComponent(sessionId)}/messages?from_tail=true&limit=100`,
    );
    if (!res.ok) return null;
    const body = await res.json();
    return {
      messages: Array.isArray(body.messages) ? body.messages : [],
      readonly: true,
      total: typeof body.total === "number" ? body.total : undefined,
    };
  } catch {
    return null;
  }
}

export const useSubagentCapsuleStore = create<SubagentCapsuleStore>((set, get) => ({
  agents: {},

  openCapsule: (agentId, capsule) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const list = agent.byParent[capsule.parentSessionId] ?? [];
    // D13: Runtime capsule_refs increments on each POST /capsule/open — only
    // pin once per named capsule; re-open / replace must not leak refs.
    const alreadyPinned = list.some((c) => c.name === capsule.name);
    const without = list.filter((c) => c.name !== capsule.name);
    const nextList = [...without, capsule];
    const key = capsuleKey(capsule.parentSessionId, capsule.name);
    set({
      agents: {
        ...get().agents,
        [agentId]: {
          byParent: {
            ...agent.byParent,
            [capsule.parentSessionId]: nextList,
          },
          activeKey: key,
          agentSessionId: agent.agentSessionId,
        },
      },
    });
    if (!alreadyPinned) {
      void notifyCapsule(agentId, capsule.name, "open");
    }
  },

  closeCapsule: (agentId, parentSessionId, name) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const list = (agent.byParent[parentSessionId] ?? []).filter((c) => c.name !== name);
    const key = capsuleKey(parentSessionId, name);
    const activeKey = agent.activeKey === key ? null : agent.activeKey;
    set({
      agents: {
        ...get().agents,
        [agentId]: {
          byParent: {
            ...agent.byParent,
            [parentSessionId]: list,
          },
          activeKey,
          agentSessionId: agent.agentSessionId,
        },
      },
    });
    void notifyCapsule(agentId, name, "close");
  },

  setActive: (agentId, key) => {
    const agent = get().agents[agentId] ?? EMPTY;
    set({
      agents: {
        ...get().agents,
        [agentId]: { ...agent, activeKey: key },
      },
    });
  },

  openAgentSession: (agentId, sessionId) => {
    const agent = get().agents[agentId] ?? EMPTY;
    set({
      agents: {
        ...get().agents,
        [agentId]: { ...agent, agentSessionId: sessionId },
      },
    });
  },

  closeAgentSession: (agentId) => {
    const agent = get().agents[agentId] ?? EMPTY;
    if (agent.agentSessionId === null) return;
    set({
      agents: {
        ...get().agents,
        [agentId]: { ...agent, agentSessionId: null },
      },
    });
  },

  clearParent: (agentId, parentSessionId) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const { [parentSessionId]: _removed, ...rest } = agent.byParent;
    const activeKey =
      agent.activeKey?.startsWith(`${parentSessionId}::`) ? null : agent.activeKey;
    set({
      agents: {
        ...get().agents,
        [agentId]: { byParent: rest, activeKey, agentSessionId: agent.agentSessionId },
      },
    });
  },

  patchCapsule: (agentId, parentSessionId, name, patch) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const list = agent.byParent[parentSessionId] ?? [];
    let changed = false;
    const nextList = list.map((c) => {
      if (c.name !== name) return c;
      const next = { ...c, ...patch };
      if (
        next.liveStatus === c.liveStatus &&
        next.summary === c.summary
      ) {
        return c;
      }
      changed = true;
      return next;
    });
    if (!changed) return;
    set({
      agents: {
        ...get().agents,
        [agentId]: {
          ...agent,
          byParent: {
            ...agent.byParent,
            [parentSessionId]: nextList,
          },
        },
      },
    });
  },
}));

export function selectCapsulesForParent(
  agentId: string,
  parentSessionId: string | null | undefined,
): SubagentCapsule[] {
  if (!parentSessionId) return [];
  return useSubagentCapsuleStore.getState().agents[agentId]?.byParent[parentSessionId] ?? [];
}
