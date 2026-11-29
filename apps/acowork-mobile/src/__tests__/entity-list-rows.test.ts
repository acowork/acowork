/**
 * The project list and the doc library rows are the SAME row as the bot list.
 *
 * Why: the Chat tab's bot rows are the reference list language on this
 * platform — a 48px identity tile on the left, the name with a second line
 * under it, secondary text in the trail. The projects tab and the docs tab
 * each spelled their own near-miss (a 22px icon inside the label, a 15px
 * glyph inside an indented tree line), so the three tabs lined their names up
 * at three different x positions and read as three apps.
 *
 * The contract this pins:
 *   1. The avatar slot's edge is one number, and it is the CSS token's number
 *      (`--avatar-size`). `ProjectIcon` sizes its own <img> from JS, so it
 *      cannot read `--avatar-size`; `LIST_AVATAR_SIZE` is the hand-kept twin
 *      and this test is the hand.
 *   2. Project rows hand the icon to `avatar=`, never to `label=` (that is the
 *      inline-icon shape this change removed).
 *   3. A top-level directory (= a document library) renders as an entity row
 *      with a glyph tile and a disclosure chevron; sub-directories and files
 *      keep the compact indented tree rows, because there the indentation —
 *      not an avatar — carries the structure.
 *   4. The container tile does NOT invent a second avatar geometry: it reuses
 *      the list's radius and only adds the hairline frame + glyph tint.
 *
 * jsdom applies no stylesheet, so the source IS the spec here (same approach
 * as `chat-block-row-metrics.test.ts` and `button-vocabulary.test.ts`).
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'
import { LIST_AVATAR_SIZE } from '../components/ui'

const __dirname = dirname(fileURLToPath(import.meta.url))
const read = (rel: string) => readFileSync(resolve(__dirname, '..', rel), 'utf8')

const TOKENS = read('styles/tokens.css')
const APP_CSS = read('styles/app.css')
const PROJECTS = read('screens/projects/ProjectListScreen.tsx')
const DOCS = read('screens/docs/DocListScreen.tsx')

function rule(css: string, selector: string): string {
  const m = css.match(new RegExp(`\\${selector}\\s*\\{[^}]*\\}`))
  expect(m, `${selector} rule exists`).not.toBeNull()
  return m![0]
}

describe('entity list rows share the bot row geometry', () => {
  it('keeps the JS avatar size equal to --avatar-size', () => {
    const m = TOKENS.match(/--avatar-size:\s*(\d+)px/)
    expect(m, '--avatar-size is declared in tokens.css').not.toBeNull()
    expect(LIST_AVATAR_SIZE).toBe(Number(m![1]))
  })

  it('renders the project icon in the avatar slot, not inline in the label', () => {
    expect(PROJECTS).toContain('avatar={<ProjectIcon')
    expect(PROJECTS).toContain('LIST_AVATAR_SIZE')
    // The inline-tile label shape is gone — no icon left inside `label=`.
    expect(PROJECTS).not.toContain('project-row-label')
    expect(PROJECTS).toMatch(/label=\{[\s\S]*?project-row-name[\s\S]*?\}/)
  })

  it('gives a document library the entity row and leaves the tree compact', () => {
    expect(DOCS).toContain('avatarClass="list-row-avatar--entity list-row-avatar--glyph"')
    expect(DOCS).toContain('expand={r.open}')
    // The nested rows still indent and still carry their own small glyph.
    expect(DOCS).toContain('doc-tree-label')
    expect(DOCS).toContain('INDENT')
  })

  it('adds a frame and a glyph tint without inventing a second avatar shape', () => {
    const entity = rule(APP_CSS, '.list-row-avatar--entity')
    expect(entity).toContain('box-shadow: 0 0 0 1px var(--color-separator)')
    // One avatar geometry for the whole list: the tile must not restate the
    // radius (that is what would make projects a different shape from bots).
    expect(entity).not.toContain('border-radius')
    expect(rule(APP_CSS, '.list-row-avatar--glyph')).toContain('color: var(--color-tint)')
  })
})