/**
 * ADR-135 P3: secondary capsules for in-package subagent sessions.
 *
 * Bound to the current parent *execution* session — never enters
 * `openSessionIds` / Session tab strip (D12 U5/U6). Closing a capsule is
 * a view-only action (D13 R5); Runtime is notified so reclaim pins clear.
 */

import { create } from "zustand";
import { getGatewayUrl } from "../lib/config";
import type { ContextUsageInfo, SessionStatus } from "../lib/types";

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
  /**
   * True once this capsule actually took a Runtime reclaim pin
   * (POST …/capsule/open). Only a pinned capsule releases one on close, so a
   * history-hydrated capsule (no pin taken) never decrements someone else's
   * refcount.
   */
  pinned?: boolean;
};

/**
 * One user dismissal. Keyed by name AND child session id: specialist names
 * repeat inside one parent session, so a dismissal of `explorer@child-1` must
 * not hide a genuinely new `explorer@child-2`.
 */
export type DismissedCapsule = {
  name: string;
  childSessionId: string;
};

/** Wire shape of `GET …/subagents/{name}/sessions/{sid}/status`. */
export type SubagentSessionStatusResponse = {
  name: string;
  session_id: string;
  session_status?: SessionStatus | null;
  context_usage?: ContextUsageInfo | null;
  model?: string | null;
  provider?: string | null;
  temperature?: number | null;
  readonly?: boolean;
};

type AgentCapsuleState = {
  /** Capsules opened under each parent exec session id. */
  byParent: Record<string, SubagentCapsule[]>;
  /** Active capsule key `${parentSessionId}::${name}`, or null = parent view. */
  activeKey: string | null;
  /**
   * Capsules the user closed under a parent, keyed by name AND child session
   * id — transcript hydration must not immediately re-pin the same child, but
   * a later child with the same specialist name is not dismissed. Cleared when
   * the capsule is opened again.
   */
  dismissedByParent: Record<string, DismissedCapsule[]>;
};

export type OpenCapsuleOptions = {
  /** When false, pin to the bar without switching the active view (default true). */
  activate?: boolean;
  /**
   * When false, do NOT take a Runtime reclaim pin (POST …/capsule/open).
   * History hydration rebuilds every child from the transcript; pinning those
   * would leak `capsule_refs` for children nobody is watching (ADR-135 D13).
   * Default true — the live / in-flight path is the one that needs the pin.
   */
  notify?: boolean;
};

type SubagentCapsuleStore = {
  agents: Record<string, AgentCapsuleState>;
  openCapsule: (
    agentId: string,
    capsule: SubagentCapsule,
    opts?: OpenCapsuleOptions,
  ) => void;
  closeCapsule: (
    agentId: string,
    parentSessionId: string,
    name: string,
    childSessionId?: string,
  ) => void;
  setActive: (agentId: string, key: string | null) => void;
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
  dismissedByParent: {},
};
/** Stable empties — a fresh `?? []` per call would break memo/effect deps. */
const EMPTY_CAPSULE_LIST: SubagentCapsule[] = [];
const EMPTY_DISMISSED_LIST: DismissedCapsule[] = [];

function capsuleKey(parentSessionId: string, name: string): string {
  return `${parentSessionId}::${name}`;
}

/**
 * Split the capsule active key `${parentSessionId}::${name}` — the ONE parser
 * for that string (store selectors, RightPanel, readonly view).
 *
 * `lastIndexOf`, not `indexOf`: a parent session id may itself contain `::`,
 * a specialist name never does. Returns null for a malformed key.
 */
export function parseCapsuleKey(
  key: string | null | undefined,
): { parentSessionId: string; name: string } | null {
  if (!key) return null;
  const sep = key.lastIndexOf("::");
  if (sep <= 0) return null;
  const parentSessionId = key.slice(0, sep);
  const name = key.slice(sep + 2);
  if (!parentSessionId || !name) return null;
  return { parentSessionId, name };
}

export type ParsedInProcessSubagent = {
  name: string;
  sessionId: string;
  conversationId?: string;
  reply: string;
  failed?: boolean;
};

/** Parse ADR-135 in-process intent_send tool result / error text. */
export function parseInProcessSubagentResult(
  content: string,
): ParsedInProcessSubagent | null {
  // Line-1 envelope (survives ADR-035 5-line truncation) + optional body.
  const header = content.match(
    /^Subagent '([^']+)' \(delivery: in-process, session_id: ([^,)\s]+)(?:, conversation_id: ([^,)\s]+))?\)\s*(?:\n+([\s\S]*))?$/,
  );
  if (header) {
    let reply = (header[4] ?? "").replace(/\s+$/, "");
    // Strip trailing --- footer if present.
    const foot = reply.search(/\n---\nSubagent '/);
    if (foot >= 0) reply = reply.slice(0, foot).replace(/\s+$/, "");
    return {
      name: header[1],
      sessionId: header[2],
      conversationId: header[3] || undefined,
      reply,
    };
  }
  // Footer-only (pre-truncation-fix): body then `---\nSubagent …`.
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
  // Legacy: `replied` envelope header then body.
  const m = content.match(
    /^Subagent '([^']+)' replied \(delivery: in-process, session_id: ([^,)\s]+)(?:, conversation_id: ([^,)\s]+))?\)[^\n]*\n([\s\S]*)$/,
  );
  if (m) {
    return {
      name: m[1],
      sessionId: m[2],
      conversationId: m[3] || undefined,
      reply: m[4] ?? "",
    };
  }
  // Failed tool result: `subagent 'x' failed (session_id: …, conversation_id: …): reason`
  const fail = content.match(
    /^subagent '([^']+)' failed \(session_id: ([^,)\s]+)(?:, conversation_id: ([^,)\s]+))?\):\s*([\s\S]*)$/i,
  );
  if (fail) {
    return {
      name: fail[1],
      sessionId: fail[2],
      conversationId: fail[3] || undefined,
      reply: (fail[4] ?? "").trim(),
      failed: true,
    };
  }
  return null;
}

/** Prefer content parse; fall back to ADR-135 tool_result metadata stamps. */
export function resolveInProcessSubagentRef(
  content: string | undefined,
  meta?: Record<string, unknown> | null,
): ParsedInProcessSubagent | null {
  if (content) {
    const parsed = parseInProcessSubagentResult(content);
    if (parsed) return parsed;
  }
  const name =
    typeof meta?.subagent_name === "string" ? meta.subagent_name.trim() : "";
  const sessionId =
    typeof meta?.subagent_session_id === "string"
      ? meta.subagent_session_id.trim()
      : "";
  if (!name || !sessionId) return null;
  const conversationId =
    typeof meta?.subagent_conversation_id === "string"
      ? meta.subagent_conversation_id.trim()
      : undefined;
  return {
    name,
    sessionId,
    conversationId: conversationId || undefined,
    reply: "",
    failed: meta?.failed === true,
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

/**
 * ADR-135 D13: a child that is still executing. Its Runtime reclaim pin must
 * survive view-only actions (clearing the bar for another parent session,
 * closing nothing by hand), otherwise `capsule_refs` drops to 0 and Runtime is
 * free to reap a running specialist.
 */
export function isLiveSubagentStatus(
  status: SubagentLiveStatus | undefined,
): boolean {
  return status === "running" || status === "waiting_approval";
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

/** Wire row from `GET …/subagents/in-flight?parent_session_id=`. */
export type InFlightSubagent = {
  name: string;
  session_id: string;
  parent_session_id?: string;
  live_status?: SubagentLiveStatus;
};

/**
 * Result of one in-flight read: the rows plus whether the request itself
 * succeeded — a non-200 / throw is terminal for the caller's poll loop
 * (Runtime gone / route missing), not an empty answer.
 */
export type InFlightSubagentsResponse = {
  ok: boolean;
  rows: InFlightSubagent[];
};

/**
 * ADR-135 D12: child sessions already delivered for a parent turn, before the
 * sync `intent_send` tool result returns. Used to pin capsules mid-flight.
 */
export async function fetchInFlightSubagents(
  agentId: string,
  parentSessionId: string,
): Promise<InFlightSubagentsResponse> {
  try {
    const q = new URLSearchParams({ parent_session_id: parentSessionId });
    const res = await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/subagents/in-flight?${q}`,
    );
    if (!res.ok) return { ok: false, rows: [] };
    const body = await res.json();
    const list = Array.isArray(body?.in_flight) ? body.in_flight : [];
    const rows = list
      .map((row: Record<string, unknown>) => {
        const name = typeof row.name === "string" ? row.name.trim() : "";
        const sessionId =
          typeof row.session_id === "string" ? row.session_id.trim() : "";
        if (!name || !sessionId) return null;
        return {
          name,
          session_id: sessionId,
          parent_session_id:
            typeof row.parent_session_id === "string"
              ? row.parent_session_id
              : parentSessionId,
          live_status:
            row.live_status === "running" ||
            row.live_status === "waiting_approval" ||
            row.live_status === "idle" ||
            row.live_status === "failed"
              ? row.live_status
              : "running",
        } satisfies InFlightSubagent;
      })
      .filter((x: InFlightSubagent | null): x is InFlightSubagent => x != null);
    return { ok: true, rows };
  } catch {
    return { ok: false, rows: [] };
  }
}

/** Cap for the 1 Hz in-flight poll. A dangling `intent_send` tool_call (a
 *  stopped / crashed / reloaded turn never writes its tool_result) would
 *  otherwise poll Runtime for the life of the session view. */
export const IN_FLIGHT_POLL_MAX_ATTEMPTS = 15;

/**
 * Whether the in-flight poll must stop after this attempt.
 *
 * - a failed request (non-200 / throw) is terminal — the route is gone;
 * - the attempt cap is the backstop for a dangling tool_call;
 * - an empty answer while the parent is not executing the tool means there is
 *   no in-flight child to find any more (turn ended or crashed).
 */
export function shouldStopInFlightPoll(input: {
  attempts: number;
  ok: boolean;
  rowCount: number;
  phase: string;
}): boolean {
  if (!input.ok) return true;
  if (input.attempts >= IN_FLIGHT_POLL_MAX_ATTEMPTS) return true;
  if (
    input.rowCount === 0 &&
    input.phase !== "running" &&
    input.phase !== "tool_executing"
  ) {
    return true;
  }
  return false;
}

export async function fetchSubagentMessages(
  agentId: string,
  name: string,
  sessionId: string,
): Promise<{ messages: unknown[]; readonly: boolean } | null> {
  try {
    // Oldest-first + stub collapse: a long specialist turn has hundreds of
    // raw tool rows; from_tail alone clipped the opening intent/user row so
    // the capsule view started mid-explore. Stub projection keeps the whole
    // turn (intent + explore chip + final reply) in one page.
    const q = new URLSearchParams({
      from_tail: "false",
      limit: "100",
      groups: "stub",
    });
    const res = await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/subagents/${encodeURIComponent(name)}/sessions/${encodeURIComponent(sessionId)}/messages?${q}`,
    );
    if (!res.ok) return null;
    const body = await res.json();
    return {
      messages: Array.isArray(body.messages) ? body.messages : [],
      readonly: true,
    };
  } catch {
    return null;
  }
}

/** ADR-135: child session status for Bot Setup Status when a capsule is active. */
export async function fetchSubagentSessionStatus(
  agentId: string,
  name: string,
  sessionId: string,
): Promise<SubagentSessionStatusResponse | null> {
  try {
    const res = await fetch(
      `${getGatewayUrl()}/api/agents/${agentId}/subagents/${encodeURIComponent(name)}/sessions/${encodeURIComponent(sessionId)}/status`,
    );
    if (!res.ok) return null;
    return (await res.json()) as SubagentSessionStatusResponse;
  } catch {
    return null;
  }
}

/** Resolve the active capsule for an agent, if any. */
export function selectActiveCapsule(
  agentId: string | null | undefined,
): SubagentCapsule | null {
  if (!agentId) return null;
  const agent = useSubagentCapsuleStore.getState().agents[agentId];
  const parsed = parseCapsuleKey(agent?.activeKey);
  if (!agent || !parsed) return null;
  return (
    (agent.byParent[parsed.parentSessionId] ?? EMPTY_CAPSULE_LIST).find(
      (c) => c.name === parsed.name,
    ) ?? null
  );
}

export const useSubagentCapsuleStore = create<SubagentCapsuleStore>((set, get) => ({
  agents: {},

  openCapsule: (agentId, capsule, opts) => {
    const activate = opts?.activate !== false;
    const shouldNotify = opts?.notify !== false;
    const agent = get().agents[agentId] ?? EMPTY;
    const list = agent.byParent[capsule.parentSessionId] ?? EMPTY_CAPSULE_LIST;
    const key = capsuleKey(capsule.parentSessionId, capsule.name);
    const existing = list.find((c) => c.name === capsule.name);
    const prevDismissed =
      agent.dismissedByParent[capsule.parentSessionId] ?? EMPTY_DISMISSED_LIST;
    // Any dismissal recorded for this NAME is cleared by this call: the exact
    // child (the user changed their mind) or a stale record belonging to an
    // earlier child with the same specialist name. Same array when there is
    // nothing to drop, so subscribers keep their identity.
    const dismissed = prevDismissed.some((d) => d.name === capsule.name)
      ? prevDismissed.filter((d) => d.name !== capsule.name)
      : prevDismissed;
    const wasDismissed = dismissed !== prevDismissed;
    // D13: Runtime capsule_refs increment on each POST /capsule/open — pin
    // once per named capsule (name-keyed on the Runtime side), so a re-open or
    // a replace must not leak refs; a capsule hydrated from history never took
    // one and still needs it when the live path arrives.
    const pinned = existing?.pinned === true;
    const willPin = shouldNotify && !pinned;
    const nextCapsule: SubagentCapsule = pinned || willPin
      ? { ...capsule, pinned: true }
      : capsule;

    // Idempotent: same pin + same fields + no activate/dismiss change → no-op.
    if (
      existing &&
      existing.childSessionId === nextCapsule.childSessionId &&
      existing.summary === nextCapsule.summary &&
      existing.liveStatus === nextCapsule.liveStatus &&
      existing.pinned === nextCapsule.pinned &&
      !wasDismissed &&
      (!activate || agent.activeKey === key)
    ) {
      return;
    }

    const without = list.filter((c) => c.name !== capsule.name);
    const nextList = [...without, nextCapsule];
    set({
      agents: {
        ...get().agents,
        [agentId]: {
          byParent: {
            ...agent.byParent,
            [capsule.parentSessionId]: nextList,
          },
          // Only rebuild the dismissal map when this write actually cleared
          // something (identity-preserving store update).
          dismissedByParent: wasDismissed
            ? { ...agent.dismissedByParent, [capsule.parentSessionId]: dismissed }
            : agent.dismissedByParent,
          activeKey: activate ? key : agent.activeKey,
        },
      },
    });
    if (willPin) {
      void notifyCapsule(agentId, capsule.name, "open");
    }
  },

  closeCapsule: (agentId, parentSessionId, name, childSessionId) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const current = agent.byParent[parentSessionId] ?? EMPTY_CAPSULE_LIST;
    const closing = current.find((c) => c.name === name);
    const child = childSessionId ?? closing?.childSessionId ?? "";
    const list = current.filter((c) => c.name !== name);
    const key = capsuleKey(parentSessionId, name);
    const activeKey = agent.activeKey === key ? null : agent.activeKey;
    const prevDismissed =
      agent.dismissedByParent[parentSessionId] ?? EMPTY_DISMISSED_LIST;
    // One dismissal per name: a stale record from an earlier child is
    // replaced, never stacked behind.
    const dismissed = [
      ...prevDismissed.filter((d) => d.name !== name),
      { name, childSessionId: child },
    ];
    set({
      agents: {
        ...get().agents,
        [agentId]: {
          byParent: {
            ...agent.byParent,
            [parentSessionId]: list,
          },
          dismissedByParent: {
            ...agent.dismissedByParent,
            [parentSessionId]: dismissed,
          },
          activeKey,
        },
      },
    });
    // Only a capsule that actually took a pin releases one.
    if (closing?.pinned) {
      void notifyCapsule(agentId, name, "close");
    }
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

  clearParent: (agentId, parentSessionId) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const dropped = agent.byParent[parentSessionId] ?? EMPTY_CAPSULE_LIST;
    // Clearing the bar is a VIEW action (ADR-135 D13 R5), so it may only
    // release pins for children nobody is waiting on any more. A capsule whose
    // last known status is live (`running` / `waiting_approval`) is still
    // executing on the Runtime: dropping its pin just because the user glanced
    // at another session tab would zero `capsule_refs` and let Runtime reclaim a
    // running child. Those are carried over with the pin intact — the bar
    // re-hydrates them on return and the in-flight poll re-arms its budget.
    const live = dropped.filter((c) => isLiveSubagentStatus(c.liveStatus));
    const idle = dropped.filter((c) => !isLiveSubagentStatus(c.liveStatus));
    // Release the pins of the idle capsules: they are gone from the bar, so
    // nobody can close them by hand (ADR-135 D13 reclaim).
    for (const c of idle) {
      if (c.pinned) void notifyCapsule(agentId, c.name, "close");
    }
    const parsed = parseCapsuleKey(agent.activeKey);
    const clearsActive = parsed?.parentSessionId === parentSessionId;
    const keepsParent = live.length > 0;
    // Identity-preserving: a parent with nothing to release (or one whose
    // capsules are all still live) keeps its map entries untouched.
    const byParentChanged = keepsParent
      ? live.length !== dropped.length
      : parentSessionId in agent.byParent;
    const dismissedChanged =
      !keepsParent && parentSessionId in agent.dismissedByParent;
    if (
      !byParentChanged &&
      !dismissedChanged &&
      !(clearsActive && agent.activeKey !== null)
    ) {
      return;
    }
    let byParent = agent.byParent;
    if (byParentChanged) {
      const { [parentSessionId]: _removed, ...rest } = agent.byParent;
      byParent = keepsParent ? { ...rest, [parentSessionId]: live } : rest;
    }
    let dismissedByParent = agent.dismissedByParent;
    if (dismissedChanged) {
      const { [parentSessionId]: _d, ...dismissedRest } = agent.dismissedByParent;
      dismissedByParent = dismissedRest;
    }
    set({
      agents: {
        ...get().agents,
        [agentId]: {
          byParent,
          dismissedByParent,
          activeKey: clearsActive ? null : agent.activeKey,
        },
      },
    });
  },

  patchCapsule: (agentId, parentSessionId, name, patch) => {
    const agent = get().agents[agentId] ?? EMPTY;
    const list = agent.byParent[parentSessionId] ?? EMPTY_CAPSULE_LIST;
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
  if (!parentSessionId) return EMPTY_CAPSULE_LIST;
  return (
    useSubagentCapsuleStore.getState().agents[agentId]?.byParent[parentSessionId] ??
    EMPTY_CAPSULE_LIST
  );
}

/**
 * Whether the user closed THIS child (name + child session id) under the
 * parent — hydration and the in-flight poll must skip it. A record for a
 * different child session under the same specialist name is stale and does
 * NOT suppress the new child; an unknown child id cannot be attributed and is
 * never suppressed.
 */
export function isCapsuleDismissed(
  agentId: string,
  parentSessionId: string,
  name: string,
  childSessionId?: string | null,
): boolean {
  if (!childSessionId) return false;
  const dismissed =
    useSubagentCapsuleStore.getState().agents[agentId]?.dismissedByParent[
      parentSessionId
    ] ?? EMPTY_DISMISSED_LIST;
  return dismissed.some(
    (d) => d.name === name && d.childSessionId === childSessionId,
  );
}

type TranscriptMessage = {
  id?: string;
  type?: string;
  toolName?: string;
  toolCallId?: string;
  content?: string;
  toolStatus?: string;
  toolData?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  exploreStub?: {
    tools?: string[];
    facts?: Record<string, unknown>[];
    start?: number;
    end?: number;
  };
};

/** Capsule stubs carried on an explore_stub's forwarded facts (ADR-135). */
export function capsulesFromStubFacts(
  parentSessionId: string,
  facts: Record<string, unknown>[] | undefined,
): SubagentCapsule[] {
  if (!facts?.length) return [];
  const byName = new Map<string, SubagentCapsule>();
  for (const fact of facts) {
    const name =
      typeof fact.subagent_name === "string" ? fact.subagent_name.trim() : "";
    const sessionId =
      typeof fact.subagent_session_id === "string"
        ? fact.subagent_session_id.trim()
        : "";
    if (!name || !sessionId) continue;
    if (fact.delivery !== undefined && fact.delivery !== "in-process") continue;
    byName.set(name, {
      name,
      childSessionId: sessionId,
      summary: "",
      parentSessionId,
      liveStatus: fact.failed === true ? "failed" : "idle",
    });
  }
  return [...byName.values()];
}

/**
 * ADR-135 parent-scoped index: walk the parent transcript for resolved
 * `intent_send(subagent:…)` turns and build capsule stubs (latest wins per name).
 *
 * Covers live/raw `tool_call`+`tool_result` pairs AND history `explore_stub`
 * facts (groups=stub pages do not expand tool rows into `messages[]`).
 */
export function discoverCapsulesFromMessages(
  parentSessionId: string,
  messages: TranscriptMessage[],
): SubagentCapsule[] {
  const resultsByCallId = new Map<
    string,
    { content?: string; toolStatus?: string; meta?: Record<string, unknown> }
  >();
  for (const m of messages) {
    if (m.type === "tool_result" && m.toolCallId) {
      resultsByCallId.set(m.toolCallId, {
        content: m.content,
        toolStatus: m.toolStatus,
        meta: m.toolData ?? m.metadata,
      });
    }
  }

  const byName = new Map<string, SubagentCapsule>();
  for (const m of messages) {
    if (m.type === "explore_stub" && m.exploreStub?.facts) {
      for (const c of capsulesFromStubFacts(parentSessionId, m.exploreStub.facts)) {
        byName.set(c.name, c);
      }
      continue;
    }
    if (m.type !== "tool_call" || m.toolName !== "intent_send") continue;
    const fromCall = parseSubagentTargetFromCall(m.content ?? "");
    if (!fromCall) continue;
    const result = m.toolCallId ? resultsByCallId.get(m.toolCallId) : undefined;
    if (!result) continue;
    const parsed = resolveInProcessSubagentRef(result.content, result.meta);
    if (!parsed?.sessionId) continue;
    const failed = result.toolStatus === "error" || !!parsed.failed;
    byName.set(parsed.name, {
      name: parsed.name,
      childSessionId: parsed.sessionId,
      summary: parsed.reply.trim(),
      parentSessionId,
      liveStatus: failed ? "failed" : "idle",
    });
  }
  return [...byName.values()];
}

/** Stubs that mention intent_send but lack subagent facts (pre-FACT_KEYS history). */
export function stubsNeedingSubagentDetail(
  messages: TranscriptMessage[],
): {
  id: string;
  stub: {
    start: number;
    end: number;
    rawCount: number;
    steps: number;
    tools: string[];
    toolsTruncated: boolean;
    facts?: Record<string, unknown>[];
  };
}[] {
  const out: {
    id: string;
    stub: {
      start: number;
      end: number;
      rawCount: number;
      steps: number;
      tools: string[];
      toolsTruncated: boolean;
      facts?: Record<string, unknown>[];
    };
  }[] = [];
  for (const m of messages) {
    if (m.type !== "explore_stub" || !m.exploreStub) continue;
    const tools = m.exploreStub.tools ?? [];
    if (!tools.includes("intent_send")) continue;
    const hasSubagentFact = (m.exploreStub.facts ?? []).some(
      (f) =>
        typeof f.subagent_name === "string" &&
        typeof f.subagent_session_id === "string",
    );
    if (hasSubagentFact) continue;
    const start = m.exploreStub.start ?? 0;
    const end = m.exploreStub.end ?? 0;
    if (end <= start || !m.id) continue;
    out.push({
      id: m.id,
      stub: {
        start,
        end,
        rawCount: end - start,
        steps: 0,
        tools,
        toolsTruncated: false,
        facts: m.exploreStub.facts,
      },
    });
  }
  return out;
}
