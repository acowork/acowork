/**
 * WorkflowSidebar — left list for workflows (peer of ProjectSidebar).
 */

import { useCallback, useMemo, useState } from "react";
import { Plus, Search } from "lucide-react";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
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
import { PmSegmentTabs } from "./PmSegmentTabs";
import type { PmWorkflow } from "../../lib/pm-types";

const STATUS_LABEL: Record<string, string> = {
  draft: "草稿",
  active: "启用",
  paused: "暂停",
  archived: "归档",
};

export function WorkflowSidebar({ width }: { width?: number }) {
  const workflows = usePmWorkflowStore((s) => s.workflows);
  const selected = usePmWorkflowStore((s) => s.selected);
  const counts = usePmWorkflowStore((s) => s.counts);
  const selectWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const deleteWorkflow = usePmWorkflowStore((s) => s.deleteWorkflow);
  const openCreate = usePmWorkflowStore((s) => s.openCreate);
  const creating = usePmWorkflowStore((s) => s.creating);
  const closeCreate = usePmWorkflowStore((s) => s.closeCreate);
  const createWorkflow = usePmWorkflowStore((s) => s.createWorkflow);
  const healthy = usePmHealthStore((s) => s.healthy);

  const [deleting, setDeleting] = useState<PmWorkflow | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [draftTitle, setDraftTitle] = useState("");

  const handleDelete = useCallback(async () => {
    if (!deleting) return;
    const ok = await deleteWorkflow(deleting.id);
    setDeleting(null);
    if (ok) showToast({ type: "success", message: "工作流已删除" });
  }, [deleting, deleteWorkflow]);

  const filtered = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return workflows;
    return workflows.filter(
      (w) =>
        w.title.toLowerCase().includes(q) ||
        (w.description || "").toLowerCase().includes(q),
    );
  }, [workflows, searchQuery]);

  const submitCreate = useCallback(async () => {
    const title = draftTitle.trim();
    if (!title) return;
    const created = await createWorkflow({ title });
    setDraftTitle("");
    closeCreate();
    if (created) showToast({ type: "success", message: "工作流已创建" });
  }, [draftTitle, createWorkflow, closeCreate]);

  return (
    <aside
      className={cn(CAPSULE_PANE_CN, "flex h-full shrink-0 flex-col bg-nav-surface text-xs")}
      style={{ width: width ?? 240 }}
    >
      <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center border-b border-border-divider px-3">
        <div className="relative min-w-0 flex-1">
          <Search className="absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-text-tertiary" />
          <StyledInput
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="搜索工作流…"
            aria-label="搜索工作流"
            className="rounded-md bg-input-bg py-1.5 pl-7 pr-2"
          />
        </div>
      </div>

      <PmSegmentTabs />

      <OverlayScrollbar
        fill="flex"
        role="navigation"
        aria-label="工作流列表"
        className="px-1.5 py-1"
      >
        {filtered.map((w) => {
          const active = selected?.id === w.id;
          const c = counts[w.id] ?? { total: 0, submitted: 0 };
          return (
            <SidebarEntityRow
              key={w.id}
              selected={active}
              onClick={() => selectWorkflow(w.id)}
              onContextMenu={(e) => {
                e.preventDefault();
                setDeleting(w);
              }}
              ariaCurrent={active ? "page" : undefined}
              avatar={
                <ProjectAvatar
                  project={w}
                  scope="workflow"
                  size={SIDEBAR_ROW_AVATAR_PX}
                  className={active ? "ring-white/40" : undefined}
                />
              }
              title={w.title}
              meta={w.description || STATUS_LABEL[w.status] || w.status}
              trailing={
                c.total > 0 ? (
                  <span className="tabular-nums text-[10px] text-text-tertiary">
                    {c.total}
                  </span>
                ) : (
                  <span className="text-[10px] text-text-tertiary">
                    {STATUS_LABEL[w.status] || w.status}
                  </span>
                )
              }
            />
          );
        })}
        {filtered.length === 0 && (
          <div className="px-3 py-6 text-center text-text-tertiary">暂无工作流</div>
        )}
      </OverlayScrollbar>

      <div className="shrink-0 border-t border-border-divider p-1.5">
        {creating ? (
          <div className="flex gap-1 px-1">
            <StyledInput
              autoFocus
              value={draftTitle}
              onChange={(e) => setDraftTitle(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void submitCreate();
                if (e.key === "Escape") {
                  setDraftTitle("");
                  closeCreate();
                }
              }}
              placeholder="工作流名称"
              className="min-w-0 flex-1 rounded-md py-1"
            />
            <button
              type="button"
              className="rounded-md bg-btn-solid px-2 text-[11px] text-white disabled:opacity-50"
              disabled={!draftTitle.trim() || !healthy}
              onClick={() => void submitCreate()}
            >
              创建
            </button>
          </div>
        ) : (
          <button
            type="button"
            disabled={!healthy}
            onClick={openCreate}
            className="flex w-full items-center justify-center gap-1 rounded-md p-1.5 text-text-secondary hover:bg-[var(--color-accent)]/10 disabled:opacity-50"
            title="新建工作流"
          >
            <Plus className="h-3.5 w-3.5" />
            <span>新建工作流</span>
          </button>
        )}
      </div>

      {deleting && (
        <ConfirmDialog
          open
          title="删除工作流"
          message={`确定删除「${deleting.title}」？画布定义会一并删除。`}
          confirmLabel="删除"
          destructive
          onConfirm={() => void handleDelete()}
          onCancel={() => setDeleting(null)}
        />
      )}
    </aside>
  );
}
