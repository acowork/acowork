/**
 * The project list's search box.
 *
 * Two halves, both worth pinning: the filter is arithmetic on the loaded list
 * (name or description, case-insensitive, an empty box is not a filter), and
 * the screen has to *use* it — a search input wired to the raw array would look
 * right and filter nothing.
 */
import { describe, expect, it } from 'vitest'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

import { filterProjects } from '../lib/projectSearch'
import type { PmProject } from '../lib/api'

const __dirname = dirname(fileURLToPath(import.meta.url))

function project(id: string, title: string, description?: string): PmProject {
  return {
    id,
    title,
    description,
    status: 'active',
    created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
  }
}

const PROJECTS = [
  project('p-1', '结算重构', '把账单的结算逻辑搬到新服务'),
  project('p-2', 'Mobile 对齐', '列表与气泡跟 desktop 统一'),
  project('p-3', 'Docs 汉化'),
]

describe('project search', () => {
  it('matches the title, case-insensitively', () => {
    expect(filterProjects(PROJECTS, 'mobile').map((p) => p.id)).toEqual(['p-2'])
    expect(filterProjects(PROJECTS, 'MOBILE').map((p) => p.id)).toEqual(['p-2'])
  })

  it('matches the description too — a project is remembered by what it is about', () => {
    expect(filterProjects(PROJECTS, '账单').map((p) => p.id)).toEqual(['p-1'])
    expect(filterProjects(PROJECTS, 'desktop').map((p) => p.id)).toEqual(['p-2'])
  })

  it('matches CJK substrings, not just prefixes', () => {
    expect(filterProjects(PROJECTS, '重构').map((p) => p.id)).toEqual(['p-1'])
  })

  it('ignores the whitespace around the query', () => {
    expect(filterProjects(PROJECTS, '  汉化  ').map((p) => p.id)).toEqual(['p-3'])
  })

  it('returns the SAME list for an empty query, so rows are not re-rendered', () => {
    // A fresh array here would hand every memoised row a new identity on each
    // keystroke-less render.
    expect(filterProjects(PROJECTS, '   ')).toBe(PROJECTS)
  })

  it('returns nothing when nothing matches, without touching the input', () => {
    expect(filterProjects(PROJECTS, '不存在的东西')).toEqual([])
    expect(PROJECTS).toHaveLength(3)
  })
})

describe('project list screen', () => {
  const source = readFileSync(
    resolve(__dirname, '..', 'screens', 'projects', 'ProjectListScreen.tsx'),
    'utf8',
  )

  it('renders the same search head as the chat and docs lists', () => {
    expect(source).toContain('className="navbar navbar--search"')
    expect(source).toContain('className="search-bar"')
    expect(source).toContain('className="search-input"')
    expect(source).toContain("placeholder={tr('搜索项目')}")
  })

  it('maps the FILTERED list, not the raw one', () => {
    // The real hazard: adding the box and leaving `projects.map(...)` behind.
    expect(source).toContain('filterProjects(projects, query)')
    expect(source).toMatch(/\{visible\.map\(/)
    expect(source).not.toMatch(/\{projects\.map\(/)
  })

  it('says so when a filter matched nothing', () => {
    expect(source).toContain("tr('没有匹配的项目')")
  })
})