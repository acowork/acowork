/**
 * The pure readers for delegation calls (ADR-135 §9, mobile twin of Desktop's
 * `stores/subagentCapsuleStore` parse helpers). Copied, not shared: the two
 * apps ship on separate release cadences and neither may import the other.
 *
 * Nothing here touches HTTP or state — a call's target, and the two shapes a
 * receipt can arrive in, are facts about an `intent_send` invocation.
 */

/**
 * `intent_send` call JSON → specialist name.
 * Accepts bare addressing names and legacy `subagent:<name>`; instance UUIDs
 * and the chat-injected `execute` destination are not specialists.
 */
export function parseSubagentTargetFromCall(content: string): string | null {
  try {
    const params = JSON.parse(content || '{}') as { target?: unknown }
    const target = typeof params.target === 'string' ? params.target.trim() : ''
    if (!target || target === 'execute') return null
    if (target.startsWith('subagent:')) {
      const name = target.slice('subagent:'.length).trim()
      return name || null
    }
    // Instance UUID → Gateway destination, not a specialist.
    if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(target)) {
      return null
    }
    // ADR-135 addressing: a-z0-9_-, length 1..=32.
    if (/^[a-z0-9][a-z0-9_-]{0,31}$/i.test(target)) return target
    return null
  } catch {
    return null
  }
}

/** Parse ADR-135 in-process `intent_send` tool result text. */
export function parseInProcessSubagentResult(
  content: string,
): { name: string; sessionId: string; conversationId?: string; reply: string } | null {
  // Current (ADR-135 D8): reply body first, envelope footer after `---`.
  const footer = content.match(
    /\n---\nSubagent '([^']+)' \(delivery: in-process, session_id: ([^,)\s]+)(?:, conversation_id: ([^,)\s]+))?\)[^\n]*\s*$/,
  )
  if (footer && footer.index !== undefined) {
    return {
      name: footer[1]!,
      sessionId: footer[2]!,
      conversationId: footer[3] || undefined,
      reply: content.slice(0, footer.index).replace(/\s+$/, ''),
    }
  }
  // Legacy: envelope header then body (pre-Done-channel format).
  const m = content.match(
    /^Subagent '([^']+)' replied \(delivery: in-process, session_id: ([^,)\s]+)(?:, conversation_id: ([^,)\s]+))?\)[^\n]*\n([\s\S]*)$/,
  )
  if (!m) return null
  return {
    name: m[1]!,
    sessionId: m[2]!,
    conversationId: m[3] || undefined,
    reply: m[4] ?? '',
  }
}

/**
 * Parse a chat→execute `intent_send` tool result
 * (`{ delivery: "in-process/async", session_id, round_id }`).
 * Returns null for subagent footers / gateway errors / incomplete receipts.
 */
export function parseChatExecuteIntentResult(
  content: string,
): { sessionId: string; roundId?: string; delivery?: string } | null {
  const raw = content.trim()
  if (!raw.startsWith('{')) return null
  try {
    const parsed = JSON.parse(raw) as {
      delivery?: unknown
      session_id?: unknown
      round_id?: unknown
    }
    const sessionId = typeof parsed.session_id === 'string' ? parsed.session_id.trim() : ''
    if (!sessionId) return null
    const delivery = typeof parsed.delivery === 'string' ? parsed.delivery.trim() : undefined
    // Chat→execute receipt is async; reject shapes that belong elsewhere.
    if (delivery && delivery !== 'in-process/async') return null
    const roundId = typeof parsed.round_id === 'string' ? parsed.round_id.trim() : undefined
    return { sessionId, roundId: roundId || undefined, delivery }
  } catch {
    return null
  }
}
