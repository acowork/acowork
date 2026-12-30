/**
 * Chat-host session resolve + cold-load (ADR-135 D22).
 *
 * Execute sessions hydrate via `openSession` → `loadSession` →
 * `fetchSessionState`. Chat hosts never enter the tab strip, so the same
 * `fetchSessionState` is the reuse point once a host UUID is known — do not
 * invent a second usage pipeline.
 */
import { useEffect, useMemo, useState } from "react";
import {
  peekChatHostSessionId,
  rememberChatHostSessionId,
  resolveChatHostSessionId,
} from "../lib/chatHostSession";
import { retryUntil } from "../lib/retryUntil";
import { useAgentStore } from "../stores/agentStore";
import { useChatStore } from "../stores/chatStore";

/**
 * Usage/status snapshot for a chat host.
 *
 * Capsules are **not** loaded here: the host UUID lives under the chat
 * subagent SessionManager, so its transcript is
 * `GET …/subagents/chat/sessions/{sid}/messages` — see
 * `useChatExecuteEvents`. The primary `/sessions/{sid}` path 404s.
 */
function hydrateChatHostSession(agentId: string, hostSid: string): void {
  void useChatStore.getState().fetchSessionState(agentId, hostSid);
}

function mapsEqual(
  a: Record<string, string>,
  b: Record<string, string>,
): boolean {
  const keys = Object.keys(b);
  return (
    keys.length === Object.keys(a).length && keys.every((k) => a[k] === b[k])
  );
}

function seedHostMap(
  agentIds: string[],
  chatSessionId: string,
  citedByAgent: Record<string, string>,
): Record<string, string> {
  const next: Record<string, string> = {};
  for (const id of agentIds) {
    const cited = citedByAgent[id]?.trim();
    if (cited) {
      rememberChatHostSessionId(id, chatSessionId, cited);
      next[id] = cited;
      continue;
    }
    const peeked = peekChatHostSessionId(id, chatSessionId);
    if (peeked) next[id] = peeked;
  }
  return next;
}

/**
 * Resolve chat-host UUIDs for a roster on one Chat log, then cold-load
 * `context_usage` / status through `fetchSessionState`.
 *
 * Subagent hosts ONLY — `chat/resolve` answers 404 for a Chat whose rounds
 * run in an ADR-100 bound primary execution session. Anything that needs the
 * session the next round continues on (usage ring, composer mirror, status)
 * must go through {@link useChatHostSession}, which merges in that fallback
 * and returns both ids.
 *
 * Sync-seeds on roster/group change so overlapping agent ids never keep the
 * previous chat's host while HTTP resolve is in flight.
 */
export function useChatHostSessionMap(
  agentIds: string[],
  chatSessionId: string | undefined,
  citedByAgent: Record<string, string> = {},
  opts?: { pollWhileMissing?: boolean },
): Record<string, string> {
  const pollWhileMissing = opts?.pollWhileMissing ?? false;
  // ADR-085 readiness of the roster, derived here so no caller can forget it.
  // Cold-boot hole it closes: the mount-time resolve fires while the agent is
  // still `starting` (or stopped), its HTTP fails, and without a re-arm the
  // host stays unresolved until the surface remounts.
  const readyKey = useAgentStore((s) =>
    agentIds.every(
      (id) => s.agents?.[id]?.meta?.lifecycle === "sessions_ready",
    ),
  );
  const [map, setMap] = useState<Record<string, string>>(() =>
    chatSessionId ? seedHostMap(agentIds, chatSessionId, citedByAgent) : {},
  );

  const rosterKey = [...agentIds].sort().join(",");
  const citedKey = agentIds
    .map((id) => `${id}:${citedByAgent[id] ?? ""}`)
    .join("|");

  useEffect(() => {
    if (!chatSessionId || agentIds.length === 0) {
      setMap((prev) => (Object.keys(prev).length === 0 ? prev : {}));
      return;
    }

    const next = seedHostMap(agentIds, chatSessionId, citedByAgent);
    setMap((prev) => (mapsEqual(prev, next) ? prev : { ...next }));
    for (const id of agentIds) {
      const host = next[id];
      if (host) hydrateChatHostSession(id, host);
    }

    let cancelled = false;
    const fill = () => {
      void Promise.all(
        agentIds.map(async (id) => {
          if (next[id]) return;
          const sid = await resolveChatHostSessionId(id, chatSessionId);
          if (sid) {
            next[id] = sid;
            hydrateChatHostSession(id, sid);
          }
        }),
      ).then(() => {
        if (!cancelled) {
          setMap((prev) => (mapsEqual(prev, next) ? prev : { ...next }));
        }
      });
    };
    fill();

    if (!pollWhileMissing) {
      return () => {
        cancelled = true;
      };
    }
    const timer = setInterval(fill, 1000);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
    // agentIds / citedByAgent from the render that produced the keys;
    // `readyKey` re-runs the whole pass when the agents become reachable.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rosterKey, chatSessionId, citedKey, pollWhileMissing, readyKey]);

  return map;
}

/**
 * The execution session ADR-100 bound to this Chat, read from the session
 * list's `chat_session_id` meta. The subagent `chat/resolve` endpoint only
 * knows hosts the chat subagent itself opened; a Chat whose rounds run in
 * a primary execution session (the common 1:1 case) answers 404 there, and
 * the binding is visible only on the list row. `fetchSessions` sorts rows
 * newest-created first, so for the usual one-binding chat the first match
 * IS the session the next round continues on.
 *
 * The list is a cold-boot race like every other Gateway read: the mount-time
 * `fetchSessions` can fail (or land before the agent entry exists, which
 * `patchAgent` drops), and the store does not retry — so this re-arms one
 * fetch per ADR-085 `sessions_ready` flip while the list is still empty.
 */
function useBoundHostSessionId(
  agentId: string | undefined,
  chatSessionId: string | undefined,
): string | undefined {
  const sessionsReady = useAgentStore(
    (s) =>
      !!agentId && s.agents?.[agentId]?.meta?.lifecycle === "sessions_ready",
  );
  const bound = useAgentStore((s) =>
    agentId && chatSessionId
      ? s.agents?.[agentId]?.sessions?.find(
          (x) => x.chat_session_id === chatSessionId,
        )?.session_id
      : undefined,
  );
  useEffect(() => {
    if (!agentId || !sessionsReady) return;
    // The flip-armed fetch can answer 200 with a list that proves nothing
    // yet (Runtime registered its endpoint before its session index
    // loaded), and `with503Retry` cannot see that — without a settle-loop
    // the host stays unresolved until the surface remounts. A loaded list
    // that simply lacks this chat's row is a fact, not a race, and settles.
    const isSettled = () => {
      const list = useAgentStore.getState().agents?.[agentId]?.sessions;
      if (list === undefined) return false;
      if (!chatSessionId) return true;
      return (
        list.some((x) => x.chat_session_id === chatSessionId) || list.length > 0
      );
    };
    return retryUntil({
      isSettled,
      attempt: () => useAgentStore.getState().fetchSessions(agentId),
    });
  }, [agentId, chatSessionId, sessionsReady]);
  return bound;
}

/** Single-agent form of {@link useChatHostSessionMap}, plus the ADR-100
 *  bound-primary fallback.
 *
 *  Returns BOTH ids: `hostSessionId` is the session the next round continues
 *  on (composer mirror, status), while `subagentHostId` is only the host the
 *  chat subagent opened — the transcript of a bound primary session lives on
 *  the primary path, so consumers that read `…/subagents/chat/sessions/…`
 *  MUST key on `subagentHostId` and never on the merged id. */
export function useChatHostSession(
  agentId: string | undefined,
  chatSessionId: string | undefined,
  /** Optional host UUIDs already known from transcript citations. */
  citedHostIds: string[] = [],
  /** When true and unresolved, poll until the host session appears (first turn). */
  pollWhileMissing = false,
): { hostSessionId: string | null; subagentHostId: string | null } {
  const citedKey = citedHostIds.filter(Boolean).join("|");
  const citedByAgent = useMemo(() => {
    if (!agentId) return {};
    const first = citedHostIds.map((s) => s.trim()).find(Boolean);
    return first ? { [agentId]: first } : {};
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentId, citedKey]);

  const map = useChatHostSessionMap(
    agentId ? [agentId] : [],
    chatSessionId,
    citedByAgent,
    { pollWhileMissing },
  );
  const subagentHostId = agentId ? map[agentId] ?? null : null;
  const boundSessionId = useBoundHostSessionId(agentId, chatSessionId);

  // The bound host never went through the map's hydrate pass — run the same
  // cold-load so its status/usage land in `sessionStates` too.
  useEffect(() => {
    if (!agentId || !boundSessionId || subagentHostId) return;
    hydrateChatHostSession(agentId, boundSessionId);
  }, [agentId, boundSessionId, subagentHostId]);

  return {
    hostSessionId: subagentHostId ?? boundSessionId ?? null,
    subagentHostId,
  };
}
