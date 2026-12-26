/**
 * LibraryLanding — 文档视图「全部文档库」首页：卡片网格。
 *
 * 卡片点击进入库概览（`enterLibrary` → `LibraryOverview`），不再碰运气
 * 打开 `files[0]`。回首页走面包屑 / 侧栏 Docs 标题（`goDocHome`）。
 *
 * 数据源是已加载的根树（`nodes[root].dirs`），不额外发请求：根树本来
 * 就在进入视图时加载，库的图标/描述/creator/ACL 都在 DirMeta 上（服务端
 * 显示缓存），所以卡片渲染零新端点。
 */

import { useEffect, useMemo, useState } from "react";
import { Plus } from "lucide-react";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { useTranslation } from "../../i18n/useTranslation";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";
import type { LibraryMeta } from "../../lib/doc-types";
import { dirLabel, libraryLabelsFrom } from "../../lib/userDocs";
import { useResolvedMembers } from "../pm/pmMembers";
import { DocBreadcrumb } from "./DocBreadcrumb";
import { ReviewQueue } from "./ReviewQueue";
import { LibraryIcon } from "./LibraryIcon";
import { DocLibraryDialog } from "./DocLibraryDialog";
import { enterLibrary } from "./docNav";
import { cardSurface, docTopBarAction, docTopBarRow } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";

export function LibraryLanding() {
  const { t } = useTranslation();
  const root = useDocTreeStore((s) => s.nodes[DOC_ROOT_DIR_ID]);
  const loadDir = useDocTreeStore((s) => s.loadDir);
  const health = useDocHealthStore((s) => s.healthy);
  const [creating, setCreating] = useState(false);

  // 根树还没加载（首次进入 / 落地页先于侧栏挂载）时兜底拉一次；
  // loadDir 自身有缓存与防重入。副作用不能写在 render 里。
  useEffect(() => {
    if (!root) void loadDir(DOC_ROOT_DIR_ID);
  }, [root, loadDir]);

  const libraries = useMemo<LibraryMeta[]>(() => root?.dirs ?? [], [root]);
  const libraryLabels = useMemo(() => libraryLabelsFrom(t), [t]);

  // 所有 owner 一次解析（hooks 不能在 map 里逐个调）。
  const ownerMembers = useMemo(
    () =>
      libraries
        .map((l) => l.creator)
        .filter((id): id is string => !!id)
        .map((id) => ({ instance_id: id, kind: "user" as const, added_at: "" })),
    [libraries],
  );
  const owners = useResolvedMembers(ownerMembers);
  const ownerName = (id: string | null | undefined) => {
    if (!id) return null;
    const hit = owners.find((o) => o.instance_id === id);
    return hit?.displayName ?? id;
  };

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div className={docTopBarRow}>
        <span className="flex min-w-0 items-center gap-2 text-xs font-medium text-text-secondary">
          <DocBreadcrumb />
          {libraries.length > 0 ? (
            <span className="shrink-0 text-text-tertiary">· {libraries.length}</span>
          ) : null}
        </span>
        <div className="flex shrink-0 items-center gap-1">
          {/* 审核入口：文档打开时它在路径栏（DocPathBar）里，这里是库首页的
              同一入口 —— 没有它，首页就完全看不到待审核提醒。 */}
          <ReviewQueue />
          <button
            type="button"
            onClick={() => setCreating(true)}
            disabled={health === false}
            className={cn(
              docTopBarAction,
              "rounded-full font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 disabled:cursor-not-allowed disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15",
            )}
          >
            <Plus className="h-3.5 w-3.5" aria-hidden />
            {t("doc.library.newLibrary")}
          </button>
        </div>
      </div>

      <OverlayScrollbar fill="flex" className="p-4">
        {libraries.length === 0 ? (
          <div className="flex h-full flex-col items-center justify-center gap-2 text-text-tertiary">
            <LibraryIcon icon={null} size={40} className="opacity-60" />
            <p className="text-xs">{t("doc.library.emptyTitle")}</p>
            <p className="max-w-sm text-center text-11">{t("doc.library.emptyHint")}</p>
            <button
              type="button"
              onClick={() => setCreating(true)}
              className="mt-1 rounded-full bg-btn-solid px-3.5 py-1.5 text-xs font-medium text-white hover:bg-btn-solid-hover"
            >
              {t("doc.library.newLibrary")}
            </button>
          </div>
        ) : (
          <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3">
            {libraries.map((lib) => {
              const label = dirLabel(lib, libraryLabels, t("doc.library.mine"));
              return (
              <button
                key={lib.dir_id}
                type="button"
                onClick={() => enterLibrary(lib.dir_id, label)}
                className={cn(
                  cardSurface,
                  "list-row group flex min-h-[104px] flex-col gap-2 p-3.5 text-left transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                )}
              >
                <span className="flex items-center gap-2">
                  <LibraryIcon icon={lib.icon} size={28} />
                  <span className="min-w-0 flex-1 truncate text-xs font-medium text-text-primary">
                    {label}
                  </span>
                </span>
                <span className="line-clamp-2 min-h-[2.4em] text-11 text-text-tertiary">
                  {lib.description || t("doc.library.noDescription")}
                </span>
                <span className="mt-auto flex items-center justify-between gap-2 text-10 text-text-tertiary">
                  <span className="truncate">
                    {t("doc.library.owner")}:{" "}
                    {ownerName(lib.creator) ?? t("doc.library.unknownOwner")}
                  </span>
                  <span className="shrink-0">
                    {t("doc.library.memberCount", { count: lib.acl?.length ?? 0 })}
                  </span>
                </span>
              </button>
              );
            })}
          </div>
        )}
      </OverlayScrollbar>

      {creating && (
        <DocLibraryDialog mode="create" onClose={() => setCreating(false)} />
      )}
    </div>
  );
}