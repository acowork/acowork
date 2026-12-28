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
import { useChatStore } from "../stores/chatStore";

/**
 * Usage/status snapshot for a chat host.
 *
 * Capsules are **not** loaded here: the host UUID lives under the chat
 * subagent SessionManager, so its transcript is
 * `GET …/subagents/chat/sessions/{sid}/messages` — see
 * `ChatExecuteJobsFromHost`. The primary `/sessions/{sid}` path 404s.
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
    // agentIds / citedByAgent from the render that produced the keys.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rosterKey, chatSessionId, citedKey, pollWhileMissing]);

  return map;
}

/** Single-agent form of {@link useChatHostSessionMap}. */
export function useChatHostSessionId(
  agentId: string | undefined,
  chatSessionId: string | undefined,
  /** Optional host UUIDs already known from transcript citations. */
  citedHostIds: string[] = [],
  /** When true and unresolved, poll until the host session appears (first turn). */
  pollWhileMissing = false,
): string | null {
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
  return agentId ? map[agentId] ?? null : null;
}
