/**
 * ADR-135 P3: secondary capsules for in-package subagent sessions.
 *
 * Bound to the current parent *execution* session — never enters
 * `openSessionIds` / Session tab strip (D12 U5/U6). Closing a capsule is
 * a view-only action (D13 R5); Runtime is notified so reclaim pins clear.
 */

import { create } from "zustand";
import { getGatewayUrl } from "../lib/config";

/** ADR-135 D12 U1 / U8 — session_state vocabulary on the light bubble / capsule.
 *  `interrupted` is a human stop (not a fault); keep it distinct from `failed`. */
export type SubagentLiveStatus =
  | "running"
  | "waiting_approval"
  | "idle"
  | "failed"
  | "interrupted";

export type SubagentCapsule = {
  name: string;
  childSessionId: string;
  /** Latest assistant summary at open time (from the sync tool result). */
  summary: string;
  parentSessionId: string;
  /** Last known live status (U1/U8); optional for older open capsules. */
  liveStatus?: SubagentLiveStatus;
};

/** One execute-session capsule on the chat surface (ADR-135 §9.10 R2 #7). */
export type AgentExecCapsule = {
  sessionId: string;
  /** Capsule label — latest reply snippet, else a short session id. */
  label?: string;
  liveStatus?: SubagentLiveStatus;
};

type AgentCapsuleState = {
  /** Capsules opened under each parent exec session id. */
  byParent: Record<string, SubagentCapsule[]>;
  /** Active capsule key `${parentSessionId}::${name}`, or null = parent view. */
  activeKey: string | null;
  /**
   * Chat-surface opened execute sessions. One capsule per session; the
   * foreground one is `activeAgentSessionId` (null = chat transcript).
   */
  agentSessions: AgentExecCapsule[];
  /** Foreground execute session on the chat surface; null = chat list. */
  activeAgentSessionId: string | null;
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
  /**
   * Open / focus a read-only execute-session capsule on the chat surface.
   * Re-opening an already-listed session just brings it to the foreground.
   */
  openAgentSession: (
    agentId: string,
    sessionId: string,
    opts?: { label?: string },
  ) => void;
  /**
   * Remove one execute-session capsule (or all, when `sessionId` omitted).
   * Clearing the foreground capsule returns the chat transcript.
   */
  closeAgentSession: (agentId: string, sessionId?: string) => void;
  /**
   * Foreground an execute-session capsule, or `null` to show the chat list.
   * Clicking the already-active capsule passes `null` (toggle off).
   */
  setActiveAgentSession: (agentId: string, sessionId: string | null) => void;
  clearParent: (agentId: string, parentSessionId: string) => void;
  /** ADR-135 U8: update live status / attention on an open capsule. */
  patchCapsule: (
    agentId: string,
    parentSessionId: string,
    name: string,
    patch: Partial<Pick<SubagentCapsule, "liveStatus" | "summary">>,
  ) => void;
};

const EMPTY: AgentCapsuleState = {
  byParent: {},
  activeKey: null,
  agentSessions: [],
  activeAgentSessionId: null,
};

/** Stable empty for selectors — never return a fresh `[]` from a store read. */
export const NO_AGENT_SESSIONS: AgentExecCapsule[] = EMPTY.agentSessions;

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

/**
 * One execute-session foreground at a time: the chat surface draws one child
 * transcript, and a group chat's members each hold their own bucket — so
 * foregrounding one bucket's session steps every other bucket's back.
 */
function soleAgentSessionForeground(
  agents: Record<string, AgentCapsuleState>,
  keepId: string,
): Record<string, AgentCapsuleState> {
  let changed = false;
  const out: Record<string, AgentCapsuleState> = {};
  for (const [id, a] of Object.entries(agents)) {
    if (id === keepId || a.activeAgentSessionId == null) {
      out[id] = a;
      continue;
    }
    out[id] = { ...a, activeAgentSessionId: null };
    changed = true;
  }
  return changed ? out : agents;
}

/**
 * Parse chat→execute `intent_send` tool result
 * (`{ delivery: "in-process/async", session_id, round_id }`).
 * Returns null for subagent footers / gateway errors / incomplete receipts.
 */
export function parseChatExecuteIntentResult(
  content: string,
): { sessionId: string; roundId?: string; delivery?: string } | null {
  const raw = content.trim();
  if (!raw.startsWith("{")) return null;
  try {
    const parsed = JSON.parse(raw) as {
      delivery?: unknown;
      session_id?: unknown;
      round_id?: unknown;
    };
    const sessionId =
      typeof parsed.session_id === "string" ? parsed.session_id.trim() : "";
    if (!sessionId) return null;
    const delivery =
      typeof parsed.delivery === "string" ? parsed.delivery.trim() : undefined;
    // Chat→execute receipt is async; reject shapes that belong elsewhere.
    if (delivery && delivery !== "in-process/async") return null;
    const roundId =
      typeof parsed.round_id === "string" ? parsed.round_id.trim() : undefined;
    return { sessionId, roundId: roundId || undefined, delivery };
  } catch {
    return null;
  }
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

/**
 * `intent_send` call JSON → specialist name.
 * Accepts bare addressing names and legacy `subagent:<name>`; instance UUIDs
 * and the chat-injected `execute` destination are not specialists.
 */
export function parseSubagentTargetFromCall(content: string): string | null {
  try {
    const params = JSON.parse(content || "{}") as { target?: unknown };
    const target = typeof params.target === "string" ? params.target.trim() : "";
    if (!target || target === "execute") return null;
    if (target.startsWith("subagent:")) {
      const name = target.slice("subagent:".length).trim();
      return name || null;
    }
    // Instance UUID → Gateway destination, not a specialist.
    if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(target)) {
      return null;
    }
    // ADR-135 addressing: a-z0-9_-, length 1..=32.
    if (/^[a-z0-9][a-z0-9_-]{0,31}$/i.test(target)) return target;
    return null;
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
    case "interrupted":
      return "interrupted";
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

/** One page of a read-only child / execute transcript. */
export type SessionMessagesPage = {
  messages: unknown[];
  readonly: boolean;
  /** Echoed wire offset (0 = oldest). */
  offset: number;
  /** Total raw entries in the session. */
  total: number;
};

export type SessionMessagesOpts = {
  /** Forward offset from the oldest end. Ignored when `fromTail` is true. */
  offset?: number;
  limit?: number;
  /** Anchor the window to the newest `limit` entries (initial open). */
  fromTail?: boolean;
};

const DEFAULT_PAGE = 100;

function messagesQuery(opts?: SessionMessagesOpts, tailKey: "tail" | "from_tail" = "from_tail"): string {
  const limit = opts?.limit ?? DEFAULT_PAGE;
  const params = new URLSearchParams();
  params.set("limit", String(limit));
  // Initial open: from the tail so the caller need not know `total` yet.
  // Older pages: explicit forward offset (ADR-050).
  if (opts?.fromTail !== false && opts?.offset === undefined) {
    params.set(tailKey, "true");
  } else {
    params.set("offset", String(opts?.offset ?? 0));
    params.set(tailKey, "false");
  }
  return params.toString();
}

function parseMessagesPage(
  body: { messages?: unknown; offset?: unknown; total?: unknown },
  fallbackOffset: number,
): SessionMessagesPage {
  const messages = Array.isArray(body.messages) ? body.messages : [];
  return {
    messages,
    readonly: true,
    offset: typeof body.offset === "number" ? body.offset : fallbackOffset,
    total: typeof body.total === "number" ? body.total : messages.length,
  };
}

/**
 * ADR-135 §9.10 R2 #7 — the second hop: the bot's own (execute) session, read
 * only. The chat surface's delegation bubble opens the execute session this
 * way, so both hops of the reference entry are read-only.
 *
 * Agent `/messages` uses `?tail=` (not `from_tail`).
 */
export async function fetchAgentSessionMessages(
  agentId: string,
  sessionId: string,
  opts?: SessionMessagesOpts,
): Promise<SessionMessagesPage | null> {
  try {
    const res = await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/sessions/${encodeURIComponent(sessionId)}/messages?${messagesQuery(opts, "tail")}`,
    );
    if (!res.ok) return null;
    return parseMessagesPage(await res.json(), opts?.offset ?? 0);
  } catch {
    return null;
  }
}

/** Subagent `/messages` uses `?from_tail=` (child host path). */
export async function fetchSubagentMessages(
  agentId: string,
  name: string,
  sessionId: string,
  opts?: SessionMessagesOpts,
): Promise<SessionMessagesPage | null> {
  try {
    const res = await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/subagents/${encodeURIComponent(name)}/sessions/${encodeURIComponent(sessionId)}/messages?${messagesQuery(opts, "from_tail")}`,
    );
    if (!res.ok) return null;
    return parseMessagesPage(await res.json(), opts?.offset ?? 0);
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
          ...agent,
          byParent: {
            ...agent.byParent,
            [capsule.parentSessionId]: nextList,
          },
          activeKey: key,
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
          ...agent,
          byParent: {
            ...agent.byParent,
            [parentSessionId]: list,
          },
          activeKey,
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

  openAgentSession: (agentId, sessionId, opts) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const label = opts?.label?.trim() || undefined;
    const existing = agent.agentSessions.find((c) => c.sessionId === sessionId);
    const nextSessions = existing
      ? agent.agentSessions.map((c) =>
          c.sessionId === sessionId
            ? { ...c, label: label ?? c.label }
            : c,
        )
      : [...agent.agentSessions, { sessionId, label }];
    set({
      agents: soleAgentSessionForeground(
        {
          ...get().agents,
          [agentId]: {
            ...agent,
            agentSessions: nextSessions,
            activeAgentSessionId: sessionId,
          },
        },
        agentId,
      ),
    });
  },

  closeAgentSession: (agentId, sessionId) => {
    const agent = get().agents[agentId] ?? EMPTY;
    if (sessionId == null) {
      if (agent.agentSessions.length === 0 && agent.activeAgentSessionId == null) {
        return;
      }
      set({
        agents: {
          ...get().agents,
          [agentId]: {
            ...agent,
            agentSessions: [],
            activeAgentSessionId: null,
          },
        },
      });
      return;
    }
    const nextSessions = agent.agentSessions.filter((c) => c.sessionId !== sessionId);
    if (nextSessions.length === agent.agentSessions.length) return;
    const activeAgentSessionId =
      agent.activeAgentSessionId === sessionId
        ? null
        : agent.activeAgentSessionId;
    set({
      agents: {
        ...get().agents,
        [agentId]: { ...agent, agentSessions: nextSessions, activeAgentSessionId },
      },
    });
  },

  setActiveAgentSession: (agentId, sessionId) => {
    const agent = get().agents[agentId] ?? EMPTY;
    if (agent.activeAgentSessionId === sessionId) return;
    if (
      sessionId != null &&
      !agent.agentSessions.some((c) => c.sessionId === sessionId)
    ) {
      return;
    }
    const next = {
      ...get().agents,
      [agentId]: { ...agent, activeAgentSessionId: sessionId },
    };
    set({
      // Clearing the foreground (`null`) leaves the other buckets alone.
      agents:
        sessionId == null
          ? next
          : soleAgentSessionForeground(next, agentId),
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
        [agentId]: { ...agent, byParent: rest, activeKey },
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
