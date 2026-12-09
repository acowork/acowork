/**
 * miniTranscriptFit — how much of a conversation fits in a NON-SCROLLING card.
 *
 * The grid card has exactly one screen of message area and no scrollbar
 * (design §12.1: scroll measurement and virtual windows are what the card
 * deliberately does not do). So "how many messages" cannot be a fixed count:
 * a long message fills the card in two rows while a short one leaves room for
 * eight (design §13, acceptance A12). The count is therefore derived from the
 * container's height and each message's own length.
 *
 * The math is here, not in the component, for two reasons: it is the rule the
 * acceptance criteria are about (A9/A11/A12), so it is what the test pins; and
 * the component is then only measurement (DOM) plus rendering.
 *
 * Two passes, exactly like the prototype (`fitMessages` → `verifyFit`):
 *   1. {@link fitMiniMessages} — estimate from text length, from the newest
 *      message backwards, clamping the oldest one that does not fit instead of
 *      dropping it (a card that ends on a truncated line still shows the newest
 *      content in full readability order).
 *   2. {@link shrinkMiniFit} — the caller measures the real `scrollHeight` and
 *      hands the overflow back here, because an estimate based on characters
 *      per line is off by a line wherever a word wraps early.
 */

/** One message as the fitter sees it: just the text it will draw. */
export interface MiniFitMessage {
  text: string;
}

/** Everything the estimate needs, all in px except `charsPerLine`. */
export interface MiniFitMetrics {
  /** Height the message column may use. Callers subtract the rows that are
   *  never clipped (the explore line, the confirmation block) first. */
  available: number;
  /** One text line of a bubble. */
  lineHeight: number;
  /** Characters that fit on one line at this card width. */
  charsPerLine: number;
  /** Vertical padding a bubble adds around its text. */
  bubblePadding: number;
  /** Gap between two bubbles. */
  gap: number;
}

/** One message the card will draw. */
export interface MiniFitLine {
  /** Index into the message array handed to the fitter. */
  index: number;
  /** Lines the message would take unclamped. */
  naturalLines: number;
  /** Lines actually drawn — equals `naturalLines` unless it is the oldest one
   *  that had to be cut (then it carries the `line-clamp` value). */
  lines: number;
}

/**
 * Messages per card that may reach the DOM at all (design §12.2). A memory
 * ceiling, not a display rule: display is decided by height above.
 */
export const MINI_FIT_HARD_CAP = 30;

function linesOf(text: string, charsPerLine: number): number {
  // `trim()` so a message of spaces does not report zero; every message
  // occupies at least one line.
  const len = text.trim().length;
  return Math.max(1, Math.ceil(len / Math.max(1, charsPerLine)));
}

/**
 * Fill from the newest message backwards until the budget is spent.
 *
 * Returns the chosen messages in reading order (oldest first). Messages older
 * than the budget are simply absent — the card is the glance, the fullscreen
 * surface is the whole history (design §12.1).
 */
export function fitMiniMessages(
  messages: readonly MiniFitMessage[],
  metrics: MiniFitMetrics,
  hardCap: number = MINI_FIT_HARD_CAP,
): MiniFitLine[] {
  const start = Math.max(0, messages.length - hardCap);
  const { available, lineHeight, charsPerLine, bubblePadding, gap } = metrics;
  if (messages.length === 0 || available <= 0 || lineHeight <= 0) return [];

  const chosen: MiniFitLine[] = [];
  let used = 0;
  for (let i = messages.length - 1; i >= start; i--) {
    const natural = linesOf(messages[i].text, charsPerLine);
    const height = natural * lineHeight + bubblePadding + gap;
    if (used + height <= available) {
      chosen.push({ index: i, naturalLines: natural, lines: natural });
      used += height;
      continue;
    }
    // Does not fit whole: show as many lines of it as are left, rather than
    // throwing the message away — otherwise a single long message leaves the
    // card blank.
    const remaining = available - used;
    const maxLines = Math.floor((remaining - bubblePadding - gap) / lineHeight);
    if (maxLines >= 1) {
      chosen.push({
        index: i,
        naturalLines: natural,
        lines: Math.min(maxLines, natural),
      });
    }
    break;
  }
  chosen.reverse();
  return chosen;
}

/**
 * The re-measure pass. `overflowPx` is the real `scrollHeight - clientHeight`
 * the caller measured; it is converted to whole lines and taken off the OLDEST
 * chosen message first (that is the end the card clips), dropping it once it is
 * down to one line.
 *
 * A message that was never clamped yields back its own last lines first, so the
 * correction never eats into the newest message while older ones still exist.
 */
export function shrinkMiniFit(
  lines: readonly MiniFitLine[],
  overflowPx: number,
  lineHeight: number,
): MiniFitLine[] {
  if (overflowPx <= 0 || lineHeight <= 0 || lines.length === 0) return [...lines];
  let remove = Math.ceil(overflowPx / lineHeight);
  const next = [...lines];
  while (remove > 0 && next.length > 0) {
    const oldest = next[0];
    const spare = oldest.lines - 1;
    if (spare <= 0) {
      // Dropping the message frees all of its lines, not one.
      next.shift();
      remove -= oldest.lines;
      continue;
    }
    const take = Math.min(spare, remove);
    next[0] = { ...oldest, lines: oldest.lines - take };
    remove -= take;
  }
  return next;
}