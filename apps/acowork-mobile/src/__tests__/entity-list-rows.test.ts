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
 *      with a picture tile and a disclosure chevron; sub-directories and files
 *      keep the compact indented tree rows, because there the indentation —
 *      not an avatar — carries the structure.
 *   4. The list has exactly TWO identity shapes, and each kind owns one: a
 *      person or a bot is a CIRCLE (desktop's `AgentAvatar` / `UserAvatar` are
 *      `rounded-full` + a hairline ring), a container — project or library —
 *      is the rounded square of `.list-row-avatar--entity`. Project and
 *      library marks share one CSS rule for their picture; neither is a
 *      line-art glyph.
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
// The doc tree's rows moved into `components/DocTreeRows.tsx` when the group
// chat's Docs panel started sharing them — the contract is about the ROWS, so
// it reads the file that owns them.
const DOCS = read('components/DocTreeRows.tsx')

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
    expect(DOCS).toContain('avatarClass="list-row-avatar--entity"')
    expect(DOCS).toContain('avatar={<LibraryAvatar icon={r.icon} size={LIST_AVATAR_SIZE} />}')
    expect(DOCS).toContain('expand={r.open}')
    // The nested rows still indent and still carry their own small glyph.
    expect(DOCS).toContain('doc-tree-label')
    expect(DOCS).toContain('INDENT')
  })

  it('keeps exactly two identity shapes: circle for people, tile for containers', () => {
    // The bot/user row wears a circle with the same hairline desktop draws.
    const person = rule(APP_CSS, '.list-row-avatar')
    expect(person).toContain('border-radius: 50%')
    expect(person).toContain('box-shadow: 0 0 0 1px var(--color-separator)')
    // The container row is the only one that overrides that radius.
    const entity = rule(APP_CSS, '.list-row-avatar--entity')
    expect(entity).toContain('border-radius: var(--avatar-radius)')
  })

  it('draws a project and a library mark with one rule', () => {
    const shared = APP_CSS.match(/\.project-icon,\s*\n\.library-icon\s*\{[^}]*\}/)
    expect(shared, '.project-icon and .library-icon share one rule').not.toBeNull()
    expect(shared![0]).toContain('border-radius: var(--avatar-radius)')
    expect(shared![0]).toContain('box-shadow: 0 0 0 1px var(--color-separator)')
    // No second species of row: the old tint-on-the-list-avatar glyph class
    // is gone, and a glyph (when a library has its own icon) gets a tile of
    // the same shape as a project picture.
    expect(APP_CSS).not.toContain('.list-row-avatar--glyph')
    const tile = rule(APP_CSS, '.library-tile')
    expect(tile).toContain('border-radius: var(--avatar-radius)')
    expect(tile).toContain('box-shadow: 0 0 0 1px var(--color-separator)')
  })
})