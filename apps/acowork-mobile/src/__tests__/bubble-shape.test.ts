/**
 * The bubble points at its speaker — the mobile half of the desktop rule
 * (`apps/acowork-desktop/src/components/chat/bubbleShape.ts`).
 *
 * Mobile already knew the right idea and got the value wrong: `.bubble-self` /
 * `.bubble-peer` flattened the corner facing the avatar to 2px, on a 6px body.
 * A 2px tail under a 6px bubble reads as a rendering glitch, not as a
 * direction, so the corner never actually pointed at anything. Desktop now
 * squares it outright and rounds the other three at `rounded-xl` (12px); this
 * test pins the same two facts here, where the radius is a CSS token rather
 * than a utility class:
 *
 *   three corners  `--radius-md` (12px — the same number as `rounded-xl`)
 *   avatar corner  0, on the side the avatar is on (`.msg-header` is
 *                  `row-reverse` for self, so it is the TOP corner both ways)
 *
 * jsdom applies no stylesheet, so the source IS the spec here (same approach
 * as `entity-list-rows.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
const read = (rel: string) => readFileSync(resolve(__dirname, '..', rel), 'utf8')

const APP_CSS = read('styles/app.css')
const TOKENS = read('styles/tokens.css')

function rule(css: string, selector: string): string {
  const m = css.match(new RegExp(`\\${selector}\\s*\\{[^}]*\\}`))
  expect(m, `${selector} rule exists`).not.toBeNull()
  return m![0]
}

describe('chat bubble shape', () => {
  it('rounds the three corners at the radius desktop uses too', () => {
    expect(rule(APP_CSS, '.bubble')).toContain('border-radius: var(--radius-bubble)')
    // 14px — desktop's `bubbleShape.ts` rounded-[14px]. `--radius-md` stays
    // 12px for the textarea exception; the bubble has its own token now.
    expect(TOKENS).toMatch(/--radius-bubble:\s*14px/)
  })

  it('squares the corner next to the speaker avatar, on the correct side', () => {
    // Own turns: avatar at the bubble's top-right (`row-reverse` header).
    expect(rule(APP_CSS, '.bubble-self')).toContain('border-top-right-radius: 0')
    expect(rule(APP_CSS, '.bubble-self')).not.toContain('border-top-left-radius')
    // Peer turns: mirror.
    expect(rule(APP_CSS, '.bubble-peer')).toContain('border-top-left-radius: 0')
    expect(rule(APP_CSS, '.bubble-peer')).not.toContain('border-top-right-radius')
  })

  it('does not hand a bubble a flat corner anywhere else', () => {
    // A second, softer tail is exactly how the rule drifted the last time.
    expect(APP_CSS).not.toMatch(/border-top-(left|right)-radius:\s*[1-9]/)
  })
})