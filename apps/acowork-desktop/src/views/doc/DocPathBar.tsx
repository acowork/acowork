/**
 * DocPathBar — 文档视图的路径栏（面包屑 + 右侧的「收藏」「审核」入口）。
 *
 * 这一行**取代**了原来的「待审核更新请求」顶条：那条顶条大多数时候是空的，
 * 却一直占着一行纵向空间。现在这一行永远有用 —— 它显示当前位置
 * （All libraries → 库 → 目录 → 文档），右端是「收藏」和「审核」按钮。
 *
 * 只有打开文档时才出现：库首页 / 库概览有自己的标题栏（面包屑就在那一行里），
 * 再加一行就是同一段路径出现两次。**导入文件**（pdf/docx/…）会被移交给托管
 * 应用、清空打开态，这一行随之消失 —— 那类文档的收藏入口在列表行上
 * （`FavoriteButton` 的另一种挂载），不是这里。
 */

import { useMemo } from "react";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { FavoriteButton } from "../../components/doc/FavoriteButton";
import { DocBreadcrumb } from "./DocBreadcrumb";
import { ReviewQueue } from "./ReviewQueue";
import { dirBreadcrumbPath } from "./docNav";
import { docTopBarRow } from "../../lib/ui-styles";

export function DocPathBar() {
  const doc = useDocEditorStore((s) => s.doc);
  const focusedLibraryId = useDocTreeStore((s) => s.focusedLibraryId);
  const focusedDirId = useDocTreeStore((s) => s.focusedDirId);
  const treeNodes = useDocTreeStore((s) => s.nodes);

  const path = useMemo(() => {
    const anchor = focusedDirId ?? focusedLibraryId;
    if (!anchor) return [];
    return dirBreadcrumbPath(anchor, treeNodes);
  }, [focusedDirId, focusedLibraryId, treeNodes]);

  // 没有打开文档时，这一行不出现（库首页 / 库概览自带面包屑行）。
  if (!doc) return null;

  return (
    // 行高由 `docTopBarRow` 统一（库首页 / 库概览 / 打开文档三态同一高度）:
    // 这一行接替的是原来那条「待审核」顶条的位置，不是新增的一行。
    <div className={docTopBarRow}>
      <DocBreadcrumb path={path} docName={doc.meta.name} className="min-w-0 flex-1" />
      <FavoriteButton docId={doc.meta.doc_id} favorited={doc.favorited} />
      <ReviewQueue />
    </div>
  );
}
