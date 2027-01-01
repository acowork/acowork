/**
 * Builtin tools Bot Setup cannot turn off (ADR-029 / ADR-138 D8).
 *
 * Runtime `PROTECTED_TOOL_NAMES` is the authority — this list must match
 * `core/acowork-runtime/.../config/tools.rs`. The Setup API also returns
 * `protected: true` on those rows; this constant covers surfaces that still
 * read the older `{ name, enabled }` shape (composer `+` inventory).
 */
export const PROTECTED_BUILTIN_TOOLS = [
  "chat_history_read",
  "intent_send",
  "topic",
] as const;

export function isProtectedBuiltinTool(name: string): boolean {
  return (PROTECTED_BUILTIN_TOOLS as readonly string[]).includes(name);
}
