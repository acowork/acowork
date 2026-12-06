/**
 * Compaction marker — one parse for the `<summary>` / `<user_intent>` blocks the
 * Runtime stores on a compaction entry.
 *
 * The marker's shape (ADR-061 §8.2) is two sibling blocks:
 *
 *     <summary>…</summary>
 *     <user_intent>…</user_intent>
 *
 * The card used to strip tags with `/^<summary>([\s\S]*?)<\/summary>$/` — a
 * whole-string anchor that can never match there, because `<user_intent>`
 * follows `</summary>`. Nothing was stripped, so the card rendered the tag
 * names and the intent block verbatim. Parsing per block is the fix, and it is
 * also what makes `user_intent` separable: it is a model-facing constraint list,
 * not part of the human-readable summary, so it stays out of the card body.
 */

export interface ParsedCompactionMarker {
  /** Human-readable summary prose, never containing either block's tags. */
  summary: string;
  /** Model-facing intent list; empty when the marker carries none. */
  userIntent: string;
  /** True when the marker had a well-formed `<summary>` block. */
  hasSummaryBlock: boolean;
}

const SUMMARY_BLOCK = /<summary>([\s\S]*?)<\/summary>/i;
const INTENT_BLOCK = /<user_intent>([\s\S]*?)<\/user_intent>/i;
const INTENT_BLOCK_GLOBAL = /<user_intent>[\s\S]*?<\/user_intent>/gi;
const BARE_TAGS = /<\/?summary>|<\/?user_intent>/gi;

/**
 * Split a stored compaction entry into its two blocks.
 *
 * Legacy entries are plain prose with no tags at all, and a truncated marker can
 * carry one block without the other; both degrade to "the text minus any tags"
 * rather than dropping content.
 */
export function parseCompactionMarker(text: string): ParsedCompactionMarker {
  const raw = text ?? "";
  const summaryMatch = SUMMARY_BLOCK.exec(raw);
  const intentMatch = INTENT_BLOCK.exec(raw);

  const summary = summaryMatch
    ? summaryMatch[1]
    : // No <summary> block: the prose is everything outside <user_intent>.
      raw.replace(INTENT_BLOCK_GLOBAL, "").replace(BARE_TAGS, "");

  return {
    summary: summary.trim(),
    userIntent: (intentMatch?.[1] ?? "").trim(),
    hasSummaryBlock: Boolean(summaryMatch),
  };
}

/** The card body alone — the only part the transcript shows. */
export function compactionSummaryText(text: string): string {
  return parseCompactionMarker(text).summary;
}