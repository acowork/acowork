/**
 * ChatWorkspaceGrid — minimise-to-canvas view of the middle chat pane.
 *
 * Workflow-style trees hang from each Chat-inbox entry. The field is a
 * pan/zoom viewport (same interaction model as `WorkflowCanvas`): drag blank
 * space to pan, wheel to zoom. A capsule click opens fullscreen — no second
 * "confirm Open" step. Hover lights the path so the tree stays readable
 * without a bottom banner stealing height.
 */
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from "react";
import { agentReachable, useAgentStore } from "../../../stores/agentStore";
import { useChatSessionStore } from "../../../stores/chatSessionStore";
import { useProjectGroupStore } from "../../../stores/projectGroupStore";
import { createCoalesced } from "../../../lib/frameBudget";
import { cn } from "../../../lib/utils";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";
import { useChatWorkspaceTrees } from "./useChatWorkspaceTrees";
import { layoutFlowTrees } from "./layoutFlowTrees";
import { ChatFlowCard } from "./ChatFlowCard";
import type { ChatFlowOpenTarget, LaidOutNode } from "./flowTypes";

const MIN_SCALE = 0.4;
const MAX_SCALE = 1.6;

type Viewport = { x: number; y: number; scale: number };

function ancestorsOf(
  nodeId: string,
  byId: Map<string, LaidOutNode>,
): Set<string> {
  const set = new Set<string>();
  let cur: string | null = nodeId;
  while (cur) {
    set.add(cur);
    cur = byId.get(cur)?.parentId ?? null;
  }
  return set;
}

function openTargetFor(node: LaidOutNode): ChatFlowOpenTarget {
  if (node.kind === "chat") {
    return {
      entry: node.entry,
      focus: { kind: "chat", agentId: node.agentId, sessionId: node.sessionId },
    };
  }
  if (node.kind === "exec") {
    return {
      entry: node.entry,
      focus: {
        kind: "exec",
        agentId: node.ownerAgentId ?? node.agentId,
        sessionId: node.sessionId,
      },
    };
  }
  if (node.kind === "member") {
    return {
      entry: node.entry,
      focus: { kind: "member", agentId: node.agentId },
    };
  }
  return { entry: node.entry };
}

export function ChatWorkspaceGrid({
  entries,
  onOpen,
}: {
  entries: ChatWorkspaceEntry[];
  onOpen: (target: ChatFlowOpenTarget) => void;
}) {
  const trees = useChatWorkspaceTrees(entries);
  const [viewportWidth, setViewportWidth] = useState(0);
  const { nodes, width, height } = useMemo(
    () =>
      layoutFlowTrees(trees, {
        viewportWidth: viewportWidth > 0 ? viewportWidth : undefined,
      }),
    [trees, viewportWidth],
  );
  const byId = useMemo(() => new Map(nodes.map((n) => [n.id, n])), [nodes]);
  const [hotId, setHotId] = useState<string | null>(null);
  const [vp, setVp] = useState<Viewport>({ x: 0, y: 0, scale: 1 });
  const [panning, setPanning] = useState(false);

  const canvasRef = useRef<HTMLDivElement>(null);
  const panRef = useRef<{ lastX: number; lastY: number } | null>(null);

  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;
    const sync = () => setViewportWidth(el.clientWidth);
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const path = hotId ? ancestorsOf(hotId, byId) : null;

  // Warm the same stores the old mini cards used to mount against, so session
  // leaves appear without opening each bot fullscreen first. Group trees also
  // need each member's pair Chat window — their Chat leaf titles come from
  // those, not from the group transcript.
  useEffect(() => {
    const chat = useChatSessionStore.getState();
    const agents = useAgentStore.getState();
    const groups = useProjectGroupStore.getState();
    for (const entry of entries) {
      if (entry.kind === "agent") {
        if (!chat.byAgent[entry.id]?.resolved) void chat.openAgent(entry.id);
        if (agentReachable(agents, entry.id)) {
          void agents.fetchActiveSessions(entry.id);
        }
      } else {
        if (!chat.windows[entry.id]) void chat.openGroup(entry.id);
        const session =
          groups.groups.find((g) => g.session_id === entry.id) ??
          groups.dms.find((g) => g.session_id === entry.id);
        for (const p of session?.participants ?? []) {
          if (p.identity === "agent" || (!p.identity && agents.agents[p.id])) {
            if (!chat.byAgent[p.id]?.resolved) void chat.openAgent(p.id);
            if (agentReachable(agents, p.id)) {
              void agents.fetchActiveSessions(p.id);
            }
          }
        }
      }
    }
  }, [entries]);

  useEffect(() => {
    if (hotId && !byId.has(hotId)) setHotId(null);
  }, [byId, hotId]);

  // Reset the camera when the inbox set changes so a fresh minimise lands on
  // the first trees instead of an empty corner of a previous layout.
  useEffect(() => {
    setVp({ x: 0, y: 0, scale: 1 });
  }, [entries]);

  useEffect(() => {
    let pendingDx = 0;
    let pendingDy = 0;
    const flushPan = createCoalesced(() => {
      const dx = pendingDx;
      const dy = pendingDy;
      pendingDx = 0;
      pendingDy = 0;
      if (dx === 0 && dy === 0) return;
      setVp((v) => ({ ...v, x: v.x + dx, y: v.y + dy }));
    });

    const onMove = (e: PointerEvent) => {
      const pan = panRef.current;
      if (!pan) return;
      pendingDx += e.clientX - pan.lastX;
      pendingDy += e.clientY - pan.lastY;
      pan.lastX = e.clientX;
      pan.lastY = e.clientY;
      flushPan.call();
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
      flushPan.cancel();
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
  }, []);

  const onCanvasPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      const target = e.target as HTMLElement;
      // Capsules own click-to-open; blank field pans.
      if (target.closest("[data-flow-card]")) return;
      setHotId(null);
      panRef.current = { lastX: e.clientX, lastY: e.clientY };
      setPanning(true);
    },
    [],
  );

  const onWheel = useCallback((e: ReactWheelEvent<HTMLDivElement>) => {
    e.preventDefault();
    const rect = canvasRef.current?.getBoundingClientRect();
    if (!rect) return;
    if (Math.abs(e.deltaX) > Math.abs(e.deltaY) || e.shiftKey) {
      const dx = e.shiftKey && e.deltaX === 0 ? -e.deltaY : -e.deltaX;
      const dy = e.shiftKey ? 0 : -e.deltaY;
      setVp((v) => ({ ...v, x: v.x + dx, y: v.y + dy }));
      return;
    }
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
  }, []);

  return (
    <div
      data-testid="chat-workspace-grid"
      className="flex min-h-0 flex-1 flex-col"
    >
      <div
        ref={canvasRef}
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
            width,
            height,
            transform: `translate(${vp.x}px, ${vp.y}px) scale(${vp.scale})`,
          }}
        >
          <svg
            className="pointer-events-none absolute inset-0 overflow-visible"
            width={width}
            height={height}
            aria-hidden
          >
            {nodes.map((node) => {
              if (!node.parentId) return null;
              const parent = byId.get(node.parentId);
              if (!parent) return null;
              const x1 = parent.x + parent.w / 2;
              const y1 = parent.y + parent.h;
              const x2 = node.x + node.w / 2;
              const y2 = node.y;
              const mid = (y1 + y2) / 2;
              const onPath =
                !!path && path.has(node.id) && path.has(parent.id);
              const dim = !!path && !onPath;
              return (
                <path
                  key={`${parent.id}->${node.id}`}
                  d={`M ${x1} ${y1} C ${x1} ${mid}, ${x2} ${mid}, ${x2} ${y2}`}
                  fill="none"
                  stroke="currentColor"
                  strokeWidth={onPath ? 2.5 : 2}
                  className={
                    dim
                      ? "text-text/10"
                      : onPath
                        ? "text-text/70"
                        : "text-text/30"
                  }
                />
              );
            })}
          </svg>

          {nodes.map((node) => (
            <ChatFlowCard
              key={node.id}
              node={node}
              hot={node.id === hotId}
              onPath={!!path && path.has(node.id)}
              dimmed={!!path && !path.has(node.id)}
              onHover={() => setHotId(node.id)}
              onLeave={() => setHotId((cur) => (cur === node.id ? null : cur))}
              onOpen={() => onOpen(openTargetFor(node))}
            />
          ))}
        </div>
      </div>
    </div>
  );
}
