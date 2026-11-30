/**
 * The project list's search.
 *
 * Local, over the projects the store already holds: the screen fetches the whole
 * list in one call, so a request per keystroke would buy nothing and would put a
 * spinner behind a list the reader is already looking at. (The docs screen
 * searches on the server because a document tree cannot be held in memory.)
 *
 * Name AND description are matched: a project is often remembered by what it is
 * about ("结算重构") rather than by its title.
 */
import type { PmProject } from './api'

export function filterProjects(projects: PmProject[], query: string): PmProject[] {
  const needle = query.trim().toLowerCase()
  // An empty box is not a filter: returning a fresh array here would make every
  // render look like a new list to the memoised rows.
  if (!needle) return projects
  return projects.filter((project) =>
    [project.title, project.description ?? ''].some((field) =>
      field.toLowerCase().includes(needle),
    ),
  )
}