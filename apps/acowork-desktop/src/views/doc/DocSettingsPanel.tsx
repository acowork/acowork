/**
 * DocSettingsPanel — docs 视图右侧设置面板（40px 齿轮轨唤出）。
 *
 * 布局镜像群聊的 `GroupMembersPanel`：capsule 外壳 + 左侧拖拽把手，
 * 宽度与 chat 右面板共享（AppLayout 的 rightWidth）。内容按功能分区
 * 卡片（`ListBox` + `ExpandableRow`，与 chat 右侧面板同一卡片语法），
 * 滚动条统一 `OverlayScrollbar`。全局设置仍走 SettingsPage nav 视图：
 * - 信息：选中项（文档库 / 目录 / 文件）的名称、图标、描述与事实行，
 *   名称可改（`DocInfoCard`）
 * - 权限：左侧树选中节点（目录/文档）的访问权限编辑（设计 §9，仅
 *   选中节点且已登录时挂载，ADR-114）
 * - 回收站、服务状态：各是一个动作，放在标题栏右上角的图标上
 *   （回收站打开 `TrashDialog`；状态点颜色表示健康，点击重试）
 */

import { useState } from "react";
import { Trash2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { DocInfoCard } from "./DocInfoCard";
import { DocPermissionsCard } from "./DocPermissionsCard";
import { SettingsCard } from "./SettingsCard";
import { TrashDialog } from "./TrashDialog";

interface DocSettingsPanelProps {
  width: number;
  onResizeStart?: (e: React.MouseEvent) => void;
  onClose: () => void;
  /** Rendered inside the hover drawer: the drawer owns the geometry, so the
   *  panel fills it instead of bringing its own gutter and resize handle
   *  (see `RightPanelDrawer.tsx`). */
  overlay?: boolean;
}

export function DocSettingsPanel({ width, onResizeStart, onClose, overlay = false }: DocSettingsPanelProps) {
  const { t } = useTranslation();
  const [trashOpen, setTrashOpen] = useState(false);
  const healthy = useDocHealthStore((s) => s.healthy);
  const selectedNode = useDocTreeStore((s) => s.selectedNode);

  return (
    <div
      className={cn("relative flex shrink-0 flex-col", overlay ? "h-full w-full" : "ml-1")}
      style={overlay ? undefined : { width }}
    >
      {!overlay && onResizeStart && (
        <div
          className="group absolute -left-1 top-0 bottom-0 z-10 w-1 cursor-col-resize"
          onMouseDown={onResizeStart}
        >
          <div className="absolute inset-y-0 left-0 w-1 rounded-full transition-colors group-hover:bg-[var(--color-accent)]/30 group-active:bg-[var(--color-accent)]/60" />
        </div>
      )}

      <div className={cn(CAPSULE_PANE_CN, "flex-1 bg-right-panel")}>
        {/* Header — 与 GroupMembersPanel 同一 line-box 高度契约，发丝线
            与中间内容列的头部横线对齐。 */}
        <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center justify-between border-b border-border-divider px-[var(--tab-px)] text-[length:var(--tab-font-size)] font-medium leading-[var(--tab-line-height)] text-text-tertiary">
          <span>{t("doc.settingsPanel.title")}</span>
          <div className="flex items-center gap-0.5">
            <button
              type="button"
              disabled={healthy === false}
              onClick={() => setTrashOpen(true)}
              title={t("doc.trash")}
              aria-label={t("doc.settingsPanel.openTrash")}
              className="flex h-6 w-6 items-center justify-center rounded text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15"
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden />
            </button>
            <ServiceStatusButton />
            {/* No × in a peek: the hover drawer dismisses on pointer-out, and a
                close button that re-opened under the still-inside pointer is
                worse than no button (see PmSettingsPanel). */}
            {!overlay && (
              <button
                type="button"
                onClick={onClose}
                aria-label={t("common.close")}
                className="rounded px-1.5 text-sm text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary dark:hover:bg-[var(--color-accent)]/15"
              >
                ×
              </button>
            )}
          </div>
        </div>

        <OverlayScrollbar fill="flex" className="p-3">
          <div className="space-y-2">
            {/* 信息卡片 — 选中项是谁、能不能改，永远排第一张：
                权限讲的是「谁能看」，使用者先要知道「这是什么」。 */}
            <DocInfoCard />

            {/* 权限卡片 — 作用对象 = 树中选中的目录/文档（设计 §9）。
                local 模式无账号体系，不展示（服务端也恒放行）。 */}
            {selectedNode && (
              <SettingsCard
                title={t("doc.settingsPanel.permissions")}
                bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
              >
                <DocPermissionsCard
                  kind={selectedNode.kind}
                  id={selectedNode.id}
                  name={selectedNode.name}
                />
              </SettingsCard>
            )}

          </div>
        </OverlayScrollbar>
      </div>

      <TrashDialog open={trashOpen} onClose={() => setTrashOpen(false)} disabled={healthy === false} />
    </div>
  );
}

/** 服务状态 — 标题栏上的色点：颜色是健康，点击重试。 */
function ServiceStatusButton() {
  const { t } = useTranslation();
  const healthy = useDocHealthStore((s) => s.healthy);
  const checking = useDocHealthStore((s) => s.checking);
  const check = useDocHealthStore((s) => s.check);

  const state =
    healthy === true
      ? { label: t("doc.settingsPanel.serviceOnline"), dot: "bg-ok-solid" }
      : healthy === false
        ? { label: t("doc.settingsPanel.serviceOffline"), dot: "bg-danger-solid" }
        : { label: t("doc.settingsPanel.serviceUnknown"), dot: "bg-loading" };

  return (
    <button
      type="button"
      disabled={checking}
      onClick={() => void check()}
      title={state.label}
      aria-label={`${t("doc.settingsPanel.service")}: ${state.label}`}
      className="flex h-6 w-6 items-center justify-center rounded hover:bg-[var(--color-accent)]/10 disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15"
    >
      <span
        className={cn("h-2 w-2 rounded-full", state.dot, checking && "animate-pulse")}
        aria-hidden
      />
    </button>
  );
}
