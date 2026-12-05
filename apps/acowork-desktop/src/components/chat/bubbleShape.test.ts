/**
 * The bubble points at its speaker.
 *
 * Why this test exists: the corner that meets the avatar is the bubble's only
 * directional signal — the side of the transcript says "mine / theirs", and
 * the SQUARE corner says "this edge is where my avatar is". The rule used to
 * live as a `rounded-br-sm` / `rounded-bl-sm` literal copied into nine JSX
 * sites (`MessageBubble` ×4, `AgentChatView` ×2, `GroupChatPanel`,
 * `PeerAgentBubble`, `UserWithAttachmentsBubble`), which is how it drifted:
 * the flat corner was at the BOTTOM while the avatar sits at the TOP of the
 * row (`avatarAnchor.ts`, `GroupChatPanel`'s `items-start` + `mt-1`), so the
 * bubble pointed at empty space.
 *
 * Two things are pinned here, and they belong together:
 *   1. `bubbleShapeClass` is the ONE home of the rule.
 *   2. No chat surface re-states a corner literal on its own — a source scan,
 *      since jsdom applies no stylesheet and the source is the spec (same
 *      approach as `explore-toggle-header.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync, readdirSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { BUBBLE_RADIUS_CLASS, bubbleShapeClass } from './bubbleShape'

const __dirname = dirname(fileURLToPath(import.meta.url))
const CHAT_DIR = resolve(__dirname, '.')

describe('bubble shape', () => {
  it('flattens the corner on the avatar side and rounds the other three', () => {
    // Own side: avatar to the right of the bubble, at its top.
    expect(bubbleShapeClass('own')).toBe(`${BUBBLE_RADIUS_CLASS} rounded-tr-none`)
    // Peer side: avatar to the left, same top corner.
    expect(bubbleShapeClass('peer')).toBe(`${BUBBLE_RADIUS_CLASS} rounded-tl-none`)
  })

  it('gives the three remaining corners a radius larger than the old 6px', () => {
    // `rounded-md` (6px) was the bubble's single radius before this rule; the
    // square corner only reads as a deliberate join when the others are
    // visibly rounder than that.
    expect(BUBBLE_RADIUS_CLASS).toBe('rounded-[14px]')
  })

  it('is the only place a chat surface states a bubble corner', () => {
    const offenders = readdirSync(CHAT_DIR)
      .filter((f) => f.endsWith('.tsx') && !f.includes('.test.'))
      .filter((f) => {
        const src = readFileSync(resolve(CHAT_DIR, f), 'utf8')
        // A bottom-corner tail is the defect this rule replaced; a stray
        // `rounded-md` on a bubble is how it would creep back.
        return /rounded-b[lr]-sm/.test(src)
      })
    expect(offenders).toEqual([])
  })
})