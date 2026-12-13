/**
 * ReviewQueue — doc 视图的「待审核更新请求」入口（设计 §5 PR 式审核流）。
 *
 * 形状：面包屑右侧的「图标 + 文字」按钮（`Inbox` + “审核”）。有待审核
 * 请求时按钮上挂一个红点 —— 它是「有事等你处理」的唯一提示，队列本身
 * 收进点击后弹出的浮层里。顶部不再常驻一条空条：pending 大多数时候是
 * 空的，那条空条却一直占着纵向空间。
 *
 * - 队列项：目标文档路径 + 提交者 + base_version + 时间；点击可打开目标
 *   文档对照内容；inline [批准]；[拒绝] → NoteDialog（可选原因）。
 * - approve 合并入库（doc version+1，服务端完成）；reject 保留原因。
 * - 浮层底部「刷新」重新拉 pending（Agent 新提交实时可见）。
 *
 * 轮询不在这里：`DocsView` 进入视图时 + 每 30s 拉一次 pending，这个组件
 * 只读 store —— 一个组件挂三处（库首页 / 库概览 / 文档），三份轮询就是
 * 三个定时器在打同一个端点。
 */

import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, Inbox, Loader2, RefreshCw, X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useDocRequestStore } from "../../stores/doc/requestStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useAgentStore } from "../../stores/agentStore";
import { useToast } from "../../components/common/ToastProvider";
import { cn } from "../../lib/utils";
import { DIALOG_SHEET_CLASS } from "../../lib/dialogChrome";
import { docTopBarAction, listRowHover } from "../../lib/ui-styles";
import { computeDropdownPlacement } from "../../lib/dropdownPosition";
import type { UpdateRequest } from "../../lib/doc-types";

/** 浮层宽度（px）。面板靠触发器左沿向右生长。 */
const PANEL_WIDTH = 380;

/** Map store error → toast copy (read after await; render-time `error` is stale). */
function reviewErrorMessage(t: (key: string) => string): string {
  const { error, errorCode } = useDocRequestStore.getState();
  if (errorCode === "version_conflict") return t("doc.reviewVersionConflict");
  return error ?? t("doc.reviewFailed");
}

/** 解析 instance_id → 显示名（meta.display_name ?? meta.name ?? id）。
 *  agentStore 按 instance_id（UUID, ADR-073）索引，而 `submitted_by`
 *  服务端就存的是 instance_id —— 键即查表 key。 */
function resolveAgentName(
  agents: Record<string, { meta?: { display_name?: string; name?: string } }>,
  id: string | null,
): string | null {
  if (!id) return null;
  const a = agents[id];
  if (!a?.meta) return id;
  return a.meta.display_name || a.meta.name || id;
}

export function ReviewQueue() {
  const { t } = useTranslation();
  const toast = useToast();
  const requests = useDocRequestStore((s) => s.requests);
  const loading = useDocRequestStore((s) => s.loading);
  const loadPending = useDocRequestStore((s) => s.loadPending);
  const approve = useDocRequestStore((s) => s.approve);
  const reject = useDocRequestStore((s) => s.reject);
  // ADR-073: `submitted_by` 在服务端存的是 instance_id（不是包 id），
  // UI 用 agentStore 解析为人类可读名。Store 未加载时 fallback 到原始
  // instance_id —— 至少保留可追溯性，不会显示空字符串。
  const agents = useAgentStore((s) => s.agents);
  const [open, setOpen] = useState(false);
  const [noteTarget, setNoteTarget] = useState<UpdateRequest | null>(null);
  const [note, setNote] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);

  const anchorRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);

  const pendingCount = requests.length;

  const handleApprove = async (req: UpdateRequest) => {
    setBusyId(req.request_id);
    const ok = await approve(req);
    setBusyId(null);
    if (ok) {
      // 若该文档正在编辑，把合并后的内容推到编辑器（无 dirty 时直接替换）
      const ed = useDocEditorStore.getState();
      if (ed.doc?.meta.doc_id === req.doc_id) {
        ed.applyMergedUpdate(req.doc_id, req.content, ed.doc.meta.version + 1);
      }
      toast.addToast({ type: "success", message: t("doc.reviewApproved", { name: req.path }) });
    } else {
      toast.addToast({ type: "error", message: reviewErrorMessage(t) });
    }
  };

  const handleRejectConfirm = async () => {
    if (!noteTarget) return;
    const req = noteTarget;
    setBusyId(req.request_id);
    const ok = await reject(req, note.trim() || undefined);
    setBusyId(null);
    setNoteTarget(null);
    setNote("");
    if (ok) {
      toast.addToast({ type: "success", message: t("doc.reviewRejected", { name: req.path }) });
    } else {
      toast.addToast({ type: "error", message: reviewErrorMessage(t) });
    }
  };

  const openTarget = (docId: string) => {
    void useDocEditorStore.getState().requestOpen(docId);
  };

  // ── 浮层定位 ──────────────────────────────────────────────
  // 面板 portal 到 body：它挂在 `CAPSULE_PANE_CN`（overflow-hidden）里面，
  // 绝对定位会被裁掉，fixed + portal 才不会被。
  useLayoutEffect(() => {
    if (!open) {
      setPos(null);
      return;
    }
    const measure = () => {
      const anchor = anchorRef.current;
      const panel = panelRef.current;
      if (!anchor || !panel) return;
      const r = anchor.getBoundingClientRect();
      const placement = computeDropdownPlacement({
        anchor: { left: r.left, right: r.right, top: r.top, bottom: r.bottom },
        menuWidth: panel.offsetWidth || PANEL_WIDTH,
        menuHeight: panel.offsetHeight,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
        direction: "down",
        // 触发器在面包屑右侧：面板从触发器左沿向右生长，放不下时才
        // 反向贴右沿（computeDropdownPlacement 自己兜底）。
        align: "left",
      });
      setPos({ top: placement.top, left: placement.left });
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const panel = panelRef.current;
    if (!panel) return;
    const ro = new ResizeObserver(() => measure());
    ro.observe(panel);
    return () => ro.disconnect();
  }, [open, requests.length]);

  // 打开后焦点进面板（面板是 portal 的，不 focus 的话 Tab 还停在触发器上，
  // 键盘用户要按很多下才进得去）。关闭时焦点回到触发器。
  useEffect(() => {
    if (!open) return;
    const panel = panelRef.current;
    const first = panel?.querySelector<HTMLElement>(
      "button:not([disabled]), [href], input, select, textarea",
    );
    (first ?? panel)?.focus();
  }, [open]);

  // 外点 / Escape 关闭。面板 portal 到 body，不是触发器的后代，所以外点
  // 判定必须同时看 trigger 和 panel 两个 ref。
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (panelRef.current?.contains(target)) return;
      if (anchorRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
        // Escape 关闭后焦点要回到触发器，否则键盘用户被丢回文档开头。
        anchorRef.current?.focus();
      }
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  // 批准 / 拒绝后，那一行会被移除，焦点随之掉回 body —— 键盘用户就"丢了"。
  // 这时把焦点收回面板本身（面板是 tabIndex=-1 的容器）。
  useEffect(() => {
    if (!open) return;
    const active = document.activeElement;
    if (active && active !== document.body) return;
    panelRef.current?.focus();
  }, [requests.length, open]);

  const pendingLabel = pendingCount > 0
    ? t("doc.reviewPendingN", { count: pendingCount })
    : t("doc.reviewEmpty");

  return (
    <>
      <button
        ref={anchorRef}
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-haspopup="dialog"
        title={pendingLabel}
        className={cn(
          "relative",
          docTopBarAction,
          open
            ? "bg-[var(--color-accent)]/10 text-text-secondary dark:bg-[var(--color-accent)]/15"
            : "text-text-tertiary hover:bg-[var(--color-accent)]/10 hover:text-text-secondary dark:hover:bg-[var(--color-accent)]/15",
        )}
      >
        <span className="relative inline-flex">
          <Inbox className="h-3.5 w-3.5" aria-hidden />
          {pendingCount > 0 && (
            // 红点是纯视觉提醒：可访问名（aria-label）已经带上了数量。
            <span
              className="absolute -right-1 -top-1 h-2 w-2 rounded-full bg-danger-solid"
              aria-hidden
            />
          )}
        </span>
        <span>{t("doc.reviewLabel")}</span>
        {pendingCount > 0 && (
          // 数量给读屏器（可见文案只有一个「审核」字）。红点是纯视觉的。
          <span className="sr-only">{pendingLabel}</span>
        )}
      </button>

      {open && typeof document !== "undefined" && createPortal(
        <div
          ref={panelRef}
          role="dialog"
          aria-label={t("doc.reviewEmpty")}
          tabIndex={-1}
          style={{
            top: pos?.top ?? -9999,
            left: pos?.left ?? -9999,
            width: PANEL_WIDTH,
            visibility: pos ? "visible" : "hidden",
          }}
          className="fixed z-[100] overflow-hidden rounded-md border border-border-outer bg-modal-surface shadow-xl"
        >
          <div className="flex items-center gap-2 border-b border-border-divider px-3 py-1.5 text-11 text-text-secondary">
            <Inbox className="h-3.5 w-3.5 shrink-0 text-text-tertiary" aria-hidden />
            <span className="flex-1 truncate font-medium">{pendingLabel}</span>
            <button
              type="button"
              onClick={() => void loadPending()}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary dark:hover:bg-[var(--color-accent)]/15"
            >
              <RefreshCw className={cn("h-3 w-3", loading && "animate-spin")} aria-hidden />
              {t("common.refresh")}
            </button>
          </div>

          <div className="max-h-64 overflow-y-auto px-1 py-1">
            {loading && requests.length === 0 && (
              <div className="flex items-center justify-center gap-2 py-3 text-text-tertiary">
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
              </div>
            )}
            {!loading && pendingCount === 0 && (
              <div className="px-2 py-2 text-11 text-text-tertiary">
                {t("doc.reviewQueueEmpty")}
              </div>
            )}
            {requests.map((req) => (
              <div
                key={req.request_id}
                className={cn("group flex items-center gap-2 rounded-md px-2 py-1.5", listRowHover)}
              >
                <button
                  type="button"
                  onClick={() => openTarget(req.doc_id)}
                  className="min-w-0 flex-1 text-left"
                  title={t("doc.reviewOpenDoc")}
                >
                  <div className="flex items-center gap-1.5 truncate text-xs text-text-secondary ">
                    <span className="truncate font-medium">{req.path}</span>
                    <span className="shrink-0 rounded bg-surface px-1 text-10 text-text-tertiary ">
                      base v{req.base_version}
                    </span>
                  </div>
                  <div className="truncate text-10 text-text-tertiary">
                    {resolveAgentName(agents, req.submitted_by) ?? req.submitted_by} ·{" "}
                    {new Date(req.created_at).toLocaleString()}
                  </div>
                </button>
                <div className="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    disabled={busyId === req.request_id}
                    onClick={() => void handleApprove(req)}
                    className="inline-flex items-center gap-0.5 rounded bg-ok-solid px-1.5 py-0.5 text-10 font-medium text-white hover:bg-ok-solid/90 disabled:opacity-40"
                  >
                    <Check className="h-2.5 w-2.5" aria-hidden />
                    {t("doc.approve")}
                  </button>
                  <button
                    type="button"
                    disabled={busyId === req.request_id}
                    onClick={() => {
                      setNoteTarget(req);
                      setNote("");
                    }}
                    className="inline-flex items-center gap-0.5 rounded border border-border-outer px-1.5 py-0.5 text-10 text-text-tertiary hover:bg-[var(--color-accent)]/10 disabled:opacity-40  dark:hover:bg-[var(--color-accent)]/15"
                  >
                    <X className="h-2.5 w-2.5" aria-hidden />
                    {t("doc.reject")}
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>,
        document.body,
      )}

      {/* ── 拒绝原因 dialog ───────────────────────────────── */}
      {noteTarget && (
        <div className="fixed inset-0 z-50 flex items-center justify-center">
          <div className="absolute inset-0 bg-black/40" onClick={() => setNoteTarget(null)} aria-hidden />
          <div
            role="dialog"
            aria-label={t("doc.reject")}
            className={cn(DIALOG_SHEET_CLASS, "w-full max-w-sm p-4")}
          >
            <h3 className="text-sm font-medium text-text">
              {t("doc.rejectTitle", { name: noteTarget.path })}
            </h3>
            <input
              autoFocus
              value={note}
              onChange={(e) => setNote(e.target.value)}
              placeholder={t("doc.rejectNotePlaceholder")}
              className="mt-2 w-full rounded-md border border-input-border bg-input-bg px-2 py-1.5 text-xs outline-none focus:border-[var(--color-accent)]"
            />
            <div className="mt-2 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setNoteTarget(null)}
                className="rounded-md border border-border-outer px-2 py-1 text-xs text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
              >
                {t("common.cancel")}
              </button>
              <button
                type="button"
                disabled={busyId === noteTarget.request_id}
                onClick={() => void handleRejectConfirm()}
                className="rounded-md bg-danger-solid px-2 py-1 text-xs font-medium text-white hover:bg-danger-solid disabled:opacity-40"
              >
                {t("doc.rejectConfirm")}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
