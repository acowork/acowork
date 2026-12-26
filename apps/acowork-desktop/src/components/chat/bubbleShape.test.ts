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
import { BUBBLE_RADIUS_CLASS, BUBBLE_SHADOW_CLASS, bubbleShapeClass } from './bubbleShape'

const __dirname = dirname(fileURLToPath(import.meta.url))
const CHAT_DIR = resolve(__dirname, '.')

describe('bubble shape', () => {
  it('flattens the corner on the avatar side and rounds the other three', () => {
    // Own side: avatar to the right of the bubble, at its top.
    expect(bubbleShapeClass('own')).toBe(`${BUBBLE_RADIUS_CLASS} rounded-tr-none ${BUBBLE_SHADOW_CLASS}`)
    // Peer side: avatar to the left, same top corner.
    expect(bubbleShapeClass('peer')).toBe(`${BUBBLE_RADIUS_CLASS} rounded-tl-none ${BUBBLE_SHADOW_CLASS}`)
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

  it('lifts every bubble off the panel with a token, not a literal', () => {
    // The mobile transcript reads as objects because each bubble carries a
    // two-layer lift. Desktop gets the same grammar, and it gets it from the
    // one home above — so a bubble added tomorrow is lifted without anyone
    // remembering to write a shadow.
    const styles = readFileSync(resolve(__dirname, '../../styles/globals.css'), 'utf8').replace(/\r\n/g, '\n')
    expect(bubbleShapeClass('peer')).toContain(BUBBLE_SHADOW_CLASS)
    expect(styles).toMatch(/\.bubble-lift\s*\{[^}]*box-shadow: var\(--shadow-bubble\)/)
    expect(styles).toMatch(/\.dark \.bubble-lift\s*\{[^}]*box-shadow: var\(--shadow-bubble-dark\)/)
    // Every pack has to answer for both scopes, or a theme ships an unlifted
    // bubble (`themePacks.test.ts` enforces the same coverage for the rest).
    const themesDir = resolve(__dirname, '../../styles/themes')
    for (const file of readdirSync(themesDir).filter((f) => f.endsWith('.css'))) {
      const css = readFileSync(resolve(themesDir, file), 'utf8')
      expect(css, `${file} light lift`).toContain('--shadow-bubble:')
      expect(css, `${file} dark lift`).toContain('--shadow-bubble-dark:')
    }
  })
})