/**
 * The doc tree's display names — the mobile twin of Desktop's
 * `dirLabel` / `libraryLabelsFrom` (`lib/userDocs.ts`).
 *
 * A platform directory's NAME is data the client must not rewrite: the tree
 * segment is an ASCII constant (`Projects` / `Workflows`) or an id
 * (`p-…` / `w-…`), because already-landed `doc_refs` are paths and a rename
 * would break them. The human-readable word is a DISPLAY concern, resolved
 * here at render time so switching language takes effect immediately — the
 * same reason we never write an i18n string back into `display_name`.
 *
 * Two sources, in order:
 *   1. the platform role (`kind`) → a fixed container label (项目文档 / 工作流 …);
 *   2. `display_name` → what PM wrote when it pushed the project / workflow
 *      title; falling back to the raw segment means an unlabelled dir shows
 *      its id rather than nothing.
 *
 * `user_home` is deliberately NOT mapped: `Documents/<account>` rows are
 * somebody's personal library, and naming every one of them 「我的文档」 would
 * make the container unreadable. Their `display_name` (the account name) wins.
 */

/** Platform role → the msgid of its container label. */
export const DOC_CONTAINER_LABEL: Record<string, string> = {
  user_docs: '用户文档',
  project_docs: '项目文档',
  workflow_docs: '工作流文档',
  user_favorites: '收藏夹',
}

export function docDirLabel(
  dir: { name: string; dir_kind?: string | null; display_name?: string | null },
  label: (msgid: string) => string = (k) => k,
): string {
  const container = dir.dir_kind ? DOC_CONTAINER_LABEL[dir.dir_kind] : undefined
  if (container) return label(container)
  return dir.display_name || dir.name
}
