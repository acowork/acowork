/**
 * WorkflowRunView — run-mode canvas: history picker + node status from a run.
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import { Play, RefreshCw, Square } from "lucide-react";
import { OverlayScrollbar } from "../../../components/common/OverlayScrollbar";
import { showToast } from "../../../components/common/ToastProvider";
import { cn } from "../../../lib/utils";
import { log } from "../../../lib/logger";
import { mergeIfChanged } from "../../../lib/identityPatch";
import * as pmApi from "../../../lib/pm-api";
import type {
  PmWorkflow,
  PmWorkflowInstanceNode,
  PmWorkflowRun,
  PmWorkflowRunDetail,
  TaskStatus,
  WorkflowRunStatus,
} from "../../../lib/pm-types";

const NODE_W = 200;
const NODE_H = 72;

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

function statusByNode(detail: PmWorkflowRunDetail | null): Record<string, TaskStatus> {
  const out: Record<string, TaskStatus> = {};
  for (const t of detail?.tasks ?? []) out[t.node_id] = t.status;
  return out;
}

export function WorkflowRunView({ workflow }: { workflow: PmWorkflow }) {
  const [runs, setRuns] = useState<PmWorkflowRun[]>([]);
  const [selectedRid, setSelectedRid] = useState<string | null>(null);
  const [detail, setDetail] = useState<PmWorkflowRunDetail | null>(null);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(true);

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
  const byNode = useMemo(() => statusByNode(detail), [detail]);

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

  return (
    <div className="absolute inset-0 flex flex-col bg-chat-body">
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
            className="flex h-7 items-center gap-1 rounded-md border border-danger-border px-2 text-xs text-danger-text hover:bg-danger-surface disabled:opacity-50"
            onClick={() => void cancel()}
          >
            <Square className="h-3 w-3" />
            中止
          </button>
        ) : (
          <button
            type="button"
            disabled={busy || workflow.status !== "active"}
            className="flex h-7 items-center gap-1 rounded-md bg-ok-solid px-2.5 text-xs font-medium text-white hover:bg-ok disabled:opacity-50"
            title={workflow.status !== "active" ? "仅启用状态可开跑" : "手动开一轮"}
            onClick={() => void spawn()}
          >
            <Play className="h-3.5 w-3.5" />
            开跑
          </button>
        )}
      </div>

      {detail?.status === "skipped" ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 text-text-tertiary">
          <p className="text-sm text-text">跳过记录</p>
          <p className="max-w-md text-center text-[11px]">
            {detail.skip_reason || "上一轮未结束，本 tick 未开跑"}
          </p>
        </div>
      ) : (
        <div className="relative min-h-0 flex-1 overflow-hidden">
          <svg className="absolute inset-0 h-full w-full" aria-hidden>
            {edges.map((e) => {
              const from = nodes.find((n) => n.id === e.from);
              const to = nodes.find((n) => n.id === e.to);
              if (!from || !to) return null;
              const x1 = from.x + NODE_W;
              const y1 = from.y + NODE_H / 2;
              const x2 = to.x;
              const y2 = to.y + NODE_H / 2;
              const unlocked =
                byNode[e.from] === "done" ||
                byNode[e.from] === "submitted" ||
                byNode[e.from] === "cancelled";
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
            <RunNodeCard key={n.id} node={n} status={byNode[n.id]} />
          ))}
          {nodes.length === 0 && (
            <div className="absolute inset-0 flex items-center justify-center text-xs text-text-tertiary">
              本轮没有实例节点
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function RunNodeCard({
  node,
  status,
}: {
  node: PmWorkflowInstanceNode;
  status?: TaskStatus;
}) {
  const chip = status ? TASK_CHIP[status] : null;
  return (
    <div
      className="absolute rounded-[14px] bg-black/[0.06] text-text dark:bg-white/[0.09]"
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
        <div className="flex flex-wrap gap-1">
          {chip ? (
            <span className={cn("rounded-full px-1.5 py-0.5 text-[10px]", chip.className)}>
              {chip.label}
            </span>
          ) : (
            <span className="rounded-full bg-black/[0.06] px-1.5 py-0.5 text-[10px] text-text-tertiary dark:bg-white/10">
              未物化
            </span>
          )}
          <span className="rounded-full bg-black/[0.06] px-1.5 py-0.5 text-[10px] text-text-tertiary dark:bg-white/10">
            {node.approval === "human" ? "人审" : "自动"}
          </span>
        </div>
      </div>
    </div>
  );
}
