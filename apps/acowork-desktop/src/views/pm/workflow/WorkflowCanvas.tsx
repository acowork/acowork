/**
 * WorkflowCanvas — edit-mode definition canvas (design 36 §7.3).
 *
 * Left palette = shared node templates. Canvas holds instance nodes + edges.
 * Saves via PUT /workflows/{wid}/definition (debounced).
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
import { Pencil, Plus, Trash2 } from "lucide-react";
import { ConfirmDialog } from "../../../components/common/ConfirmDialog";
import { ContextMenu, useContextMenu } from "../../../components/common/ContextMenu";
import { OverlayScrollbar } from "../../../components/common/OverlayScrollbar";
import { showToast } from "../../../components/common/ToastProvider";
import { cn } from "../../../lib/utils";
import { interactiveHover } from "../../../lib/ui-styles";
import { log } from "../../../lib/logger";
import * as pmApi from "../../../lib/pm-api";
import type {
  PmNodeTemplate,
  PmWorkflow,
  PmWorkflowDefinition,
  PmWorkflowEdge,
  PmWorkflowInstanceNode,
} from "../../../lib/pm-types";
import { usePmWorkflowStore } from "../../../stores/pm/workflowStore";
import {
  MemberAvatar,
  useResolvedMembers,
  type ResolvedMember,
} from "../pmMembers";
import { TaskTypeIcon } from "../TaskTypeIcon";
import {
  WorkflowNodeEditor,
  type WorkflowNodeDraft,
  type WorkflowNodeEditorTarget,
} from "./WorkflowNodeEditor";

// ── Layout constants ─────────────────────────────────────────────────

const NODE_W = 200;
const NODE_H = 72;
const PORT_R = 6;
const SAVE_DEBOUNCE_MS = 600;
const MIN_SCALE = 0.35;
const MAX_SCALE = 2.5;
/** Top accent strip / palette dot — follows the app highlight, not a fixed blue. */
const NODE_ACCENT = "var(--color-accent)";

// ── Id helpers ───────────────────────────────────────────────────────

function hex8(): string {
  const bytes = new Uint8Array(4);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

export function newNodeId(): string {
  return `n-${hex8()}`;
}

export function newEdgeId(): string {
  return `e-${hex8()}`;
}

function defEqual(a: PmWorkflowDefinition, b: PmWorkflowDefinition): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function cloneDefinition(d: PmWorkflowDefinition): PmWorkflowDefinition {
  return {
    nodes: d.nodes.map((n) => ({ ...n })),
    edges: d.edges.map((e) => ({ ...e })),
  };
}

function templateToInstance(
  tpl: PmNodeTemplate,
  x: number,
  y: number,
): PmWorkflowInstanceNode {
  return {
    id: newNodeId(),
    template_id: tpl.id,
    x,
    y,
    title: tpl.title,
    description: tpl.description,
    type: tpl.type,
    priority: tpl.priority,
    assignee: tpl.default_assignee ?? null,
    approval: tpl.approval,
  };
}

// ── Geometry ─────────────────────────────────────────────────────────

type Viewport = { x: number; y: number; scale: number };

function screenToWorld(
  clientX: number,
  clientY: number,
  rect: DOMRect,
  vp: Viewport,
): { x: number; y: number } {
  return {
    x: (clientX - rect.left - vp.x) / vp.scale,
    y: (clientY - rect.top - vp.y) / vp.scale,
  };
}

function portWorld(
  node: PmWorkflowInstanceNode,
  side: "in" | "out",
): { x: number; y: number } {
  return {
    x: side === "in" ? node.x : node.x + NODE_W,
    y: node.y + NODE_H / 2,
  };
}

function bezierPath(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
): string {
  const dx = Math.max(40, Math.abs(x2 - x1) * 0.45);
  return `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
}

// ── Component ────────────────────────────────────────────────────────

type DragMode =
  | { kind: "pan"; lastX: number; lastY: number }
  | { kind: "node"; id: string; originX: number; originY: number; startNodeX: number; startNodeY: number }
  | {
      kind: "edge";
      fromId: string;
      x1: number;
      y1: number;
      curX: number;
      curY: number;
    }
  /** Pointer drag from the shared template palette onto the canvas.
   *  HTML5 DnD is unreliable in the Tauri WebView2 shell, so placement
   *  uses the same window-level pointer pipeline as pan / node / edge. */
  | {
      kind: "palette";
      template: PmNodeTemplate;
      originX: number;
      originY: number;
      clientX: number;
      clientY: number;
      /** Becomes true after a few px so a click / scroll does not place. */
      active: boolean;
    };

type Selection =
  | { kind: "node"; id: string }
  | { kind: "edge"; id: string }
  | null;

export function WorkflowCanvas({ workflow }: { workflow: PmWorkflow }) {
  const [templates, setTemplates] = useState<PmNodeTemplate[]>([]);
  const [templatesLoading, setTemplatesLoading] = useState(true);
  const [nodes, setNodes] = useState<PmWorkflowInstanceNode[]>(() =>
    cloneDefinition(workflow.definition).nodes,
  );
  const [edges, setEdges] = useState<PmWorkflowEdge[]>(() =>
    cloneDefinition(workflow.definition).edges,
  );
  const [vp, setVp] = useState<Viewport>({ x: 40, y: 40, scale: 1 });
  const [selection, setSelection] = useState<Selection>(null);
  const [drag, setDrag] = useState<DragMode | null>(null);
  const [editor, setEditor] = useState<WorkflowNodeEditorTarget | null>(null);
  const [confirmTemplate, setConfirmTemplate] = useState<PmNodeTemplate | null>(null);
  const nodeMenu = useContextMenu<{ id: string }>();
  const [saveState, setSaveState] = useState<"idle" | "dirty" | "saving" | "saved" | "error">(
    "idle",
  );

  const canvasRef = useRef<HTMLDivElement>(null);
  const skipNextSave = useRef(true);
  const saveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** True when the current node pointer gesture moved enough to count as a drag. */
  const nodeMovedRef = useRef(false);
  const dragRef = useRef<DragMode | null>(null);
  const vpRef = useRef(vp);
  vpRef.current = vp;
  dragRef.current = drag;

  const resolvedMembers = useResolvedMembers(workflow.members);
  const memberById = useMemo(() => {
    const m = new Map<string, ResolvedMember>();
    for (const r of resolvedMembers) m.set(r.instance_id, r);
    return m;
  }, [resolvedMembers]);

  // Sync local graph when switching workflows or when the store picks up a
  // newer server definition (e.g. agent MCP wrote nodes while the list still
  // held an empty canvas). `updated_at` is the cheap fingerprint; skipNextSave
  // keeps the debounce effect from echoing the sync back as a dirty PUT.
  useEffect(() => {
    const next = cloneDefinition(workflow.definition ?? { nodes: [], edges: [] });
    skipNextSave.current = true;
    setNodes(next.nodes);
    setEdges(next.edges);
    setSelection(null);
    setEditor(null);
    setSaveState("idle");
    setVp({ x: 40, y: 40, scale: 1 });
  }, [workflow.id, workflow.updated_at]);

  // Load shared templates once (and when remounting).
  useEffect(() => {
    let cancelled = false;
    setTemplatesLoading(true);
    void pmApi
      .listNodeTemplates()
      .then((list) => {
        if (!cancelled) setTemplates(list);
      })
      .catch((e) => {
        log.warn("[pm:workflow] listNodeTemplates failed:", e);
        if (!cancelled) {
          showToast({ type: "error", message: "加载节点库失败" });
        }
      })
      .finally(() => {
        if (!cancelled) setTemplatesLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const persistDefinition = useCallback(
    async (definition: PmWorkflowDefinition) => {
      setSaveState("saving");
      try {
        const saved = await pmApi.putWorkflowDefinition(workflow.id, definition);
        // Align local graph with the server echo so the debounce effect does
        // not treat normalization diffs as a new dirty write.
        skipNextSave.current = true;
        setNodes(saved.nodes.map((n) => ({ ...n })));
        setEdges(saved.edges.map((e) => ({ ...e })));
        // Refresh selected workflow in the store without a second definition write.
        usePmWorkflowStore.setState((s) => {
          const patch = (w: PmWorkflow): PmWorkflow =>
            w.id === workflow.id ? { ...w, definition: saved } : w;
          return {
            workflows: s.workflows.map(patch),
            selected: s.selected ? patch(s.selected) : s.selected,
          };
        });
        setSaveState("saved");
        window.setTimeout(() => {
          setSaveState((cur) => (cur === "saved" ? "idle" : cur));
        }, 1200);
      } catch (e) {
        log.warn("[pm:workflow] putWorkflowDefinition failed:", e);
        setSaveState("error");
        showToast({
          type: "error",
          message: e instanceof Error ? e.message : "保存画布失败",
        });
      }
    },
    [workflow.id],
  );

  // Debounced save on graph changes.
  useEffect(() => {
    if (skipNextSave.current) {
      skipNextSave.current = false;
      return;
    }
    const next: PmWorkflowDefinition = { nodes, edges };
    const baseline = workflow.definition ?? { nodes: [], edges: [] };
    if (defEqual(next, baseline)) {
      setSaveState("idle");
      return;
    }
    setSaveState("dirty");
    if (saveTimer.current) clearTimeout(saveTimer.current);
    saveTimer.current = setTimeout(() => {
      void persistDefinition(next);
    }, SAVE_DEBOUNCE_MS);
    return () => {
      if (saveTimer.current) clearTimeout(saveTimer.current);
    };
  }, [nodes, edges, workflow.definition, persistDefinition]);

  const addInstanceFromTemplate = useCallback(
    (tpl: PmNodeTemplate, worldX?: number, worldY?: number) => {
      const x =
        worldX ??
        (-vp.x + (canvasRef.current?.clientWidth ?? 600) / 2) / vp.scale -
          NODE_W / 2;
      const y =
        worldY ??
        (-vp.y + (canvasRef.current?.clientHeight ?? 400) / 2) / vp.scale -
          NODE_H / 2;
      const node = templateToInstance(tpl, Math.round(x), Math.round(y));
      setNodes((prev) => [...prev, node]);
      setSelection({ kind: "node", id: node.id });
    },
    [vp],
  );

  const createTemplate = useCallback(async () => {
    try {
      const created = await pmApi.createNodeTemplate({
        title: "新节点",
        type: "task",
        priority: "normal",
        approval: "auto",
      });
      setTemplates((prev) => [...prev, created]);
      setEditor({ kind: "template", template: created });
    } catch (e) {
      log.warn("[pm:workflow] createNodeTemplate failed:", e);
      showToast({
        type: "error",
        message: e instanceof Error ? e.message : "创建模板失败",
      });
    }
  }, []);

  /** Single node-removal path: canvas keyboard delete, context menu and the
   *  editor footer all drop the card plus its edges here. */
  const removeNode = useCallback((id: string) => {
    setNodes((prev) => prev.filter((n) => n.id !== id));
    setEdges((prev) => prev.filter((e) => e.from !== id && e.to !== id));
    setSelection((cur) => (cur?.kind === "node" && cur.id === id ? null : cur));
    setEditor((cur) =>
      cur?.kind === "instance" && cur.node.id === id ? null : cur,
    );
  }, []);

  const deleteSelection = useCallback(() => {
    if (!selection) return;
    if (selection.kind === "node") {
      removeNode(selection.id);
      return;
    }
    const id = selection.id;
    setEdges((prev) => prev.filter((e) => e.id !== id));
    setSelection(null);
  }, [selection, removeNode]);

  // Keyboard: Delete / Backspace removes selection (ignore when typing in inputs).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Delete" && e.key !== "Backspace") return;
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
      if ((e.target as HTMLElement | null)?.isContentEditable) return;
      if (editor) return;
      if (!selection) return;
      e.preventDefault();
      deleteSelection();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selection, editor, deleteSelection]);

  // Window-level move/up so node/edge drags keep tracking after the pointer
  // leaves the original hit target. dragRef avoids re-binding every frame.
  useEffect(() => {
    const onMove = (e: PointerEvent) => {
      const d = dragRef.current;
      if (!d) return;
      const scale = vpRef.current.scale;
      if (d.kind === "pan") {
        const dx = e.clientX - d.lastX;
        const dy = e.clientY - d.lastY;
        setVp((v) => ({ ...v, x: v.x + dx, y: v.y + dy }));
        const next: DragMode = { kind: "pan", lastX: e.clientX, lastY: e.clientY };
        dragRef.current = next;
        setDrag(next);
        return;
      }
      if (d.kind === "node") {
        const dx = (e.clientX - d.originX) / scale;
        const dy = (e.clientY - d.originY) / scale;
        if (Math.abs(dx) > 2 || Math.abs(dy) > 2) nodeMovedRef.current = true;
        const nx = Math.round(d.startNodeX + dx);
        const ny = Math.round(d.startNodeY + dy);
        setNodes((prev) =>
          prev.map((n) => (n.id === d.id ? { ...n, x: nx, y: ny } : n)),
        );
        return;
      }
      if (d.kind === "edge") {
        const rect = canvasRef.current?.getBoundingClientRect();
        if (!rect) return;
        const world = screenToWorld(e.clientX, e.clientY, rect, vpRef.current);
        const next: DragMode = { ...d, curX: world.x, curY: world.y };
        dragRef.current = next;
        setDrag(next);
        return;
      }
      if (d.kind === "palette") {
        const dx = e.clientX - d.originX;
        const dy = e.clientY - d.originY;
        const active = d.active || Math.hypot(dx, dy) > 6;
        const next: DragMode = {
          ...d,
          clientX: e.clientX,
          clientY: e.clientY,
          active,
        };
        dragRef.current = next;
        setDrag(next);
      }
    };

    const onUp = (e: PointerEvent) => {
      const d = dragRef.current;
      if (!d) return;
      if (d.kind === "edge") {
        const el = document.elementFromPoint(
          e.clientX,
          e.clientY,
        ) as HTMLElement | null;
        const port = el?.closest(
          "[data-wf-port='in']",
        ) as HTMLElement | null;
        const toId = port?.getAttribute("data-wf-node-id");
        if (toId && toId !== d.fromId) {
          setEdges((prev) => {
            if (prev.some((ed) => ed.from === d.fromId && ed.to === toId)) {
              return prev;
            }
            return [...prev, { id: newEdgeId(), from: d.fromId, to: toId }];
          });
        }
      }
      if (d.kind === "palette" && d.active) {
        const rect = canvasRef.current?.getBoundingClientRect();
        if (
          rect &&
          e.clientX >= rect.left &&
          e.clientX <= rect.right &&
          e.clientY >= rect.top &&
          e.clientY <= rect.bottom
        ) {
          const world = screenToWorld(e.clientX, e.clientY, rect, vpRef.current);
          const node = templateToInstance(
            d.template,
            Math.round(world.x - NODE_W / 2),
            Math.round(world.y - NODE_H / 2),
          );
          setNodes((prev) => [...prev, node]);
          setSelection({ kind: "node", id: node.id });
        }
      }
      dragRef.current = null;
      setDrag(null);
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
  }, []);

  // ── Pointer handlers ─────────────────────────────────────────────

  const beginDrag = (mode: DragMode) => {
    dragRef.current = mode;
    setDrag(mode);
  };

  const onCanvasPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    // Blank area only — node/port handlers stopPropagation.
    const target = e.target as HTMLElement;
    if (target.closest("[data-wf-node]") || target.closest("[data-wf-port]")) {
      return;
    }
    if (target.closest("[data-wf-edge]")) return;
    setSelection(null);
    beginDrag({ kind: "pan", lastX: e.clientX, lastY: e.clientY });
  };

  const onWheel = (e: ReactWheelEvent<HTMLDivElement>) => {
    e.preventDefault();
    const rect = canvasRef.current?.getBoundingClientRect();
    if (!rect) return;
    const factor = e.deltaY < 0 ? 1.08 : 1 / 1.08;
    setVp((v) => {
      const nextScale = Math.min(MAX_SCALE, Math.max(MIN_SCALE, v.scale * factor));
      const wx = (e.clientX - rect.left - v.x) / v.scale;
      const wy = (e.clientY - rect.top - v.y) / v.scale;
      return {
        scale: nextScale,
        x: e.clientX - rect.left - wx * nextScale,
        y: e.clientY - rect.top - wy * nextScale,
      };
    });
  };

  const onNodePointerDown = (
    e: ReactPointerEvent,
    node: PmWorkflowInstanceNode,
  ) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    nodeMovedRef.current = false;
    setSelection({ kind: "node", id: node.id });
    beginDrag({
      kind: "node",
      id: node.id,
      originX: e.clientX,
      originY: e.clientY,
      startNodeX: node.x,
      startNodeY: node.y,
    });
  };

  const onNodeClick = (
    e: ReactMouseEvent,
    node: PmWorkflowInstanceNode,
  ) => {
    e.stopPropagation();
    // Ignore after a drag (moved more than a few px).
    if (nodeMovedRef.current) return;
    setSelection({ kind: "node", id: node.id });
    setEditor({ kind: "instance", node });
  };

  const onOutPortDown = (
    e: ReactPointerEvent,
    node: PmWorkflowInstanceNode,
  ) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    e.preventDefault();
    const p = portWorld(node, "out");
    beginDrag({
      kind: "edge",
      fromId: node.id,
      x1: p.x,
      y1: p.y,
      curX: p.x,
      curY: p.y,
    });
    setSelection({ kind: "node", id: node.id });
  };

  const onPalettePointerDown = (
    e: ReactPointerEvent<HTMLDivElement>,
    tpl: PmNodeTemplate,
  ) => {
    if (e.button !== 0) return;
    // Pencil / other controls keep their own click; don't start a place gesture.
    if ((e.target as HTMLElement).closest("button")) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    beginDrag({
      kind: "palette",
      template: tpl,
      originX: e.clientX,
      originY: e.clientY,
      clientX: e.clientX,
      clientY: e.clientY,
      active: false,
    });
  };

  // ── Editor callbacks ─────────────────────────────────────────────

  const saveEditor = async (draft: WorkflowNodeDraft) => {
    if (!editor) return;
    if (editor.kind === "instance") {
      const id = editor.node.id;
      setNodes((prev) =>
        prev.map((n) =>
          n.id === id
            ? {
                ...n,
                title: draft.title,
                description: draft.description,
                type: draft.type,
                priority: draft.priority,
                assignee: draft.assignee || null,
                approval: draft.approval,
              }
            : n,
        ),
      );
      return;
    }
    const id = editor.template.id;
    const updated = await pmApi.updateNodeTemplate(id, {
      title: draft.title,
      description: draft.description,
      type: draft.type,
      priority: draft.priority,
      default_assignee: draft.assignee || null,
      approval: draft.approval,
    });
    setTemplates((prev) => prev.map((t) => (t.id === id ? updated : t)));
  };

  const deleteTemplate = useCallback(async (tpl: PmNodeTemplate) => {
    try {
      await pmApi.deleteNodeTemplate(tpl.id);
      setTemplates((prev) => prev.filter((t) => t.id !== tpl.id));
      // Close the editor if it was opened on the template just removed.
      setEditor((cur) =>
        cur?.kind === "template" && cur.template.id === tpl.id ? null : cur,
      );
    } catch (e) {
      log.warn("[pm:workflow] deleteNodeTemplate failed:", e);
      showToast({
        type: "error",
        message: e instanceof Error ? e.message : "删除模板失败",
      });
    }
  }, []);

  const deleteEditorTarget = async () => {
    if (!editor) return;
    if (editor.kind === "instance") {
      removeNode(editor.node.id);
      return;
    }
    await deleteTemplate(editor.template);
  };

  const nodesById = useMemo(() => {
    const m = new Map<string, PmWorkflowInstanceNode>();
    for (const n of nodes) m.set(n.id, n);
    return m;
  }, [nodes]);

  const saveLabel =
    saveState === "saving"
      ? "保存中…"
      : saveState === "dirty"
        ? "未保存"
        : saveState === "saved"
          ? "已保存"
          : saveState === "error"
            ? "保存失败"
            : "";

  return (
    <div className="absolute inset-0 flex bg-page-bg">
      {/* ── Shared template palette ──────────────────────────────── */}
      <aside className="flex h-full w-52 shrink-0 flex-col border-r border-black/[0.04] bg-page-bg dark:border-white/[0.06]">
        <div className="flex shrink-0 items-center gap-1 px-3 py-2.5">
          <span className="min-w-0 flex-1 truncate text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">
            节点库
          </span>
          <button
            type="button"
            className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
            onClick={() => void createTemplate()}
            aria-label="新建共享节点模板"
            title="新建共享节点模板"
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
        </div>
        <OverlayScrollbar fill="flex" className="px-2 pb-2" aria-label="节点模板">
          {templatesLoading && (
            <p className="px-2 py-4 text-center text-[11px] text-text-tertiary">加载中…</p>
          )}
          {!templatesLoading && templates.length === 0 && (
            <p className="px-2 py-4 text-center text-[11px] text-text-tertiary">
              暂无模板，点右上角 + 新建
            </p>
          )}
          {templates.map((tpl) => {
            // 第二行与画布节点同义：有默认指派人就显示指派人，否则显示审批方式。
            const assignee = tpl.default_assignee
              ? memberById.get(tpl.default_assignee)
              : null;
            return (
            <div
              key={tpl.id}
              onPointerDown={(e) => onPalettePointerDown(e, tpl)}
              onDoubleClick={() => addInstanceFromTemplate(tpl)}
              className={cn(
                // The palette rows are the objects you drop onto the canvas, so
                // they wear the SAME face as a canvas node (100 + lift) on the
                // SAME plane (page-bg 96) — the rail is a pane of the editor,
                // not a second copy of the app nav (92), which is why it must
                // not use `right-panel`.
                "group mb-1.5 flex cursor-grab items-start gap-1.5 overflow-hidden rounded-[14px] bg-panel-inset dark:bg-panel-block card-lift px-2 py-1.5 transition-colors active:cursor-grabbing",
                interactiveHover,
              )}
              title="拖入画布或双击添加；用右侧图标编辑 / 删除模板"
            >
              <span
                className="mt-1.5 h-1.5 w-1.5 shrink-0 rounded-full"
                style={{ background: NODE_ACCENT }}
              />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1">
                  <TaskTypeIcon type={tpl.type} className="text-[10px]" />
                  <span className="truncate text-[11px] font-medium text-text-primary">
                    {tpl.title}
                  </span>
                </div>
                <div className="mt-0.5 flex items-center gap-1 text-[10px] text-text-tertiary">
                  {assignee && <MemberAvatar member={assignee} size={14} />}
                  <span className="truncate">
                    {assignee
                      ? (assignee.displayName ?? assignee.instance_id)
                      : "自动审批"}
                  </span>
                </div>
              </div>
              <button
                type="button"
                className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-text-tertiary opacity-0 transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text focus-visible:opacity-100 group-hover:opacity-100 dark:hover:bg-[var(--color-accent)]/15"
                title="编辑模板"
                aria-label="编辑模板"
                onClick={(e) => {
                  e.stopPropagation();
                  setEditor({ kind: "template", template: tpl });
                }}
              >
                <Pencil className="h-3 w-3" />
              </button>
              <button
                type="button"
                className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-text-tertiary opacity-0 transition-colors hover:bg-danger-icon/10 hover:text-danger-icon focus-visible:opacity-100 group-hover:opacity-100"
                title="删除模板"
                aria-label="删除模板"
                onClick={(e) => {
                  e.stopPropagation();
                  setConfirmTemplate(tpl);
                }}
              >
                <Trash2 className="h-3 w-3" />
              </button>
            </div>
            );
          })}
        </OverlayScrollbar>
      </aside>

      {/* ── Canvas ───────────────────────────────────────────────── */}
      <div className="relative min-w-0 flex-1">
        <div
          ref={canvasRef}
          className={cn(
            "absolute inset-0 overflow-hidden",
            drag?.kind === "palette" && drag.active
              ? "cursor-copy"
              : "cursor-grab active:cursor-grabbing",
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
            <svg
              className="absolute left-0 top-0"
              width={Math.max(
                800,
                ...nodes.map((n) => n.x + NODE_W + 80),
                ...(drag?.kind === "edge" ? [drag.curX + 40] : []),
              )}
              height={Math.max(
                600,
                ...nodes.map((n) => n.y + NODE_H + 80),
                ...(drag?.kind === "edge" ? [drag.curY + 40] : []),
              )}
            >
              <defs>
                <marker
                  id="wf-arrow"
                  viewBox="0 0 10 10"
                  refX="9"
                  refY="5"
                  markerWidth="6"
                  markerHeight="6"
                  orient="auto-start-reverse"
                >
                  <path d="M 0 0 L 10 5 L 0 10 z" fill="var(--color-accent)" />
                </marker>
              </defs>
              {edges.map((edge) => {
                const from = nodesById.get(edge.from);
                const to = nodesById.get(edge.to);
                if (!from || !to) return null;
                const a = portWorld(from, "out");
                const b = portWorld(to, "in");
                const selected = selection?.kind === "edge" && selection.id === edge.id;
                return (
                  <path
                    key={edge.id}
                    data-wf-edge={edge.id}
                    d={bezierPath(a.x, a.y, b.x, b.y)}
                    fill="none"
                    stroke={selected ? "var(--color-text)" : "var(--color-accent)"}
                    strokeWidth={selected ? 2.5 : 2}
                    markerEnd="url(#wf-arrow)"
                    className="pointer-events-stroke cursor-pointer"
                    style={{ pointerEvents: "stroke" }}
                    onPointerDown={(ev) => {
                      ev.stopPropagation();
                      setSelection({ kind: "edge", id: edge.id });
                    }}
                  />
                );
              })}
              {drag?.kind === "edge" && (
                <path
                  d={bezierPath(drag.x1, drag.y1, drag.curX, drag.curY)}
                  fill="none"
                  stroke="var(--color-accent)"
                  strokeWidth={2}
                  strokeDasharray="6 4"
                  opacity={0.8}
                />
              )}
            </svg>

            {nodes.map((node) => {
              const selected =
                selection?.kind === "node" && selection.id === node.id;
              const assignee = node.assignee
                ? memberById.get(node.assignee)
                : null;
              return (
                <div
                  key={node.id}
                  data-wf-node={node.id}
                  className={cn(
                    // No overflow-hidden on the card: ports must sit half outside
                    // as full rings. Clip only the inner face.
                    // The node IS the canvas payload, so it floats: the plane
                    // under it is `page-bg` (96%) and a translucent wash over it
                    // read as a well, not a card. Same face as the home cards
                    // (`cardSurface` rungs), one fill, no hairline shell.
                    "absolute flex flex-col select-none rounded-[14px] bg-panel-inset dark:bg-panel-block card-lift",
                    selected
                      ? "ring-2 ring-[var(--color-accent)]/60"
                      : // The face is already the top rung — hover cannot rise
                        // further, so it previews the selection ring instead.
                        "hover:ring-2 hover:ring-[var(--color-accent)]/30",
                  )}
                  style={{
                    left: node.x,
                    top: node.y,
                    width: NODE_W,
                    height: NODE_H,
                  }}
                  onPointerDown={(e) => onNodePointerDown(e, node)}
                  onClick={(e) => onNodeClick(e, node)}
                  onContextMenu={(e) => {
                    setSelection({ kind: "node", id: node.id });
                    nodeMenu.openAt(e, { id: node.id });
                  }}
                >
                  <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-[inherit]">
                    <div className="relative flex min-h-0 min-w-0 flex-1 flex-col justify-center px-3 py-2">
                      <div className="flex items-center gap-1.5">
                        <span
                          className="h-1.5 w-1.5 shrink-0 rounded-full"
                          style={{ background: NODE_ACCENT }}
                          aria-hidden
                        />
                        <TaskTypeIcon type={node.type} className="text-[11px]" />
                        <span className="truncate text-xs font-medium text-text-primary">
                          {node.title}
                        </span>
                      </div>
                      <div className="mt-1.5 flex items-center gap-1.5 text-[10px] text-text-tertiary">
                        {assignee ? (
                          <>
                            <MemberAvatar member={assignee} size={14} />
                            <span className="truncate">
                              {assignee.displayName ?? assignee.instance_id}
                            </span>
                          </>
                        ) : (
                          <span className="truncate">未指派</span>
                        )}
                        <span className="ml-auto shrink-0 rounded-full bg-black/[0.06] px-1.5 py-0.5 text-[9px] font-medium uppercase tracking-wide text-text-tertiary dark:bg-white/10">
                          {node.approval === "human" ? "审" : "自"}
                        </span>
                      </div>
                    </div>
                  </div>

                  {/* Hollow ring ports — soft fill matches node surface. */}
                  <button
                    type="button"
                    data-wf-port="in"
                    data-wf-node-id={node.id}
                    className="absolute left-0 top-1/2 z-10 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-border-strong bg-panel-inset dark:bg-panel-block hover:border-[var(--color-accent)] hover:bg-[var(--color-accent)]"
                    style={{ width: PORT_R * 2, height: PORT_R * 2 }}
                    title="输入桩"
                    onPointerDown={(e) => e.stopPropagation()}
                    onClick={(e) => e.stopPropagation()}
                  />
                  <button
                    type="button"
                    data-wf-port="out"
                    data-wf-node-id={node.id}
                    className="absolute right-0 top-1/2 z-10 -translate-y-1/2 translate-x-1/2 rounded-full border-2 border-border-strong bg-panel-inset dark:bg-panel-block hover:border-[var(--color-accent)] hover:bg-[var(--color-accent)]"
                    style={{ width: PORT_R * 2, height: PORT_R * 2 }}
                    title="拖出连线"
                    onPointerDown={(e) => onOutPortDown(e, node)}
                    onClick={(e) => e.stopPropagation()}
                  />
                </div>
              );
            })}
          </div>
        </div>

        {nodes.length === 0 && (
          <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
            <p className="max-w-xs text-center text-[12px] leading-relaxed text-text-tertiary">
              从左侧节点库拖入或双击添加实例节点；从右侧桩点拖到左侧桩点连线
            </p>
          </div>
        )}

        {saveLabel && (
          <div
            className={cn(
              "pointer-events-none absolute bottom-3 right-3 rounded-md px-2 py-1 text-[10px]",
              saveState === "error"
                ? "bg-danger-icon/20 text-danger-icon"
                : "bg-surface-strong/80 text-text-tertiary",
            )}
          >
            {saveLabel}
          </div>
        )}
      </div>

      {drag?.kind === "palette" && drag.active && (
        <div
          className="pointer-events-none fixed z-50 w-[200px] overflow-hidden rounded-[14px] bg-panel-inset opacity-95 ring-2 ring-[var(--color-accent)]/50 dark:bg-panel-block card-lift"
          style={{ left: drag.clientX + 12, top: drag.clientY + 12 }}
        >
          <div className="px-3 py-2">
            <div className="flex items-center gap-1.5">
              <span
                className="h-1.5 w-1.5 shrink-0 rounded-full"
                style={{ background: NODE_ACCENT }}
                aria-hidden
              />
              <div className="truncate text-xs font-medium text-text-primary">
                {drag.template.title}
              </div>
            </div>
            <div className="mt-1 text-[10px] text-text-tertiary">放到画布松手</div>
          </div>
        </div>
      )}

      {/* 画布节点右键菜单：编辑 / 删除（与键盘 Delete 同一删除路径） */}
      <ContextMenu
        isOpen={nodeMenu.isOpen}
        menuProps={nodeMenu.menuProps}
        items={[
          {
            key: "edit",
            label: "编辑",
            icon: <Pencil className="h-3 w-3" aria-hidden />,
            onClick: ({ payload }) => {
              const node = payload && nodesById.get(payload.id);
              if (node) setEditor({ kind: "instance", node });
            },
          },
          {
            key: "delete",
            label: "删除",
            variant: "danger",
            icon: <Trash2 className="h-3 w-3" aria-hidden />,
            onClick: ({ payload }) => {
              if (payload) removeNode(payload.id);
            },
          },
        ]}
        payload={nodeMenu.payload}
        selectionAtOpen={nodeMenu.selectionAtOpen}
        onClose={nodeMenu.close}
      />

      <ConfirmDialog
        open={confirmTemplate !== null}
        title="删除节点模板"
        message={`确定删除模板「${confirmTemplate?.title ?? ""}」？已放入画布的实例节点会保留已拷贝字段。`}
        confirmLabel="删除"
        destructive
        onConfirm={() => {
          const tpl = confirmTemplate;
          setConfirmTemplate(null);
          if (tpl) void deleteTemplate(tpl);
        }}
        onCancel={() => setConfirmTemplate(null)}
      />

      {editor && (
        <WorkflowNodeEditor
          target={
            editor.kind === "instance"
              ? {
                  kind: "instance",
                  node: nodesById.get(editor.node.id) ?? editor.node,
                }
              : {
                  kind: "template",
                  template:
                    templates.find((t) => t.id === editor.template.id) ??
                    editor.template,
                }
          }
          members={workflow.members}
          graph={{ nodes, edges }}
          onSave={saveEditor}
          onDelete={deleteEditorTarget}
          onClose={() => setEditor(null)}
        />
      )}
    </div>
  );
}
