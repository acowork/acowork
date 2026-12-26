/**
 * Projects tab root: the project list (§9).
 *
 * Rows mirror the Chat tab's bot rows, which is the reference list on this
 * platform: a 48px identity tile on the left, the name with a status line
 * under it, secondary text on the right. The project icon therefore lives in
 * the `avatar` slot (`ProjectIcon` at `LIST_AVATAR_SIZE`), not inline in the
 * label — that is what lines the names and descriptions up with the bots
 * one tab over instead of starting them 22px + 6px further right.
 *
 * The tile is the same rounded square the bots wear (`--avatar-radius`):
 * unlike Desktop, mobile's list grammar has ONE avatar shape, so the
 * circle-vs-square split that separates bots from project containers there
 * does not exist here. Identity instead differs by content — an illustrated
 * portrait versus a framed project icon — which is the difference a phone
 * list reads at a glance.
 *
 * Progress is `open/total` because that is the one number a glance at a
 * phone is worth — the board itself is one tap away. Creating and archiving
 * projects stay on Desktop.
 */

import { t as tr } from '../../i18n'
import { useEffect, useMemo, useState } from 'react'
import { useAuthStore } from '../../stores/authStore'
import { useNavStore } from '../../stores/navStore'
import { usePmStore } from '../../stores/pmStore'
import { ListRow, Banner, LIST_AVATAR_SIZE } from '../../components/ui'
import { ProjectIcon } from '../../components/ProjectIcon'
import { filterProjects } from '../../lib/projectSearch'

export function ProjectListScreen() {
  const projects = usePmStore((s) => s.projects)
  const loaded = usePmStore((s) => s.projectsLoaded)
  const error = usePmStore((s) => s.error)
  const refresh = usePmStore((s) => s.refreshProjects)
  const openProject = usePmStore((s) => s.openProject)
  const push = useNavStore((s) => s.push)
  const baseUrl = useAuthStore((s) => s.baseUrl)

  /** The box's text. Kept here (not in the store): it is this screen's view
   *  state, and leaving it behind when the tab is switched away is the
   *  behaviour a phone user expects. */
  const [query, setQuery] = useState('')
  const visible = useMemo(() => filterProjects(projects, query), [projects, query])

  useEffect(() => {
    void refresh()
  }, [refresh])

  const open = (pid: string) => {
    void openProject(pid, 'pending')
    push('projects/board')
  }

  return (
    <div className="screen">
      {/* The same head as the chat and docs lists (`.navbar--search`): a
          project is found by typing its name, and a list that can only be
          scrolled is the reason the chat tab grew one first. Filtering is
          local — the whole list is already here. */}
      <header className="navbar navbar--search">
        <div className="search-bar">
          <input
            className="search-input"
            type="search"
            inputMode="search"
            placeholder={tr('搜索项目')}
            aria-label={tr('搜索项目')}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          {query ? (
            <button
              type="button"
              className="search-clear"
              aria-label={tr('清除搜索')}
              onClick={() => setQuery('')}
            >
              {tr('清除')}
            </button>
          ) : null}
        </div>
      </header>

      {error ? (
        <div style={{ padding: '0 var(--space-4)' }}>
          <Banner tone="error">{error}</Banner>
        </div>
      ) : null}
      <div className="scroll scroll--tabbar">
        {visible.map((p) => (
          <ListRow
            key={p.id}
            onClick={() => open(p.id)}
            // `--entity` = the framed-tile treatment (`app.css`): a project is
            // a container, and its icon is a picture inside a frame rather
            // than a portrait, so the tile carries a hairline ring.
            avatarClass="list-row-avatar--entity"
            avatar={<ProjectIcon project={p} baseUrl={baseUrl} size={LIST_AVATAR_SIZE} />}
            label={
              <span className="row-title">
                <span className="project-row-name">{p.title}</span>
              </span>
            }
            hint={p.description || undefined}
            value={p.status === 'active' ? tr('进行中') : p.status === 'archived' ? tr('已归档') : tr('已完成')}
          />
        ))}
        {!loaded && !error ? <ListRow label={tr('载入中…')} /> : null}
        {loaded && projects.length === 0 ? <ListRow label={tr('没有项目')} hint={tr('在桌面端创建')} /> : null}
        {/* A filter that matched nothing says so; it must not look like an
            empty account. */}
        {loaded && projects.length > 0 && visible.length === 0 ? (
          <ListRow label={tr('没有匹配的项目')} />
        ) : null}
      </div>
    </div>
  )
}