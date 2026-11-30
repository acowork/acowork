/**
 * ProjectSidebar — 左侧项目列表（T2-2）。
 *
 * 行布局**复刻 bots list**（`AgentList`）：左侧 40px 项目图标，右侧两行
 * （名称 / 描述），几何尺寸由 `components/common/SidebarEntityRow` +
 * `lib/ui-styles.ts` 的 `sidebarRow*` 令牌唯一持有，三个列表胶囊因此读起来
 * 是一套语言。项目图标是**圆角正方形**（`ProjectAvatar`，按边长等比圆角），
 * 正圆只留给 bot / 用户头像 —— 这是两类实体的身份语法差别。
 *
 * 其余三段式与 AgentList 一致：
 * - 顶部搜索框（StyledInput + Search icon）
 * - 项目列表 + 选中高亮（solid `accent/90` + text-white，无行分隔线 ——
 *   bots list 也没有）
 * - 任务计数徽章（名称行右侧，待审核数字色高亮）
 * - 底部独立 + 按钮（p-1.5 + hover:bg-[var(--color-accent)]/10）
 * - 新建项目（`ProjectCreateDialog`，图标/描述/成员/群主一步到位）/
 *   删除项目（ConfirmDialog 二次确认）
 */

import { useCallback, useMemo, useState } from "react";
import { Plus, Search } from "lucide-react";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmHealthStore } from "../../stores/pm/healthStore";
import { ConfirmDialog } from "../../components/common/ConfirmDialog";
import { OverlayScrollbar } from "../../components/common/OverlayScrollbar";
import { StyledInput } from "../../components/common/StyledInput";
import { ProjectAvatar } from "../../components/common/ProjectAvatar";
import { SidebarEntityRow } from "../../components/common/SidebarEntityRow";
import { showToast } from "../../components/common/ToastProvider";
import { cn } from "../../lib/utils";
import { SIDEBAR_ROW_AVATAR_PX } from "../../lib/ui-styles";
import { CAPSULE_PANE_CN } from "../../components/common/capsule";
import { useTranslation } from "../../i18n/useTranslation";
import { ProjectCreateDialog } from "./ProjectCreateDialog";
import { PmSegmentTabs } from "./PmSegmentTabs";
import type { PmProject } from "../../lib/pm-types";

export function ProjectSidebar({ width }: { width?: number }) {
  const { t } = useTranslation();
  const projects = usePmProjectStore((s) => s.projects);
  const selected = usePmProjectStore((s) => s.selected);
  const counts = usePmProjectStore((s) => s.counts);
  const loadingProjects = usePmProjectStore((s) => s.loading);
  const selectProject = usePmProjectStore((s) => s.selectProject);
  const deleteProject = usePmProjectStore((s) => s.deleteProject);
  const creating = usePmProjectStore((s) => s.creating);
  const openCreate = usePmProjectStore((s) => s.openCreate);
  const closeCreate = usePmProjectStore((s) => s.closeCreate);
  const healthy = usePmHealthStore((s) => s.healthy);

  const [deleting, setDeleting] = useState<PmProject | null>(null);
  const [searchQuery, setSearchQuery] = useState("");

  const handleDelete = useCallback(async () => {
    if (!deleting) return;
    const ok = await deleteProject(deleting.id);
    setDeleting(null);
    if (ok) {
      showToast({ type: "success", message: t("pm.projectDeleted") });
    }
  }, [deleting, deleteProject, t]);

  // 搜索过滤：与 AgentList 一致的小写包含匹配；空串返回全部
  const filteredProjects = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return projects;
    return projects.filter((p) => p.title.toLowerCase().includes(q));
  }, [projects, searchQuery]);

  return (
    <aside
      className={cn(CAPSULE_PANE_CN, "h-full shrink-0 bg-nav-surface text-xs")}
      style={{ width: width ?? 240 }}
    >
      {/* Header — search input (与 AgentList 同款)。高度绑定
          --ui-list-header-h，与 harness / settings 的标题栏同高，
          三个列表胶囊的分割线才能横向对齐。 */}
      {/* `border-b` matches the other sidebar headers (SectionPane's title
          row, DocTreeSidebar's title row) so the search band is separated
          from the project list the same way everywhere. The search box
          itself already has a border, which is what made the missing rule
          read as "intentional" here. */}
      <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center border-b border-border-divider px-3">
        <div className="relative min-w-0 flex-1">
          <Search className="absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-text-tertiary " />
          <StyledInput
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={t("pm.searchPlaceholder")}
            aria-label={t("pm.searchPlaceholder")}
            className="rounded-md bg-input-bg pl-7 py-1.5 pr-2"
          />
        </div>
      </div>

      <PmSegmentTabs />

      {/* 项目列表 */}
      <OverlayScrollbar
        // `py-1` matches SectionPane's list container (and harness/settings,
        // which renders through it) — without it the pm rows sit flush
        // against the header hairline while every other capsule list has
        // the same 4px breathing room top and bottom.
        fill="flex"
        role="navigation"
        aria-label={t("pm.projectListAria")}
        className="px-1.5 py-1"
      >
        {filteredProjects.map((p) => {
          const active = selected?.id === p.id;
          const c = counts[p.id] ?? { total: 0, submitted: 0 };
          return (
            <SidebarEntityRow
              key={p.id}
              selected={active}
              onClick={() => selectProject(p.id)}
              ariaCurrent={active ? "page" : undefined}
              testId={`pm-project-row-${p.id}`}
              // 项目图标（custom / builtin / 默认兜底）。圆角正方形是项目/库的
              // 身份语法（正圆留给 bot 与用户），尺寸与 bots list 行一致。
              // active 时 ring 换白描边以在 accent 底上保持对比。
              avatar={
                <ProjectAvatar
                  project={p}
                  size={SIDEBAR_ROW_AVATAR_PX}
                  className={active ? "ring-white/40" : undefined}
                />
              }
              title={p.title}
              // 第二行 = 项目描述，与 bot 行的「最近会话标题」同位同尺寸；
              // 描述为空时行高由 `SIDEBAR_ROW_META_MIN_HEIGHT` 锁住。
              meta={p.description}
              // 计数徽章留在 name 行右侧（与 bot 行的在线圆点同位）：
              // 待审核数字色高亮，active 时用半透明白底维持对比度。
              trailing={
                c.total > 0 ? (
                  <span className="flex shrink-0 items-center gap-1">
                    {c.submitted > 0 && (
                      <span
                        className={cn(
                          "rounded-full px-1.5 font-medium text-[length:var(--ui-text-meta)]",
                          active
                            ? "bg-white/20 text-white"
                            : "bg-warning-surface-hover text-warning-quiet",
                        )}
                      >
                        {c.submitted}
                      </span>
                    )}
                    <span
                      className={cn(
                        "rounded-full px-1.5 text-[length:var(--ui-text-meta)]",
                        active
                          ? "bg-white/20 text-white"
                          : "bg-surface text-text-tertiary group-hover:bg-surface-hover ",
                      )}
                    >
                      {c.total}
                    </span>
                  </span>
                ) : null
              }
            />
          );
        })}

        {/* 空态：与 AgentList 一致的两条文案（无项目 / 无匹配） */}
        {!loadingProjects &&
          projects.length > 0 &&
          filteredProjects.length === 0 && (
            <div className="px-3 py-8 text-center text-xs text-text-tertiary ">
              {t("pm.noMatchingProjects")}
            </div>
          )}
      </OverlayScrollbar>

      {/* 离线时禁用写操作 — 紧贴列表底部，但仍在 + 按钮上方 */}
      {healthy === false && (
        <div className="border-t border-border-divider px-3 py-2 text-10 text-text-tertiary">
          {t("pm.offlineReadonlyHint")}
        </div>
      )}

      {/* 底部新建按钮（与 AgentList 同款：p-1.5 包住，hover:bg-[var(--color-accent)]/10） */}
      <div className="p-1.5">
        <button
          type="button"
          onClick={() => openCreate()}
          disabled={healthy === false}
          className="flex w-full items-center justify-center rounded-md px-0 py-[var(--ui-btn-py)] text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 focus-visible:bg-nav-control disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent "
          aria-label={t("pm.newProject")}
          title={t("pm.newProject")}
        >
          <Plus className="h-3.5 w-3.5" />
        </button>
      </div>

      {/* 新建项目对话框（图标 / 描述 / 成员 / 群主一步到位） */}
      {creating && <ProjectCreateDialog onClose={closeCreate} />}

      {/* 删除项目确认 */}
      <ConfirmDialog
        open={!!deleting}
        title={t("pm.deleteProjectTitle")}
        message={`${t("pm.deleteProjectDesc")} "${deleting?.title ?? ""}"?`}
        confirmLabel={t("common.delete")}
        destructive
        onConfirm={handleDelete}
        onCancel={() => setDeleting(null)}
      />
    </aside>
  );
}
