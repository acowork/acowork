/**
 * KanbanColumn — 看板列（T2-3 + T2-9 + T2-15 虚拟化 + 分页）。
 *
 * 对齐 UX 设计 §3.3：
 * - useDroppable：整列作为拖放目标（拖到列空白 = 状态流转）
 * - 列头：状态名 + 数量徽章（列根数量）；clean-style 用 SettingsSection 标题
 *   语法（tertiary / semibold），不再靠硬发丝线撑层次
 * - 父子树：深度优先扁平化为行数组（depth 缩进），用 @tanstack/react-virtual 虚拟化长列表
 * - 分页：按列根任务切页（子任务随父任务整棵展示，不拆散树），
 *   单页数量来自项目 metadata；列底区间 + 上下页仅在有下一页时出现
 * - 拖拽进行中回退全量渲染：保证所有 draggable/droppable 节点挂载，dnd-kit 正常命中
 * - 空状态：pm.board.empty
 * - 可折叠（`onToggleCollapsed`）：窄容器里（群聊右侧任务面板）4 列纵向排列，
 *   默认只留列头，点列头展开。不传这两个 props 时渲染与看板完全一致。
 * - `variant="card"`：列本身走 Settings 软表面（rounded-[14px] + soft fill），
 *   看板的列仍是铺满的 pane；侧栏里列要和面板撞色时才用 card。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import { useDndMonitor, useDroppable } from "@dnd-kit/core";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { usePmBoardStore } from "../../stores/pm/boardStore";
import { usePmHealthStore } from "../../stores/pm/healthStore";
import { TaskCard } from "./TaskCard";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { NESTED_PANEL_CN, SURFACE_PANEL_CN } from "../../components/common/capsule";
import { cn } from "../../lib/utils";
import { boardPageBounds } from "../../lib/pm-board-settings";
import { COUNT_BADGE_BASE_CN } from "../../components/common/sidebarCountBadge";
import { STATUS_PILL_CLASS } from "./taskListLabels";
import type { PmTaskResponse, TaskStatus } from "../../lib/pm-types";

interface KanbanColumnProps {
  status: TaskStatus;
  i18nKey: string;
  tasks: PmTaskResponse[];
  onOpenTask: (taskId: string) => void;
  /** 单页显示的列根任务数（项目级显示设置）—— 也是发给服务端的 `limit` */
  pageSize: number;
  /** 本列列根总数（服务端信封的 `total`）。页数由它算，不数 `tasks.length`。 */
  total: number;
  /** 当前页码（1-indexed）；住在 store 里（换页要发请求） */
  page: number;
  onPageChange: (page: number) => void;
  /** 拖拽进行中且目标列为空时展示空态提示 */
  isOver?: boolean;
  /** 折叠（只渲染列头）。默认 `false` = 看板的常开列。 */
  collapsed?: boolean;
  /**
   * `pane`（默认）= 看板的列：整列一片 `bg-right-panel`。
   * `card` = Settings 软表面：`rounded-[14px]` + soft fill，落在侧栏面板上
   * 才有层次。
   */
  variant?: "pane" | "card";
  /** 给了就变可折叠列：列头成为展开/收起按钮。 */
  onToggleCollapsed?: () => void;
  /**
   * ADR-125 D12：taskId → 驳回它会连带撤回的下游数。**看板算好传下来**，
   * 列不自己推导（跨列的下游关系只有在整块看板那一层才看得全）。缺省空表 =
   * 不显示影响面提示。
   */
  blastRadiusById?: Map<string, number>;
}

/**
 * 可折叠列（侧栏里的状态卡片）展开后的高度上限：内容少就按内容高度长，
 * 超过就卡内滚动。看板列不受影响（它们由看板均分列宽列高）。
 *
 * 用 vh 而不是父容器百分比：这一档的父链高度是按内容算的（卡片要"贴着内容"），
 * 百分比 max-height 在不定高包含块上会被当成 none —— 等于没上限。
 */
const FOLDED_COLUMN_BODY_MAX_HEIGHT = "60vh";

/** 扁平化行：任务 + 其在列内树中的深度 */
interface FlatRow {
  task: PmTaskResponse;
  depth: number;
}

export function KanbanColumn({
  status,
  i18nKey,
  tasks,
  onOpenTask,
  pageSize,
  total,
  page,
  onPageChange,
  isOver,
  collapsed = false,
  onToggleCollapsed,
  variant = "pane",
  blastRadiusById,
}: KanbanColumnProps) {
  const { t } = useTranslation();
  // clean-style card variant: soft SettingsSection fill (no inset band).
  const card = variant === "card";
  const healthy = usePmHealthStore((s) => s.healthy);
  const childrenOf = usePmBoardStore((s) => s.childrenOf);
  const { setNodeRef, isOver: dropOver } = useDroppable({
    id: `column-${status}`,
    data: { type: "column", status },
    disabled: healthy === false,
  });

  const active = isOver ?? dropOver;

  // 拖拽进行中 → 全量渲染（避免虚拟化卸载 draggable/droppable 节点导致 dnd 失效）
  const [isDragging, setIsDragging] = useState(false);
  useDndMonitor({
    onDragStart: () => setIsDragging(true),
    onDragEnd: () => setIsDragging(false),
    onDragCancel: () => setIsDragging(false),
  });

  // 分页是**服务端**的：`tasks` 已经是这一页的列根（`with_subtasks` 让子树
  // 跟着父根回来），这里不再切片。页码越界（删任务 / 改单页数量后）才收敛
  // 并上报 —— 那会触发一次服务端重取。
  const bounds = boardPageBounds(total, pageSize, page);
  useEffect(() => {
    if (bounds.page !== page) onPageChange(bounds.page);
  }, [bounds.page, page, onPageChange]);

  const pageRoots = tasks;

  // 深度优先遍历：列根 → 同列子任务（保持树序）
  const flatRows = useMemo<FlatRow[]>(() => {
    const rows: FlatRow[] = [];
    const walk = (task: PmTaskResponse, depth: number) => {
      rows.push({ task, depth });
      for (const child of childrenOf(task.id)) {
        if (child.status === status) walk(child, depth + 1);
      }
    };
    for (const task of pageRoots) walk(task, 0);
    return rows;
  }, [pageRoots, childrenOf, status]);

  const scrollRef = useRef<HTMLDivElement>(null);

  // 翻页后回到顶部：上一页的滚动位置对新一页没有意义。
  useEffect(() => {
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
  }, [bounds.page]);

  const virtualizer = useVirtualizer({
    count: flatRows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 72,
    overscan: 6,
    getItemKey: (index) => flatRows[index].task.id,
  });

  // 列头计数胶囊穿状态色 —— 与列表模式的状态胶囊同一套 token（STATUS_PILL_CLASS），
  // 四列一眼看出是哪种状态；白字靠 `--color-pill-*` 的加深档。
  const countBadge = cn(COUNT_BADGE_BASE_CN, STATUS_PILL_CLASS[status], "text-white");

  return (
    <section
      ref={setNodeRef}
      className={cn(
        // Do NOT use CAPSULE_PANE_CN / `.pane-radius` here: pill mode forces
        // `.pane-radius { border-radius: 0 }` for flush top-level panes, which
        // would erase the column's soft corner. Board columns are nested
        // content panels, not window chrome — `NESTED_PANEL_CN` is that shell
        // (14px, same corner the cards and the pm list capsule wear).
        card
          // Light: a 4% wash sinks the container below the pane. Dark must
          // sink it too — a brightening `white/7` wash lands at ~17.9% over
          // the 11.7% right-panel, ABOVE the 16.7% card face, so the cards
          // sank into their own container. A darkening well keeps the ladder
          // (container < face) in both scopes.
          ? cn(NESTED_PANEL_CN, "bg-black/[0.04] dark:bg-black/[0.25]")
          : cn(NESTED_PANEL_CN, SURFACE_PANEL_CN),
        // 可折叠列在纵向容器里都按内容高度排（`flex-none`）：折叠 = 只剩列头，
        // 展开 = 列头 + 内容，超过上限的那部分由正文自己的滚动区吃掉 ——
        // 不能写 `flex-1`，那会把列撑成均分的高度，内容少时留下一大片空白。
        onToggleCollapsed ? "flex-none" : "min-w-0 flex-1",
        active && "bg-[var(--color-accent)]/5 ring-1 ring-[var(--color-accent)]/40",
      )}
      aria-label={t(i18nKey)}
    >
      {/* Column header — SettingsSection title grammar (tertiary / semibold). */}
      <header className="flex shrink-0 items-center gap-1.5 px-3 py-2.5">
        {onToggleCollapsed ? (
          <button
            type="button"
            onClick={onToggleCollapsed}
            aria-expanded={!collapsed}
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
          >
            <ChevronRight
              className={cn(
                "h-3 w-3 shrink-0 text-text-tertiary transition-transform",
                !collapsed && "rotate-90",
              )}
              aria-hidden
            />
            <h3 className="min-w-0 flex-1 truncate text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">
              {t(i18nKey)}
            </h3>
            <span className={countBadge}>{total}</span>
          </button>
        ) : (
          <>
            <h3 className="min-w-0 flex-1 truncate text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">
              {t(i18nKey)}
            </h3>
            <span className={countBadge}>{total}</span>
          </>
        )}
      </header>

      {/* 任务列表 */}
      {collapsed ? null : flatRows.length === 0 ? (
        <div className="min-h-0 flex-1 px-2.5 pb-2.5 pt-0.5">
          <div
            className={cn(
              "flex h-16 items-center justify-center rounded-[12px] border border-dashed border-black/[0.08] text-10 text-text-tertiary dark:border-white/12",
              active && "border-[var(--color-accent)] text-[var(--color-accent)]",
            )}
          >
            {active ? t("pm.board.dropHint") ?? "" : t("pm.board.empty")}
          </div>
        </div>
      ) : isDragging ? (
        // 拖拽中：全量渲染
        // pt-0.5 keeps card rings (submitted / drop-over) from clipping under
        // the overflow viewport's top edge.
        <OverlayScrollbar
          fill="flex"
          maxHeight={onToggleCollapsed ? FOLDED_COLUMN_BODY_MAX_HEIGHT : undefined}
          className="px-2.5 pb-2.5 pt-0.5"
        >
          <div className="space-y-2">
            {flatRows.map((row) => (
              <TaskCard
                key={row.task.id}
                task={row.task}
                onOpenTask={onOpenTask}
                depth={row.depth}
                blastRadius={blastRadiusById?.get(row.task.id) ?? 0}
              />
            ))}
          </div>
        </OverlayScrollbar>
      ) : (
        // 虚拟化渲染
        <OverlayScrollbar
          fill="flex"
          viewportRef={scrollRef}
          maxHeight={onToggleCollapsed ? FOLDED_COLUMN_BODY_MAX_HEIGHT : undefined}
          className="px-2.5 pb-2.5 pt-0.5"
        >
          <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
            {virtualizer.getVirtualItems().map((vi) => {
              const row = flatRows[vi.index];
              return (
                <div
                  key={row.task.id}
                  data-index={vi.index}
                  ref={virtualizer.measureElement}
                  className="absolute left-0 top-0 w-full"
                  style={{ transform: `translateY(${vi.start}px)` }}
                >
                  <div className="pb-2">
                    <TaskCard
                      task={row.task}
                      onOpenTask={onOpenTask}
                      depth={row.depth}
                      blastRadius={blastRadiusById?.get(row.task.id) ?? 0}
                    />
                  </div>
                </div>
              );
            })}
          </div>
        </OverlayScrollbar>
      )}

      {/* 分页条：只有真的超过一页才出现，避免给短列增加噪音 */}
      {!collapsed && bounds.totalPages > 1 && (
        <footer className="flex shrink-0 items-center justify-between gap-2 border-t border-black/[0.04] px-2.5 py-1.5 text-10 text-text-tertiary dark:border-white/[0.06]">
          <span className="truncate tabular-nums" aria-live="polite">
            {t("pm.board.pageRange", {
              start: bounds.start,
              end: bounds.end,
              total,
            })}
          </span>
          <span className="flex shrink-0 items-center gap-0.5">
            <button
              type="button"
              onClick={() => onPageChange(Math.max(1, bounds.page - 1))}
              disabled={bounds.page <= 1}
              aria-label={t("pm.board.pagePrev")}
              className="rounded p-0.5 transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-30 dark:hover:bg-[var(--color-accent)]/15"
            >
              <ChevronLeft className="h-3 w-3" aria-hidden />
            </button>
            <span className="px-0.5 tabular-nums">
              {bounds.page}/{bounds.totalPages}
            </span>
            <button
              type="button"
              onClick={() => onPageChange(Math.min(bounds.totalPages, bounds.page + 1))}
              disabled={bounds.page >= bounds.totalPages}
              aria-label={t("pm.board.pageNext")}
              className="rounded p-0.5 transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-30 dark:hover:bg-[var(--color-accent)]/15"
            >
              <ChevronRight className="h-3 w-3" aria-hidden />
            </button>
          </span>
        </footer>
      )}
    </section>
  );
}
