/**
 * WorkflowRunView — run-mode canvas: history picker + node status from a run.
 *
 * Nodes are read-only (definition coords). The canvas itself pans / zooms so
 * the graph is not clipped when the edit-mode palette is gone.
 */

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from "react";
import { Check, FileText, Play, RefreshCw, Square, X } from "lucide-react";
import { OverlayScrollbar } from "../../../components/common/OverlayScrollbar";
import { showToast } from "../../../components/common/ToastProvider";
import { useTranslation } from "../../../i18n/useTranslation";
import * as docApi from "../../../lib/doc-api";
import { docFileName, type DocMeta } from "../../../lib/doc-types";
import { createCoalesced } from "../../../lib/frameBudget";
import { cn } from "../../../lib/utils";
import { log } from "../../../lib/logger";
import { mergeIfChanged } from "../../../lib/identityPatch";
import {
  canViewExecSession,
  openTaskExecSession,
} from "../../../lib/pmTaskExecSession";
import * as pmApi from "../../../lib/pm-api";
import type {
  PmWorkflow,
  PmWorkflowEdge,
  PmWorkflowInstanceNode,
  PmWorkflowRun,
  PmWorkflowRunDetail,
  PmWorkflowRunTaskSummary,
  TaskStatus,
  WorkflowRunStatus,
} from "../../../lib/pm-types";
import { useDashboardStore } from "../../../stores/dashboardStore";
import { openDocInDocsView } from "../../../lib/docOpen";
import { useLayoutStore } from "../../../stores/layoutStore";
import { rememberLibraryForDoc } from "../../doc/docNav";
import {
  MemberAvatar,
  useResolvedMembers,
  type ResolvedMember,
} from "../pmMembers";
import { PmPopover } from "../pmPopover";
import { RejectDialog } from "../RejectDialog";

const NODE_W = 220;
const NODE_H = 108;
const MIN_SCALE = 0.35;
const MAX_SCALE = 2.5;
/** Auto-fit must not blow up a small graph past native size — only zoom out. */
const FIT_MAX_SCALE = 1;
const FIT_PAD = 48;

type Viewport = { x: number; y: number; scale: number };

const RUN_STATUS_LABEL: Record<WorkflowRunStatus, string> = {
  running: "进行中",
  succeeded: "成功",
  failed: "失败",
  cancelled: "已中止",
  skipped: "跳过",
};

const TASK_CHIP: Record<TaskStatus, { label: string; className: string }> = {
  pending: { label: "等待", className: "bg-surface-strong text-text-secondary" },
  in_progress: { label: "进行中", className: "bg-info-surface text-info" },
  submitted: { label: "待审", className: "bg-warning-surface text-warning-quiet" },
  done: { label: "完成", className: "bg-ok-surface text-ok" },
  rejected: { label: "驳回", className: "bg-danger-surface text-danger-text" },
  cancelled: { label: "取消", className: "bg-surface-strong text-text-tertiary" },
};

/**
 * Run-canvas status chip. Auto-approval nodes stay `submitted` after the
 * bot finishes (that status unlocks the downstream edge) — calling that
 * 「待审」is wrong; only human-gated `submitted` waits for a reviewer.
 */
export function runTaskChip(
  status: TaskStatus,
  approval: PmWorkflowInstanceNode["approval"],
): { label: string; className: string } {
  if (status === "submitted" && approval !== "human") {
    return TASK_CHIP.done;
  }
  return TASK_CHIP[status];
}

function taskByNode(
  detail: PmWorkflowRunDetail | null,
): Record<string, PmWorkflowRunTaskSummary> {
  const out: Record<string, PmWorkflowRunTaskSummary> = {};
  for (const t of detail?.tasks ?? []) out[t.node_id] = t;
  return out;
}

/** World-space AABB of instance nodes (for fit-to-view). */
export function nodeBounds(nodes: PmWorkflowInstanceNode[]): {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
} | null {
  if (nodes.length === 0) return null;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const n of nodes) {
    minX = Math.min(minX, n.x);
    minY = Math.min(minY, n.y);
    maxX = Math.max(maxX, n.x + NODE_W);
    maxY = Math.max(maxY, n.y + NODE_H);
  }
  return { minX, minY, maxX, maxY };
}

/** Center + scale the graph inside the canvas with padding. */
export function fitViewport(
  nodes: PmWorkflowInstanceNode[],
  cw: number,
  ch: number,
): Viewport {
  const b = nodeBounds(nodes);
  if (!b || cw <= 0 || ch <= 0) return { x: FIT_PAD, y: FIT_PAD, scale: 1 };
  const bw = Math.max(1, b.maxX - b.minX);
  const bh = Math.max(1, b.maxY - b.minY);
  const scale = Math.min(
    FIT_MAX_SCALE,
    Math.max(MIN_SCALE, Math.min((cw - FIT_PAD * 2) / bw, (ch - FIT_PAD * 2) / bh)),
  );
  return {
    scale,
    x: (cw - bw * scale) / 2 - b.minX * scale,
    y: (ch - bh * scale) / 2 - b.minY * scale,
  };
}

export function WorkflowRunView({ workflow }: { workflow: PmWorkflow }) {
  const [runs, setRuns] = useState<PmWorkflowRun[]>([]);
  const [selectedRid, setSelectedRid] = useState<string | null>(null);
  const [detail, setDetail] = useState<PmWorkflowRunDetail | null>(null);
  const [historyOpen, setHistoryOpen] = useState(false);
  /** Anchor element when the docs popover is open (null = closed). */
  const [docsAnchor, setDocsAnchor] = useState<HTMLElement | null>(null);
  const [docs, setDocs] = useState<DocMeta[]>([]);
  const [docsLoading, setDocsLoading] = useState(false);
  const [docsError, setDocsError] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  /** Popover grows with the longest name; never wider than this run panel. */
  const docsMaxWidth = docsAnchor
    ? Math.max(200, (rootRef.current?.clientWidth ?? 480) - 24)
    : undefined;
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(true);
  const { t } = useTranslation();

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const list = await pmApi.listWorkflowRuns(workflow.id);
      setRuns(list);
      const prefer =
        list.find((r) => r.id === selectedRid) ??
        list.find((r) => r.status === "running") ??
        list[0] ??
        null;
      const rid = prefer?.id ?? null;
      setSelectedRid(rid);
      if (rid) {
        const d = await pmApi.getWorkflowRun(workflow.id, rid);
        setDetail(d);
      } else {
        setDetail(null);
      }
    } catch (e) {
      log.warn("[pm:workflow] load runs failed:", e);
      showToast({
        type: "error",
        message: e instanceof Error ? e.message : "加载运行历史失败",
      });
    } finally {
      setLoading(false);
    }
  }, [workflow.id, selectedRid]);

  useEffect(() => {
    void refresh();
    // Only when workflow changes — avoid loop on selectedRid.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [workflow.id]);

  useEffect(() => {
    if (!selectedRid) {
      setDetail(null);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const d = await pmApi.getWorkflowRun(workflow.id, selectedRid);
        if (!cancelled) setDetail(d);
      } catch (e) {
        log.warn("[pm:workflow] get run failed:", e);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [workflow.id, selectedRid]);

  // Poll while a run is live.
  useEffect(() => {
    if (detail?.status !== "running") return;
    const t = setInterval(() => {
      void pmApi
        .getWorkflowRun(workflow.id, detail.id)
        // A poll that returns what we already show must not install a new
        // object: every status field here feeds memoized rows, and three
        // seconds of identical `setDetail` calls re-render the whole run view
        // for nothing (AGENTS.md, "Identity-preserving store updates").
        .then((d) => setDetail((prev) => (prev ? mergeIfChanged(prev, d) : d)))
        .catch(() => {});
    }, 3000);
    return () => clearInterval(t);
  }, [workflow.id, detail?.id, detail?.status]);

  const snapshot = detail?.definition_snapshot ?? workflow.definition;
  const nodes = snapshot.nodes ?? [];
  const edges = snapshot.edges ?? [];
  const byNode = useMemo(() => taskByNode(detail), [detail]);

  const spawn = async () => {
    setBusy(true);
    try {
      const run = await pmApi.spawnWorkflowRun(workflow.id);
      showToast({ type: "success", message: "已开跑" });
      setSelectedRid(run.id);
      await refresh();
    } catch (e) {
      showToast({
        type: "error",
        message: e instanceof Error ? e.message : "开跑失败",
      });
    } finally {
      setBusy(false);
    }
  };

  const cancel = async () => {
    if (!selectedRid) return;
    setBusy(true);
    try {
      await pmApi.cancelWorkflowRun(workflow.id, selectedRid);
      showToast({ type: "success", message: "已中止本轮" });
      await refresh();
    } catch (e) {
      showToast({
        type: "error",
        message: e instanceof Error ? e.message : "中止失败",
      });
    } finally {
      setBusy(false);
    }
  };

  const selectedLabel = detail
    ? `${RUN_STATUS_LABEL[detail.status]} · ${detail.id.slice(0, 10)}`
    : "无运行记录";

  const loadDocs = useCallback(async () => {
    setDocsLoading(true);
    setDocsError(null);
    try {
      const view = await docApi.getWorkflowDocs();
      const entry = view.workflows.find((w) => w.workflow_id === workflow.id);
      if (!entry) {
        setDocs([]);
        setDocsError(t("pm.workflowRunDocsMissing"));
        return;
      }
      const tree = await docApi.getTree(entry.dir.dir_id);
      setDocs(tree.files.filter((f) => !f.deleted));
    } catch (e) {
      log.warn("[pm:workflow] load docs failed:", e);
      setDocsError(e instanceof Error ? e.message : String(e));
      setDocs([]);
    } finally {
      setDocsLoading(false);
    }
  }, [workflow.id, t]);

  // Prefetch so the toolbar badge has a count before the panel opens.
  useEffect(() => {
    void loadDocs();
  }, [loadDocs]);

  const openDoc = useCallback((file: DocMeta) => {
    // Docs view reads `docEditorStore`, not the chat `fileEditorStore`.
    rememberLibraryForDoc(file.doc_id);
    void openDocInDocsView(file.doc_id);
    useLayoutStore.getState().requestNavView("docs");
    setDocsAnchor(null);
  }, []);

  const refreshSelectedRun = useCallback(async () => {
    if (!selectedRid) {
      await refresh();
      return;
    }
    try {
      const d = await pmApi.getWorkflowRun(workflow.id, selectedRid);
      setDetail((prev) => (prev ? mergeIfChanged(prev, d) : d));
    } catch (e) {
      log.warn("[pm:workflow] refresh run after review failed:", e);
    }
  }, [selectedRid, workflow.id, refresh]);

  return (
    <div ref={rootRef} className="absolute inset-0 flex flex-col bg-page-bg">
      <div className="flex shrink-0 items-center gap-2 border-b border-border-divider px-3 py-2">
        <div className="relative">
          <button
            type="button"
            className="rounded-md border border-border-outer bg-panel-block px-2.5 py-1 text-xs text-text hover:bg-[var(--color-accent)]/10"
            onClick={() => setHistoryOpen((o) => !o)}
          >
            历史 ▾ {selectedLabel}
          </button>
          {historyOpen && (
            <OverlayScrollbar
              maxHeight={256}
              containerClassName="absolute left-0 top-full z-20 mt-1 w-72 overflow-hidden rounded-lg border border-border-outer bg-modal-surface shadow-xl"
              className="p-1"
            >
              {runs.length === 0 ? (
                <div className="px-2 py-3 text-xs text-text-tertiary">还没有运行记录</div>
              ) : (
                runs.map((r) => (
                  <button
                    key={r.id}
                    type="button"
                    className={cn(
                      "block w-full rounded-md px-2 py-1.5 text-left text-xs",
                      r.id === selectedRid
                        ? "bg-[var(--color-accent)]/15 text-text"
                        : "text-text-secondary hover:bg-[var(--color-accent)]/10",
                    )}
                    onClick={() => {
                      setSelectedRid(r.id);
                      setHistoryOpen(false);
                    }}
                  >
                    <div className="font-medium">
                      {RUN_STATUS_LABEL[r.status]} · {r.id.slice(0, 12)}
                    </div>
                    <div className="text-[10px] text-text-tertiary">
                      {r.scheduled_for}
                      {r.status === "skipped" && r.skip_reason ? ` · ${r.skip_reason}` : ""}
                    </div>
                  </button>
                ))
              )}
            </OverlayScrollbar>
          )}
        </div>
        <div className="flex-1" />
        <button
          type="button"
          className={cn(
            "flex h-7 items-center gap-1 rounded-md border px-2 text-xs",
            docsAnchor
              ? "border-[var(--color-accent)]/40 bg-[var(--color-accent)]/15 text-text"
              : "border-border-outer text-text-secondary hover:bg-[var(--color-accent)]/10",
          )}
          onClick={(e) => {
            const el = e.currentTarget;
            setDocsAnchor((prev) => (prev ? null : el));
            if (!docsAnchor) void loadDocs();
          }}
          data-testid="workflow-run-docs-toggle"
        >
          <FileText className="h-3.5 w-3.5" />
          {t("pm.workflowRunDocs")}
          {docs.length > 0 ? (
            <span className={cn("ml-0.5", "rounded-full bg-surface-hover px-1.5 text-[10px] tabular-nums")}>
              {docs.length}
            </span>
          ) : null}
        </button>
        <button
          type="button"
          className="flex h-7 items-center gap-1 rounded-md border border-border-outer px-2 text-xs text-text-secondary hover:bg-[var(--color-accent)]/10"
          onClick={() => void refresh()}
          disabled={loading}
        >
          <RefreshCw className={cn("h-3.5 w-3.5", loading && "animate-spin")} />
          刷新
        </button>
        {detail?.status === "running" ? (
          <button
            type="button"
            disabled={busy}
            className="flex h-7 items-center gap-1 rounded-full bg-danger-solid px-2.5 text-xs font-medium text-white hover:brightness-95 disabled:opacity-50"
            onClick={() => void cancel()}
          >
            <Square className="h-3 w-3" />
            中止
          </button>
        ) : (
          <button
            type="button"
            disabled={busy || workflow.status !== "active"}
            className="flex h-7 items-center gap-1 rounded-full bg-ok-solid px-2.5 text-xs font-medium text-white hover:brightness-95 disabled:opacity-50"
            title={workflow.status !== "active" ? "仅启用状态可开跑" : "手动开一轮"}
            onClick={() => void spawn()}
          >
            <Play className="h-3.5 w-3.5" />
            开跑
          </button>
        )}
      </div>

      {docsAnchor ? (
        <PmPopover
          anchor={docsAnchor}
          onClose={() => setDocsAnchor(null)}
          maxWidth={docsMaxWidth}
          align="right"
        >
          <div data-testid="workflow-run-docs-panel" className="py-1">
            {docsLoading ? (
              <p className="px-3 py-2 text-[11px] text-text-tertiary">…</p>
            ) : docsError ? (
              <p className="px-3 py-2 text-[11px] text-danger-text">{docsError}</p>
            ) : docs.length === 0 ? (
              <p className="px-3 py-2 text-[11px] text-text-tertiary">
                {t("pm.workflowRunDocsEmpty")}
              </p>
            ) : (
              <OverlayScrollbar maxHeight={240}>
                <div className="w-max max-w-full">
                  {docs.map((file) => {
                    const name = docFileName(file);
                    return (
                      <button
                        key={file.doc_id}
                        type="button"
                        title={name}
                        className="flex max-w-full items-center gap-2 px-3 py-1.5 text-left text-xs text-text hover:bg-[var(--color-accent)]/10"
                        onClick={() => openDoc(file)}
                      >
                        <FileText
                          className="h-3.5 w-3.5 shrink-0 text-text-tertiary"
                          aria-hidden
                        />
                        <span className="min-w-0 truncate">{name}</span>
                      </button>
                    );
                  })}
                </div>
              </OverlayScrollbar>
            )}
          </div>
        </PmPopover>
      ) : null}

      {detail?.status === "skipped" ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 text-text-tertiary">
          <p className="text-sm text-text">跳过记录</p>
          <p className="max-w-md text-center text-[11px]">
            {detail.skip_reason || "上一轮未结束，本 tick 未开跑"}
          </p>
        </div>
      ) : (
        <RunCanvas
          workflowId={workflow.id}
          members={workflow.members}
          nodes={nodes}
          edges={edges}
          byNode={byNode}
          fitKey={`${workflow.id}:${selectedRid ?? "def"}:${nodes.length}`}
          onReviewed={() => void refreshSelectedRun()}
        />
      )}
    </div>
  );
}

function RunCanvas({
  workflowId,
  members,
  nodes,
  edges,
  byNode,
  fitKey,
  onReviewed,
}: {
  workflowId: string;
  members: PmWorkflow["members"];
  nodes: PmWorkflowInstanceNode[];
  edges: PmWorkflowEdge[];
  byNode: Record<string, PmWorkflowRunTaskSummary>;
  /** Re-fit when the run / definition identity changes — not on every poll. */
  fitKey: string;
  onReviewed: () => void;
}) {
  const resolved = useResolvedMembers(members);
  const memberById = useMemo(() => {
    const m = new Map<string, ResolvedMember>();
    for (const r of resolved) m.set(r.instance_id, r);
    return m;
  }, [resolved]);

  const canvasRef = useRef<HTMLDivElement>(null);
  const [vp, setVp] = useState<Viewport>({ x: FIT_PAD, y: FIT_PAD, scale: 1 });
  const vpRef = useRef(vp);
  vpRef.current = vp;

  const panRef = useRef<{ lastX: number; lastY: number } | null>(null);
  const [panning, setPanning] = useState(false);

  const commitVp = useMemo(
    () => createCoalesced((next: Viewport) => setVp(next)),
    [],
  );
  useEffect(() => () => commitVp.cancel(), [commitVp]);

  // Fit when the graph identity changes. One-shot ResizeObserver covers the
  // first paint when the canvas still had 0 size (sidebar collapse, etc.).
  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;

    const applyFit = () => {
      const cw = el.clientWidth;
      const ch = el.clientHeight;
      if (cw <= 0 || ch <= 0) return false;
      setVp(fitViewport(nodes, cw, ch));
      return true;
    };

    if (applyFit()) return;

    const ro = new ResizeObserver(() => {
      if (applyFit()) ro.disconnect();
    });
    ro.observe(el);
    return () => ro.disconnect();
    // nodes via fitKey — avoid re-fitting on equal poll snapshots.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fitKey]);

  useEffect(() => {
    const onMove = (e: PointerEvent) => {
      const pan = panRef.current;
      if (!pan) return;
      const dx = e.clientX - pan.lastX;
      const dy = e.clientY - pan.lastY;
      pan.lastX = e.clientX;
      pan.lastY = e.clientY;
      const cur = vpRef.current;
      commitVp.call({ x: cur.x + dx, y: cur.y + dy, scale: cur.scale });
    };
    const onUp = () => {
      if (!panRef.current) return;
      panRef.current = null;
      setPanning(false);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
  }, [commitVp]);

  const onCanvasPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement;
    if (target.closest("[data-wf-run-node]")) return;
    panRef.current = { lastX: e.clientX, lastY: e.clientY };
    setPanning(true);
  };

  const onWheel = (e: ReactWheelEvent<HTMLDivElement>) => {
    e.preventDefault();
    const rect = canvasRef.current?.getBoundingClientRect();
    if (!rect) return;
    const factor = e.deltaY < 0 ? 1.08 : 1 / 1.08;
    const v = vpRef.current;
    const nextScale = Math.min(MAX_SCALE, Math.max(MIN_SCALE, v.scale * factor));
    const wx = (e.clientX - rect.left - v.x) / v.scale;
    const wy = (e.clientY - rect.top - v.y) / v.scale;
    commitVp.call({
      scale: nextScale,
      x: e.clientX - rect.left - wx * nextScale,
      y: e.clientY - rect.top - wy * nextScale,
    });
  };

  const worldW = Math.max(800, ...nodes.map((n) => n.x + NODE_W + 80), 0);
  const worldH = Math.max(600, ...nodes.map((n) => n.y + NODE_H + 80), 0);

  return (
    <div
      ref={canvasRef}
      data-testid="workflow-run-canvas"
      className={cn(
        "relative min-h-0 flex-1 overflow-hidden",
        panning ? "cursor-grabbing" : "cursor-grab",
      )}
      style={{
        backgroundImage:
          "radial-gradient(circle at 1px 1px, color-mix(in srgb, var(--color-text) 7%, transparent) 1px, transparent 0)",
        backgroundSize: `${20 * vp.scale}px ${20 * vp.scale}px`,
        backgroundPosition: `${vp.x}px ${vp.y}px`,
      }}
      onPointerDown={onCanvasPointerDown}
      onWheel={onWheel}
    >
      <div
        className="absolute left-0 top-0 origin-top-left"
        style={{
          transform: `translate(${vp.x}px, ${vp.y}px) scale(${vp.scale})`,
        }}
      >
        <svg className="absolute left-0 top-0" width={worldW} height={worldH} aria-hidden>
          {edges.map((e) => {
            const from = nodes.find((n) => n.id === e.from);
            const to = nodes.find((n) => n.id === e.to);
            if (!from || !to) return null;
            const x1 = from.x + NODE_W;
            const y1 = from.y + NODE_H / 2;
            const x2 = to.x;
            const y2 = to.y + NODE_H / 2;
            const fromStatus = byNode[e.from]?.status;
            const unlocked =
              fromStatus === "done" ||
              fromStatus === "submitted" ||
              fromStatus === "cancelled";
            return (
              <path
                key={e.id}
                d={`M ${x1} ${y1} C ${x1 + 60} ${y1}, ${x2 - 60} ${y2}, ${x2} ${y2}`}
                fill="none"
                stroke={unlocked ? "#34d399" : "var(--color-border-strong)"}
                strokeWidth={2}
              />
            );
          })}
        </svg>
        {nodes.map((n) => (
          <RunNodeCard
            key={n.id}
            workflowId={workflowId}
            node={n}
            task={byNode[n.id]}
            member={
              (byNode[n.id]?.assignee ?? n.assignee)
                ? memberById.get((byNode[n.id]?.assignee ?? n.assignee)!)
                : undefined
            }
            onReviewed={onReviewed}
          />
        ))}
      </div>
      {nodes.length === 0 && (
        <div className="pointer-events-none absolute inset-0 flex items-center justify-center text-xs text-text-tertiary">
          本轮没有实例节点
        </div>
      )}
      <div className="pointer-events-none absolute bottom-3 right-3 rounded-md bg-surface-strong/80 px-2 py-1 text-[10px] text-text-tertiary">
        {Math.round(vp.scale * 100)}%
      </div>
    </div>
  );
}

function RunNodeCard({
  workflowId,
  node,
  task,
  member,
  onReviewed,
}: {
  workflowId: string;
  node: PmWorkflowInstanceNode;
  task?: PmWorkflowRunTaskSummary;
  member?: ResolvedMember;
  onReviewed: () => void;
}) {
  const { t } = useTranslation();
  const [openingExec, setOpeningExec] = useState(false);
  const [reviewing, setReviewing] = useState(false);
  const [rejecting, setRejecting] = useState(false);
  const status = task?.status;
  const chip = status ? runTaskChip(status, node.approval) : null;
  const assigneeId = task?.assignee ?? node.assignee ?? null;
  const showViewRun = !!task && canViewExecSession(task.status);
  // Human-gated nodes waiting for acceptance — approve here, don't bounce to 工作台.
  const showReview =
    !!task && task.status === "submitted" && node.approval === "human";

  const handleOpenExec = async (e: ReactMouseEvent) => {
    e.stopPropagation();
    if (!task || openingExec) return;
    setOpeningExec(true);
    try {
      const result = await openTaskExecSession(workflowId, task.task_id);
      if (result === "gone") {
        showToast({ type: "info", message: t("chatView.execSessionGone") });
      } else if (result === "not_found") {
        showToast({ type: "info", message: t("pm.review.execNotFound") });
      }
    } catch {
      showToast({ type: "error", message: t("pm.review.execNotFound") });
    } finally {
      setOpeningExec(false);
    }
  };

  const handleReview = async (approved: boolean, comment?: string) => {
    if (!task || reviewing) return;
    setReviewing(true);
    setRejecting(false);
    try {
      // Goes through dashboardStore so 工作台「待我审批」stays in sync.
      const ok = await useDashboardStore.getState().review(task.task_id, approved, comment);
      if (ok) onReviewed();
    } finally {
      setReviewing(false);
    }
  };

  return (
    // Same rule as the editor canvas: the node is the payload of the run
    // plane, so it floats on the shared card face instead of being a wash
    // punched into the grid.
    <div
      data-wf-run-node
      className="absolute rounded-[14px] bg-panel-inset text-text dark:bg-panel-block card-lift"
      style={{ left: node.x, top: node.y, width: NODE_W, minHeight: NODE_H }}
    >
      <div className="space-y-1.5 p-3">
        <div className="flex items-center gap-1.5">
          <span
            className="h-1.5 w-1.5 shrink-0 rounded-full"
            style={{ background: "var(--color-accent)" }}
            aria-hidden
          />
          <div className="truncate text-xs font-semibold text-text-primary">{node.title}</div>
        </div>
        <div className="flex min-w-0 items-center gap-1.5 text-[10px] text-text-tertiary">
          {member ? (
            <>
              <MemberAvatar member={member} size={14} />
              <span className="min-w-0 truncate">
                {member.displayName ?? member.instance_id}
              </span>
            </>
          ) : (
            <span className="min-w-0 truncate">
              {assigneeId ? assigneeId.slice(0, 8) : "未指派"}
            </span>
          )}
          {showViewRun && (
            <button
              type="button"
              disabled={openingExec}
              onClick={(e) => void handleOpenExec(e)}
              onPointerDown={(e) => e.stopPropagation()}
              className="ml-auto shrink-0 rounded-full px-1.5 py-0.5 text-[10px] font-medium text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:opacity-40 dark:hover:bg-[var(--color-accent)]/15"
            >
              ▶ {t("pm.review.openExec")}
            </button>
          )}
        </div>
        <div className="flex flex-wrap gap-1">
          {chip ? (
            <span className={cn("rounded-full px-1.5 py-0.5 text-[10px]", chip.className)}>
              {chip.label}
            </span>
          ) : (
            <span className="rounded-full bg-black/[0.06] px-1.5 py-0.5 text-[10px] text-text-tertiary dark:bg-white/10">
              未开始
            </span>
          )}
          <span className="rounded-full bg-black/[0.06] px-1.5 py-0.5 text-[10px] text-text-tertiary dark:bg-white/10">
            {node.approval === "human" ? "人审" : "自动"}
          </span>
        </div>
        {showReview && (
          <div
            className="flex items-center gap-1.5 border-t border-warning-border/40 pt-1.5"
            onPointerDown={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              disabled={reviewing}
              data-testid={`workflow-run-approve-${task.task_id}`}
              onClick={() => void handleReview(true)}
              className="inline-flex flex-1 items-center justify-center gap-1 rounded-full bg-accent-strong px-2 py-1 text-[10px] font-medium text-white hover:brightness-90 disabled:opacity-40"
            >
              <Check className="h-3 w-3" aria-hidden />
              {t("pm.approvalApprove")}
            </button>
            <button
              type="button"
              disabled={reviewing}
              data-testid={`workflow-run-reject-${task.task_id}`}
              onClick={() => setRejecting(true)}
              className="inline-flex flex-1 items-center justify-center gap-1 rounded-full bg-danger-solid px-2 py-1 text-[10px] font-medium text-white hover:brightness-95 disabled:opacity-40"
            >
              <X className="h-3 w-3" aria-hidden />
              {t("pm.approvalReject")}
            </button>
          </div>
        )}
      </div>
      <RejectDialog
        open={rejecting}
        taskTitle={task?.title ?? node.title}
        onCancel={() => setRejecting(false)}
        onConfirm={(reason) => void handleReview(false, reason)}
      />
    </div>
  );
}
