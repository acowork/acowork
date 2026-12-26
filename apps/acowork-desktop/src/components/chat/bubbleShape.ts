/**
 * The shape of a chat bubble — one rule, one home.
 *
 * The grammar: a bubble is a rounded rectangle whose corner NEAREST THE
 * AVATAR is square, while the other three corners take the large radius. The
 * square corner is what makes a bubble point at its speaker, so a transcript
 * reads as a conversation instead of a column of cards — the same trick every
 * IM app uses, expressed once here instead of nine times across the surfaces.
 *
 * Why the TOP corner: the avatar is a side column aligned to the top of the
 * row (`items-start` + `mt-1` in `GroupChatPanel`, the header row above the
 * first agent block in `VirtualMessageList` — see `avatarAnchor.ts`), and the
 * name/meta line sits ABOVE the bubble. So the avatar's edge meets the bubble
 * at its top, on the speaker's side.
 *
 * The previous rule flattened the BOTTOM corner on the speaker's side
 * (`rounded-br-sm` / `rounded-bl-sm`, a 2px tail under the avatar), which
 * pointed the bubble at nothing: the avatar had already ended one line higher.
 *
 * clean-style prototype uses ~14px on the three free corners so the square
 * join reads clearly against the avatar column.
 *
 * Pure function, no React: `bubbleMetaAnchor.ts` / `speakerBubble.ts` set the
 * precedent, and the rule is testable without mounting anything.
 */

import type { BubbleSide } from "./bubbleMetaAnchor";

/** Radius of the three corners the avatar is NOT next to. */
export const BUBBLE_RADIUS_CLASS = "rounded-[14px]";

/**
 * The lift every bubble carries, from the same family as the list cards:
 * a token pair (`--shadow-bubble` / `--shadow-bubble-dark`) so each theme
 * pack tints it, and `.dark` flips it in `globals.css`. It lives here rather
 * than at the nine call sites because a bubble is one object: its corner
 * grammar and its elevation are decided together, or they drift apart.
 */
export const BUBBLE_SHADOW_CLASS = "bubble-lift";

/** Tailwind classes for a bubble on the given side of the transcript. */
export function bubbleShapeClass(side: BubbleSide): string {
  return side === "own"
    ? `${BUBBLE_RADIUS_CLASS} rounded-tr-none ${BUBBLE_SHADOW_CLASS}`
    : `${BUBBLE_RADIUS_CLASS} rounded-tl-none ${BUBBLE_SHADOW_CLASS}`;
}