/**
 * ADR-135 D22: map a user-service Chat log id → the chat host's conversation
 * session UUID. The Chat composers key on the former; live `session_state` /
 * `context_usage` publish under the latter. One hop, no side table.
 */
import { getGatewayUrl } from "./config";

const cache = new Map<string, string>();

function cacheKey(agentId: string, chatSessionId: string): string {
  return `${agentId}|${chatSessionId}`;
}

/** Seed from a citation / answer row (`meta.chat_session_id` is the host UUID). */
export function rememberChatHostSessionId(
  agentId: string,
  chatSessionId: string,
  hostSessionId: string,
): void {
  const chat = chatSessionId.trim();
  const host = hostSessionId.trim();
  if (!agentId || !chat || !host) return;
  cache.set(cacheKey(agentId, chat), host);
}

export function peekChatHostSessionId(
  agentId: string,
  chatSessionId: string,
): string | null {
  return cache.get(cacheKey(agentId, chatSessionId)) ?? null;
}

/**
 * Reverse of {@link peekChatHostSessionId}: given a live host session UUID,
 * find which user-service Chat log id it was resolved for (group / pair).
 * Used by strip-click routing when the busy/unread session *is* the host.
 */
export function findChatSessionIdForHost(
  agentId: string,
  hostSessionId: string,
): string | null {
  const host = hostSessionId.trim();
  if (!agentId || !host) return null;
  const prefix = `${agentId}|`;
  for (const [key, value] of cache) {
    if (value !== host) continue;
    if (!key.startsWith(prefix)) continue;
    return key.slice(prefix.length) || null;
  }
  return null;
}

export async function resolveChatHostSessionId(
  agentId: string,
  chatSessionId: string,
): Promise<string | null> {
  const chat = chatSessionId.trim();
  if (!agentId || !chat) return null;
  const key = cacheKey(agentId, chat);
  const cached = cache.get(key);
  if (cached) return cached;
  try {
    const resp = await fetch(
      `${getGatewayUrl()}/api/agents/${encodeURIComponent(agentId)}/subagents/chat/resolve?chat_session_id=${encodeURIComponent(chat)}`,
    );
    if (resp.status === 404) return null;
    if (!resp.ok) return null;
    const body = (await resp.json()) as { session_id?: string };
    const host = typeof body.session_id === "string" ? body.session_id.trim() : "";
    if (!host) return null;
    cache.set(key, host);
    return host;
  } catch {
    return null;
  }
}
