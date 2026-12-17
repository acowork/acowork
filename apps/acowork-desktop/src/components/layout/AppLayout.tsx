import { useState, useCallback, useEffect, useLayoutEffect, useMemo, useRef, lazy, Suspense } from "react";
import { createCoalesced } from "../../lib/frameBudget";
import { invoke } from "@tauri-apps/api/core";
import type { NavView } from "../../lib/types";
import { TitleBar } from "./TitleBar";
import { AgentList } from "../agent-list/AgentList";
import { GroupMembersPanel } from "../chat/GroupMembersPanel";
import { GroupTasksPanel } from "../chat/GroupTasksPanel";
import { MiddleChatPane } from "./MiddleChatPane";
import { useProjectGroupStore } from "../../stores/projectGroupStore";
import { RightPanel } from "../right-panel/RightPanel";
import { type GroupPanelTab } from "./GroupRightNavBar";
import { RightPanelDrawer } from "./RightPanelDrawer";
import { AgentPanelsDialog } from "../right-panel/AgentPanelsDialog";
import { useAgentDebugSession } from "../debug/useAgentDebugSession";
import { useRightPanelDrawer } from "./useRightPanelDrawer";
import {
  type DrawerKey,
  atRightEdgeCheckpoint,
  edgePeekAction,
  FILE_PANE_EDGE_GUTTER_PX,
} from "./rightPanelDrawerState";
import { inPanelRegion } from "../../lib/panelRegion";
// FileEditorPanel is lazy-loaded: its module graph pulls in monaco-editor
// (~170 kB) plus monaco-languageclient's vscode-api stack (~1 MB) via
// useLspClientPool. Keeping it out of the entry chunk is what actually
// moves monaco off the first-paint path — a top-level import here would
// defeat initMonaco() in lib/monacoBootstrap.ts.
//
// Kept as a factory rather than a module-level `lazy()`: React remembers a
// rejected import for the lifetime of the lazy component, so retrying after
// a failed load requires building a new one (see editorLoadAttempt below).
const loadFileEditorPanel = () =>
    import("../editor/FileEditorPanel").then((m) => ({ default: m.FileEditorPanel }));
import {
  useGatewayStore,
  cancelHealthProbe,
  markGatewayAlive,
  startGatewayDeathWatch,
  stopGatewayDeathWatch,
  type GatewayAlive,
} from "../../stores/gatewayStore";
import { useUpdatesStore } from "../../stores/updatesStore";
import { applyGatewayTransition, onMqttConnectionEdge } from "./gatewayTransition";
import { memoryTabFallback, PINNED_PANEL_TABS } from "./rightPanelGate";
import { MEMORY_MCP_SERVER } from "../../lib/toolInventory";
import { useAgentStore } from "../../stores/agentStore";
import { useServicesStore } from "../../stores/servicesStore";
import { useMcpStore } from "../../stores/mcpStore";
import { useFileEditorStore } from "../../stores/fileEditorStore";
import { useStatusBarStore } from "../../stores/statusBarStore";
import { cn } from "../../lib/utils";
import { SettingsDialog } from "../settings/SettingsDialog";
import { LocalNodeLaunchPrompt } from "../nodes/LocalNodeLaunchPrompt";
import { ProjectsView } from "../../views/ProjectsView";
import { PmSettingsPanel } from "../../views/pm/PmSettingsPanel";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";

import { DocSettingsPanel } from "../../views/doc/DocSettingsPanel";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { GlobalWorkbench } from "./GlobalWorkbench";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useChatStore } from "../../stores/chatStore";
import { paletteModeForShortcut, useLayoutStore, type SettingsTabId } from "../../stores/layoutStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { GlobalSearchDialog } from "../search/GlobalSearchDialog";
import { useTranslation } from "../../i18n/useTranslation";
import { AlertTriangle, ChevronsLeft, RefreshCw } from "lucide-react";
import { ChunkLoadBoundary } from "../common/ErrorBoundary";
import { log } from "../../lib/logger";
// Pane floors and the overflow ladder live in panelClamp.ts so the drag
// ceiling, the effect below and the tests all rank the same numbers.
import { MIN_FILE_WIDTH, MIN_RIGHT_WIDTH, clampFileWidth, filePaneCeiling, fitPanesToViewport, initialFileWidth, sharedFilePaneWidth } from "./panelClamp";
import { splitHandleClass, splitHandleHitClass } from "./layoutGeometry";
import { initFilePanelAutoState, reduceFilePanelAuto } from "./filePanelAutoCollapse";
import { DocSaveAsHost } from "../doc/DocSaveAsHost";
import { watchShellTabs } from "../../lib/shellTabs";
import { SaveAsDialog } from "../apps/SaveAsDialog";
import { DiskAlarmDialog } from "../common/DiskAlarmDialog";
import { ScreenPermissionDialog } from "../common/ScreenPermissionDialog";

const MIN_SIDEBAR_WIDTH = 100;
const AVATAR_SIDEBAR_WIDTH = 64;
const MAX_SIDEBAR_WIDTH = 400;
const DEFAULT_SIDEBAR_WIDTH = 240;
const SIDEBAR_WIDTH_KEY = "acowork-sidebar-width";

const MAX_RIGHT_WIDTH = 600;
const DEFAULT_RIGHT_WIDTH = 340;
const RIGHT_WIDTH_KEY = "acowork-right-width";

// A default, not a limit: the pane has no fixed ceiling (`filePaneCeiling`),
// and on the first open a width the user dragged to is restored in preference
// to any fallback (`initialFileWidth`). This number only applies to a pane
// that was never sized by hand.
const DEFAULT_FILE_WIDTH = 450;
const FILE_WIDTH_KEY = "acowork-file-width";

/**
 * Width the user last chose for the file pane.
 *
 * Written by the two paths that change the width the user is actually looking
 * at — the drag (`handleMouseUpFile`) and the proportional window-resize
 * scaling. The first-open auto-size deliberately does NOT write it: that would
 * turn a fallback into a restored "preference" the user never picked.
 */
function readStoredFileWidth(): number | null {
  const stored = localStorage.getItem(FILE_WIDTH_KEY);
  if (!stored) return null;
  const parsed = parseInt(stored, 10);
  return Number.isFinite(parsed) ? parsed : null;
}

export function AppLayout() {
  // Editor panel load failures stay local: a failed dynamic import used to
  // reject through the app-level ErrorBoundary (App.tsx) and blank the whole
  // window. Bumping the attempt builds a fresh lazy component and remounts
  // the boundary via `key` — the only way to actually re-run the import.
  const [editorLoadAttempt, setEditorLoadAttempt] = useState(0);
  const FileEditorPanel = useMemo(() => lazy(loadFileEditorPanel), [editorLoadAttempt]);

  // Pull the editor chunk into memory once the first frame is on screen, so
  // opening a file never has to fetch it later. In dev that fetch is an HTTP
  // round trip to the dev server — which is what made "click a markdown file"
  // fail whenever the server was gone (a stale tray window outliving the dev
  // stack). In production it is a 7.7 MB parse paid at click time. rAF +
  // setTimeout lands this after the first paint, so first paint is unaffected.
  //
  // Safe to do in both modes: the panel's module graph has no top-level side
  // effects (no LSP client, no worker, nothing spawned at import time), and a
  // failed prefetch is swallowed — the lazy import below stays the real load
  // path, so this can only make loading earlier, never differently.
  useEffect(() => {
    let timer = 0;
    const warm = () => void loadFileEditorPanel().catch(() => {});
    const raf = requestAnimationFrame(() => {
      timer = window.setTimeout(warm, 0);
    });
    return () => {
      cancelAnimationFrame(raf);
      if (timer) window.clearTimeout(timer);
    };
  }, []);

  const [currentView, setCurrentView] = useState<NavView>("chat");
  const [settingsInitialTab, setSettingsInitialTab] = useState<SettingsTabId>("profile");
  // clean-style: settings is a dialog over the shell, not a NavView that
  // replaces the left tree (which left no way back).
  const [settingsOpen, setSettingsOpen] = useState(false);
  const activeTab = useLayoutStore((s) => s.activePanelTab);
  const setActiveTab = useLayoutStore((s) => s.setActivePanelTab);
  const rightPanelCollapsed = useLayoutStore((s) => s.rightPanelCollapsed);
  // The multi-chat grid is a view of ALL sessions, so the side panel — one
  // session's workbench, memory, tasks — has nothing to be the panel OF while
  // it is open. It folds away for the same reason the grid exists: the width
  // goes to the cards. Decided below (`rightSlotOccupied`) as well, so every
  // width budget agrees with what is actually mounted.
  const chatGridOpen = useLayoutStore((s) => s.chatGridOpen);
  const setRightPanelCollapsed = useLayoutStore((s) => s.setRightPanelCollapsed);
  // Which surface the group chat's one right slot holds (members by default,
  // i.e. exactly what the single tile used to show). Not persisted: it is a
  // question about the panel, not about the window's geometry.
  const [groupPanelTab] = useState<GroupPanelTab>("members");
  const pmPanelOpen = useLayoutStore((s) => s.pmPanelOpen);
  const setPmPanelOpen = useLayoutStore((s) => s.setPmPanelOpen);
  const pmActivePane = usePmWorkflowStore((s) => s.activePane);
  /**
   * 工作台（dashboard）下没有容器可配置：那个右面板是**项目设置**（负责人 /
   * 成员 / 删除项目），跟着上一次打开的项目走。留着它，屏幕右边会一直挂着
   * 一个和当前内容无关的项目 —— 齿轮轨和面板一起收起来。
   */
  const pmNoContainerPane = pmActivePane === "dashboard";
  const docPanelOpen = useLayoutStore((s) => s.docPanelOpen);
  const setDocPanelOpen = useLayoutStore((s) => s.setDocPanelOpen);
  // docs 视图里选中「文档库 / 目录」= 在问「这是什么」：那一类点击此前在右侧
  // 毫无反馈（只有文件会打开编辑器），所以承载信息卡片的面板自动展开。
  // 点开**文件** 不动面板 —— 那时的意图是读文档。依赖是选中 id 而不是面板
  // 状态：手动关掉之后，下一次选目录仍然会展开。
  const selectedDirId = useDocTreeStore((s) =>
    s.selectedNode?.kind === "dir" ? s.selectedNode.id : null,
  );
  useEffect(() => {
    if (currentView !== "docs" || !selectedDirId) return;
    setDocPanelOpen(true);
  }, [currentView, selectedDirId, setDocPanelOpen]);
  const [sidebarWidth, setSidebarWidth] = useState(() => {
    const stored = localStorage.getItem(SIDEBAR_WIDTH_KEY);
    if (stored) {
      const val = parseInt(stored, 10);
      if (val <= AVATAR_SIDEBAR_WIDTH) return AVATAR_SIDEBAR_WIDTH;
      return Math.min(val, MAX_SIDEBAR_WIDTH);
    }
    return DEFAULT_SIDEBAR_WIDTH;
  });
  const [rightWidth, setRightWidth] = useState(() => {
    const stored = localStorage.getItem(RIGHT_WIDTH_KEY);
    return stored ? Math.min(Math.max(parseInt(stored, 10), MIN_RIGHT_WIDTH), MAX_RIGHT_WIDTH) : DEFAULT_RIGHT_WIDTH;
  });
  // Resolved before the file pane's width so *every* width computation below
  // budgets against the same number. It used to sit ~200 lines down, which left
  // the mount / first-open paths guessing "right panel collapsed ⇒ it costs
  // nothing" — a narrower bound than the drag path, for the same policy.
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);
  const activeGroupId = useProjectGroupStore((s) => s.activeGroupId);
  // A `user_user` pair (the smallest group) renders through GroupChatPanel but
  // has no members surface to manage — hide the group right-panel / settings
  // tile for it and keep the 40px rail as an empty placeholder.
  const activeIsDm = useProjectGroupStore(
    (s) => s.activeGroupId != null && s.dms.some((d) => d.session_id === s.activeGroupId),
  );
  // Width the right panel actually occupies in the chat-view row. Mirrors the
  // render conditions on `<RightPanel>` / `<GroupMembersPanel>` below
  // (`!rightPanelCollapsed && (selectedAgentId || (activeGroupId &&
  // !activeIsDm))`) — counting it while it is not mounted would clamp the
  // file pane against ~340px that nothing is using.
  const rightSlotOccupied =
    !chatGridOpen && (!!selectedAgentId || (!!activeGroupId && !activeIsDm));
  const rightPaneWidth = !rightPanelCollapsed && rightSlotOccupied ? rightWidth : 0;

  // ── Live window width ────────────────────────────────────────────────
  // The cluster is positioned absolutely inside the global bar with
  // `right: ${windowW - bounds.right}px`, so we need the live window width
  // in pixels. Tauri webviews fire `resize` on the window object (not just
  // `window` resize) — we listen on both. Throttled with `requestAnimationFrame`
  // to keep drag-to-resize cheap.
  //
  // It is resolved HERE, above the pane widths, because the fair split
  // between the file pane and the chat pane is a function of it.
  const [windowWidth, setWindowWidth] = useState<number>(
    () => (typeof window !== "undefined" ? window.innerWidth : 0),
  );
  useEffect(() => {
    if (typeof window === "undefined") return;
    let rafId: number | null = null;
    const schedule = () => {
      if (rafId !== null) return;
      rafId = requestAnimationFrame(() => {
        rafId = null;
        setWindowWidth(window.innerWidth);
      });
    };
    window.addEventListener("resize", schedule);
    return () => {
      window.removeEventListener("resize", schedule);
      if (rafId !== null) cancelAnimationFrame(rafId);
    };
  }, []);

  const [fileWidth, setFileWidth] = useState(() => {
    if (typeof window === "undefined") return DEFAULT_FILE_WIDTH;
    return initialFileWidth({
      storedWidth: readStoredFileWidth(),
      ceiling: filePaneCeiling({ windowWidth: window.innerWidth, sidebarWidth, rightWidth: rightPaneWidth }),
      fallbackWidth: DEFAULT_FILE_WIDTH,
    });
  });
  const hasOpenFiles = useFileEditorStore((s) => s.openFiles.length > 0);
  const fileWidthInitialized = useRef(false);

  // ── The file pane's width: a fair split with the chat pane ───────────
  // The file pane and the chat pane sit side by side and SHARE the row.
  // ChatPanel is `flex-1` and the file pane is `shrink-0` with a fixed
  // width, so whatever the file pane does not take, the chat pane gets.
  //
  // The first attempt at the auto-collapse feature lent the right panel's
  // width to the file pane (`fileWidth += panelWidth`). That was wrong: the
  // file pane was then as wide as it could possibly be, which pushed the
  // chat pane onto its 338px floor and made the conversation unreadable —
  // the opposite of "give the file tab room". The reader's ask is a fair
  // SPLIT: the two panes each take half of what they share.
  //
  // So the rendered width is DERIVED from the row's budget
  // (`sharedFilePaneWidth`), not from a transfer. The reader's drag still
  // wins: a drag is a recorded intent, and the split is only the default
  // for a pane that was never sized by hand.
  //
  // `filePaneUserSized` is that "sized by hand" flag. It is STATE, not a
  // ref: it decides which width the pane renders with, so a change to it
  // has to re-render the layout.
  //
  // It starts FALSE even when a width was recorded: the recorded width was
  // chosen against a DIFFERENT layout (before the panel folded, or on a
  // different window), and restoring it silently overrode the split — which
  // is why the split appeared to do nothing. The split is the default; a
  // width recorded under the old rule only becomes the reader's choice again
  // when they drag the pane themselves.
  const [filePaneUserSized, setFilePaneUserSized] = useState(false);
  /** The fair split of the row the file pane and the chat pane share. */
  const splitFileWidth = sharedFilePaneWidth({
    windowWidth: window.innerWidth,
    sidebarWidth,
    rightWidth: rightPaneWidth,
  });
  /**
   * The width the file pane actually renders with.
   *
   * The reader's own width when they have sized the pane, the fair split
   * otherwise. The split tracks the row, so it follows the window and the
   * right panel as they change — which is what makes the collapse give the
   * space back without the pane jumping to its maximum.
   */
  const renderedFileWidth = filePaneUserSized ? fileWidth : splitFileWidth;

  // Ref mirrors of the two, for the code that runs outside React's render:
  // the window-resize handler reads them from a listener closure, and the
  // drag reads the width it starts from.
  const fileWidthRef = useRef(fileWidth);
  fileWidthRef.current = fileWidth;
  const filePaneUserSizedRef = useRef(filePaneUserSized);
  filePaneUserSizedRef.current = filePaneUserSized;

  // ── The file pane borrows the right panel's width ────────────────────
  // A file tab appearing folds the right panel away, so the file pane gets
  // the width the panel was taking; closing the last file gives it back.
  //
  // The rule lives in `filePanelAutoCollapse.ts` as a pure reducer: it is
  // edge-triggered (a level-triggered rule would collapse the panel again
  // the moment the reader opened it by hand), it distinguishes OUR fold from
  // the reader's own click, and it never touches the selected tab.
  //
  // The reducer's state is a ref, not React state: this effect must not
  // re-render the layout on its own, and the layout is already re-rendering
  // whenever either input changes.
  const fileAutoStateRef = useRef(
    initFilePanelAutoState(!useLayoutStore.getState().rightPanelCollapsed),
  );
  // A LAYOUT effect, not a passive one: the fold must land in the same
  // frame the file pane appears. A passive effect would let the browser
  // paint one frame with BOTH the panel and the file pane — the exact
  // squeeze this feature exists to remove.
  useLayoutEffect(() => {
    const prev = fileAutoStateRef.current;
    const decision = reduceFilePanelAuto(prev, { type: "files", hasFiles: hasOpenFiles });
    fileAutoStateRef.current = decision.state;
    if (decision.action.kind === "collapse") {
      setRightPanelCollapsed(true);
    } else if (decision.action.kind === "expand") {
      setRightPanelCollapsed(false);
    }
  }, [hasOpenFiles, setRightPanelCollapsed]);

  // The reader's own moves of the panel: they decide what the file pane
  // gives back. Without this the echo of our own fold would be read as the
  // reader collapsing it by hand, and the restore would be cancelled.
  useLayoutEffect(() => {
    const prev = fileAutoStateRef.current;
    const decision = reduceFilePanelAuto(prev, {
      type: "panel",
      expanded: !rightPanelCollapsed,
    });
    fileAutoStateRef.current = decision.state;
  }, [rightPanelCollapsed]);

  // [DEBUG] Mount diagnostic — print state immediately after webview reload
  const mountLoggedRef = useRef(false);
  useEffect(() => {
    if (mountLoggedRef.current) return;
    mountLoggedRef.current = true;
    const a = useAgentStore.getState();
    const c = useChatStore.getState();
    const sid = a.selectedAgentId ?? "";
    log.debug("[AppLayout] MOUNT", {
      selectedAgentId: a.selectedAgentId,
      activeSessionId: c.agentStates[sid]?.activeSessionId ?? null,
      openSessionIds: c.agentStates[sid]?.openSessionIds ?? [],
      knownAgents: Object.keys(a.agents),
      sessionsForSelected: a.selectedAgentId ? (a.agents[a.selectedAgentId]?.sessions ?? []).map((s) => s.session_id) : null,
    });
  }, []);

  // Ensure agents are fetched on mount (AgentList already does this via its
  // own useEffect, but AppLayout may mount before AgentList, so we also
  // trigger it here as a guard.  fetchAgents internally does auto-select +
  // loadLatestSession, so no extra recovery logic is needed.)
  const fetchedRef = useRef(false);
  useEffect(() => {
    if (fetchedRef.current) return;
    fetchedRef.current = true;
    const store = useAgentStore.getState();
    if (Object.keys(store.agents).length === 0) {
      void store.fetchAgents().then(() => {
        log.debug("[AppLayout] initial fetchAgents complete", {
          selectedAgentId: store.selectedAgentId,
          knownAgents: Object.keys(store.agents),
        });
      });
    }
  }, []);

  // ADR-XXX: Presence heartbeat for the idle-watcher. The selected
  // Auto-sleep was retired in Sept 2026 — the ActiveHeartbeat loop is
  // gone. The selected agent's Runtime stays alive for as long as the
  // user keeps it running; stop / start is the only transition.

  // Refs to track latest panel widths for proportional window-resize scaling
  const sidebarWidthRef = useRef(sidebarWidth);
  sidebarWidthRef.current = sidebarWidth;
  const rightWidthRef = useRef(rightWidth);
  rightWidthRef.current = rightWidth;
  const rightPanelCollapsedRef = useRef(rightPanelCollapsed);
  rightPanelCollapsedRef.current = rightPanelCollapsed;

  // Size the file pane on the first open after the last tab closed.
  //
  // This used to overwrite the width unconditionally with half the budget, then
  // persist that — so closing every tab and reopening a file silently threw
  // away a width the user had dragged to. That was near-invisible while the
  // pane was capped at 900px; with the cap gone the lost width is hundreds of
  // pixels, so the recorded drag wins and the 50/50 split is only the fallback
  // for a pane that was never dragged.
  //
  // Nothing is written back here: the key records *user intent*, and an
  // auto-sized width is not a decision the user made. Only the drag persists.
  //
  // This seeds the pane's OWN width — the one a drag would move. The width
  // the pane RENDERS with is `renderedFileWidth`, which is the fair split
  // until the reader sizes the pane by hand. So this effect no longer
  // decides what the reader sees; it only restores a recorded intent.
  useLayoutEffect(() => {
    if (hasOpenFiles && !fileWidthInitialized.current) {
      fileWidthInitialized.current = true;
      const ceiling = filePaneCeiling({ windowWidth: window.innerWidth, sidebarWidth, rightWidth: rightPaneWidth });
      setFileWidth(
        initialFileWidth({
          storedWidth: readStoredFileWidth(),
          ceiling,
          // The fair split, floored by the pane's own minimum.
          fallbackWidth: splitFileWidth,
        }),
      );
    }
    if (!hasOpenFiles) {
      fileWidthInitialized.current = false;
    }
  }, [hasOpenFiles, sidebarWidth, rightPaneWidth, splitFileWidth]);

  const gatewayStatus = useGatewayStore((s) => s.status);
  const gatewayAlive = useGatewayStore((s) => s.gatewayAlive);
  const checkHealth = useGatewayStore((s) => s.checkHealth);

  // ── Shared model inventory ────────────────────────────────────────────
  // `availableModels` / `providerAccounts` feed BOTH composer surfaces: the
  // execution ChatPanel's model / effort / workspace menus and the Agent
  // Chat-session's model / reasoning buttons (whose capability, and therefore
  // whether the reasoning control exists at all, is resolved from this list —
  // see lib/modelCapabilities.ts). Neither surface may own the load: AgentPage
  // mounts only one of them at a time, and on a restart that reconnects to an
  // already-running agent the exec composer never mounts — which is exactly
  // how the Chat composer ended up with a model-less toolbar. Load it here,
  // from the shell that is always up.
  //
  // Gated on `connected`: the vault read is local, but the per-provider
  // capability fetch is HTTP through the Gateway, and an inventory fetched
  // before the Gateway answers would cache models with no capability
  // (reasoning control missing) until something else refreshed it.
  useEffect(() => {
    if (gatewayStatus === "connected") {
      void useChatStore.getState().loadAvailableModels();
    }
  }, [gatewayStatus]);

  // Update status, read once per connection for the whole window: the sidebar
  // gear, the settings nav, the About panel and every node's settings dialog
  // all render this one snapshot. Same `connected` gate as above — it is a
  // Gateway read, and a check fired before the Gateway answers would leave
  // "no update" cached as if it had been asked.
  useEffect(() => {
    if (gatewayStatus === "connected") {
      void useUpdatesStore.getState().refresh();
    }
  }, [gatewayStatus]);

  // Vault keys changed elsewhere (Harness providers tab, the inline model
  // picker) — `models-added` is the shared "keys saved" signal, dispatched
  // on every vault write that affects the inventory (add AND remove
  // provider, account edits). Refresh so newly added / removed providers
  // and models show up without a remount.
  //
  // Same `connected` gate as the effect above: while the Gateway is down,
  // the local vault read would succeed but every capability fetch fail,
  // and a refresh built on that half-result is exactly the no-capability
  // inventory we must not cache. When the signal arrives disconnected, the
  // connect edge below reloads the inventory anyway.
  useEffect(() => {
    const handler = () => {
      if (gatewayStatus === "connected") {
        void useChatStore.getState().loadAvailableModels();
      }
    };
    window.addEventListener("models-added", handler);
    return () => window.removeEventListener("models-added", handler);
  }, [gatewayStatus]);
  // ADR-101: the memory panel talks to the standalone memory service, so the
  // Gateway's `/api/status` projection is what decides whether the tab exists.
  // `null` (never read, or a Gateway older than ADR-101) means "not ready" —
  // hiding is always the safe reading of an unknown.
  const memoryServiceReady = useGatewayStore((s) => s.memoryService?.ready ?? false);
  const refreshMemoryService = useGatewayStore((s) => s.refreshMemoryService);
  // AppLayout only WRITES the status message (Gateway outage, MQTT loss);
  // the pill that renders it lives in the title bar — see `TitleBar`.
  const setStatus = useStatusBarStore((s) => s.setStatus);
  const clearStatus = useStatusBarStore((s) => s.clearStatus);

  // ── Window width tracking ────────────────────────────────────────────
  // The cluster is positioned absolutely inside the global bar with
  // Determine if selected agent is in debug mode.
  // ADR-048 follow-up: key off `debug_state` (current capability), not
  // `dev_mode` (startup intent) — DevMode can be flipped on at runtime
  // via POST /api/agents/{id}/debug/enable without restarting the agent.
  // (`selectedAgentId` / `rightPaneWidth` are resolved further up, next to the
  // pane widths they feed.)
  const agents = useAgentStore((s) => s.agents);
  const selectedAgent = selectedAgentId ? (agents[selectedAgentId]?.meta ?? null) : null;
  const isDebugMode = selectedAgent?.debug_state === "enabled" && selectedAgent?.alive;
  // Keep the debug store attached to a DevMode agent for as long as it stays
  // in DevMode — mounted here, not in the Debug page, because the chat's
  // `DebugPausedBanner` reads the same store while that page is closed.
  useAgentDebugSession();
  // Middle-panel routing: agent session wins; otherwise an open group / DM
  // chat session takes the pane. An explicit empty state at the bottom
  // handles "neither". (`activeGroupId` / `activeIsDm` are resolved further
  // up, next to the right-pane width they feed.)

  // ── Right-side hover drawer ───────────────────────────────────────────
  // Hovering a collapsed right rail previews its panel as an overlay, so a
  // glance at the workspace tree / memory / a settings panel does not cost
  // layout width. One drawer serves every right rail (agent panel tabs,
  // group members, pm, docs) because they all mean the same thing: "this
  // rail owns a panel that is not currently on screen".
  //
  // `peekable` = the rail has a panel AND that panel is not pinned. A pinned
  // panel needs no preview, and a rail with nothing behind it (a DM, an
  // agent-less chat, settings view) must not open an empty overlay.
  const peekable =
    (currentView === "chat" &&
      rightPanelCollapsed &&
      !chatGridOpen &&
      (!!selectedAgentId || (!!activeGroupId && !activeIsDm))) ||
    (currentView === "projects" && !pmPanelOpen && !pmNoContainerPane) ||
    (currentView === "docs" && !docPanelOpen);
  // The peek belongs to a view AND its subject: peeking the workspace tree of
  // one agent must not survive a switch to another agent or to the pm view.
  const rightDrawer = useRightPanelDrawer(
    peekable,
    `${currentView}:${selectedAgentId ?? activeGroupId ?? ""}`,
  );

  // ── Right-edge peek ───────────────────────────────────────────────────
  // The pointer reaching the checkpoint at the window's right border slides
  // the collapsed workspace panel out OVER the content, and the pointer
  // leaving the panel slides it back. That is what lets a file and the tree
  // be on screen at once: the tree costs no layout width, so the file pane
  // keeps all of it.
  //
  // The checkpoint is the outer fifth of the gutter (see
  // `RIGHT_EDGE_CHECKPOINT_PX`): the other four fifths are the buffer, so
  // the scrollbar and the file's last column never open anything.
  //
  // Only the chat view's workspace panel, and only while a file is open:
  // that is when the file pane is the last column, and the window's border
  // is the edge of the gutter it leaves behind. Without a file the chat
  // pane's own scrollbar would sit on the border.
  const edgePeekEnabled =
    currentView === "chat" &&
    rightPanelCollapsed &&
    !chatGridOpen &&
    hasOpenFiles &&
    !!selectedAgentId;
  useEffect(() => {
    if (!edgePeekEnabled) return;
    const onMove = (e: MouseEvent) => {
      // The checkpoint wins over everything: the pointer is at the edge,
      // which is where the panel comes from.
      if (atRightEdgeCheckpoint(e.clientX, window.innerWidth)) {
        rightDrawer.enter("workspace");
        return;
      }
      // "Over the panel" is read off the event target rather than off a
      // mouseenter flag: the pointer crossing into the panel is one event,
      // and both facts have to be true at the same time. The region marker
      // also covers the panel's context menu, which is portalled to the body
      // and so is no longer inside the panel's box.
      if (edgePeekAction(inPanelRegion(e.target)) === "close") {
        rightDrawer.railLeave();
      }
    };
    window.addEventListener("mousemove", onMove);
    return () => window.removeEventListener("mousemove", onMove);
  }, [edgePeekEnabled, rightDrawer.enter, rightDrawer.railLeave]);

  // The gutter between the file pane and the window's right edge. It exists
  // only while the file pane is the last column (the right panel folded
  // away) — that is exactly when the window's border would otherwise sit on
  // the file pane's scrollbar.
  const filePaneGutter = rightPanelCollapsed ? FILE_PANE_EDGE_GUTTER_PX : 0;

  /** The panel a peek shows. `key` is what the rail hovered; the switch is
   *  the single place that maps rail → surface, so a new right rail adds one
   *  case here and one `onHoverStart` on its tile. */
  const drawerContent = (key: DrawerKey) => {
    switch (key) {
      case "group_members":
        return <GroupMembersPanel key={key} width={rightWidth} overlay />;
      case "group_tasks":
        return <GroupTasksPanel key={key} width={rightWidth} overlay />;
      case "view_pm":
        return <PmSettingsPanel key={key} width={rightWidth} overlay onClose={() => setPmPanelOpen(true)} />;
      case "view_docs":
        return <DocSettingsPanel key={key} width={rightWidth} overlay onClose={() => setDocPanelOpen(true)} />;
      default:
        // Agent panel tab. `onTabChange` is inert: the drawer's tab is
        // whatever tile the pointer is on, and it leaves when the pointer
        // does. The tab set is the pinned pane's, so a peek is the same
        // surface the reader left — and no hidden panel bodies are mounted
        // behind it.
        return (
          <RightPanel
            key={key}
            overlay
            width={rightWidth}
            activeTab={key}
            onTabChange={() => {}}
            tabs={PINNED_PANEL_TABS}
          />
        );
    }
  };
  // The name is server-side: the Runtime owns it in the instance's
  // `agent_config.json`, the Gateway mirrors it into its list view. No
  // local fallback — a second source is how the two names drifted apart.
  // ADR-036: MQTT connection liveness is pushed from Rust via the
  // `mqtt-status` Tauri event.  The Rust eventloop owns reconnection —
  // we just reflect state into the UI.
  const mqttConnected = useChatStore((s) => s.mqttConnected);
  const lastMqttError = useChatStore((s) => s.lastMqttError);
  const { t } = useTranslation();

  // clean-style: solid page surface — no frosted-glass / vibrancy tint.
  // Theme + accent still drive CSS tokens; the window itself is opaque.

  // ── Switch to debug tab when entering debug mode ─────────────────
  const prevIsDebugMode = useRef(isDebugMode);
  useEffect(() => {
    if (isDebugMode && !prevIsDebugMode.current) {
      setActiveTab("debug");
    }
    prevIsDebugMode.current = isDebugMode;
  }, [isDebugMode]);

  // ── Sync right-panel tab to agent lifecycle ──────────────────────
  // Stop: bounce back to status. RightNavBar hides the workspace / memory
  // / setup / debug buttons once the agent stops, so leaving any of them
  // active would render an empty-state shell.
  // Start: jump to workspace. Workspace is the most common destination
  // after a launch (file edits, skill browsing, locate-in-tree), and the
  // user typically leaves status on the offline screen only until the
  // agent actually comes up. ADR follow-up: keeps nav and panel
  // consistent in both directions.
  const prevAlive = useRef(selectedAgent?.alive);
  useEffect(() => {
    const isAlive = selectedAgent?.alive ?? false;
    const wasAlive = prevAlive.current;
    if (isAlive && wasAlive === false) {
      setActiveTab("workspace");
    } else if (
      !isAlive &&
      wasAlive !== false &&
      (activeTab === "memory" ||
        activeTab === "setup" ||
        activeTab === "debug" ||
        activeTab === "workspace")
    ) {
      setActiveTab("status");
    }
    prevAlive.current = isAlive;
  }, [selectedAgent?.alive, activeTab]);

  // ── The memory tile follows the agent's memory MCP switch ──────────
  // `active_names` in `agent-mcp.json`: everything the memory panel shows is
  // written by that server's tools, so an agent with the switch off has no
  // memory to look at and the tile goes away. Same read (and same store) the
  // Setup panel's MCP card and the composer `+` menu write, so a flip on
  // either surface moves the tile. `undefined` = not read yet → `null`, which
  // the gate reads as "leave the tile alone" rather than blinking it out on
  // every agent switch.
  const activeMcpServers = useMcpStore((s) =>
    selectedAgentId ? s.activeServers[selectedAgentId] : undefined,
  );
  const memoryMcpActive = activeMcpServers
    ? activeMcpServers.includes(MEMORY_MCP_SERVER)
    : null;
  useEffect(() => {
    // Only worth a read when the tile could exist at all (ADR-101: no service,
    // no memory surface). The other two conditions are the tile's own rule.
    if (!selectedAgentId || !selectedAgent?.alive || !memoryServiceReady) return;
    // Read each agent once: every toggle writes this list itself, so a re-read
    // would only add a way to race a PUT that is still in flight (the
    // optimistic value is the one `setActiveServers` trusts).
    if (useMcpStore.getState().activeServers[selectedAgentId] !== undefined) return;
    void useMcpStore.getState().loadActiveServers(selectedAgentId);
  }, [selectedAgentId, selectedAgent?.alive, memoryServiceReady]);

  // ── Bounce off the memory tab when the service goes away (ADR-101) ──
  // The agent-stop bounce above keys on the Runtime; this one keys on the
  // memory service, which is a separate process with a separate lifecycle. A
  // tile that is no longer drawn must not stay the active tab — the panel
  // would keep issuing requests that the Gateway proxy answers with 503. The
  // memory MCP switch closes the tab the same way: a tile the rail no longer
  // draws cannot stay the active one.
  useEffect(() => {
    const fallBackTo = memoryTabFallback(activeTab, {
      agentRunning: selectedAgent?.alive ?? false,
      memoryServiceReady,
      memoryMcpActive,
    });
    if (fallBackTo) setActiveTab(fallBackTo);
  }, [activeTab, memoryServiceReady, memoryMcpActive, selectedAgent?.alive, setActiveTab]);

  // ── Reveal workspace panel on locate-in-tree requests ────────────
  // The FileEditorPanel's "locate" button publishes a request via
  // workspaceStore.requestLocate; here the workspace tree is brought into
  // view so the user can actually see the revealed file.
  //
  // When the right panel is folded away — it is folded away BECAUSE a file
  // is open — the tree comes out as the floating peek: over the file pane,
  // not beside it. Expanding the pinned panel would trade the file's width
  // for the tree's, which is the one thing the fold exists to prevent.
  const locateRequest = useWorkspaceStore((s) => s.locateRequest);
  const consumedLocateSeqRef = useRef<number>(-1);
  useEffect(() => {
    if (!locateRequest) return;
    if (locateRequest.seq <= consumedLocateSeqRef.current) return;
    consumedLocateSeqRef.current = locateRequest.seq;
    if (rightPanelCollapsed) {
      rightDrawer.reveal("workspace");
    } else {
      setActiveTab("workspace");
    }
  }, [locateRequest, rightPanelCollapsed, rightDrawer.reveal, setActiveTab]);

  const isResizing = useRef(false);
  const startX = useRef(0);
  const startWidth = useRef(DEFAULT_SIDEBAR_WIDTH);
  const currentWidthRef = useRef(DEFAULT_SIDEBAR_WIDTH);
  const isResizingRight = useRef(false);
  const startXRight = useRef(0);
  const startWidthRight = useRef(DEFAULT_RIGHT_WIDTH);
  const currentWidthRefRight = useRef(DEFAULT_RIGHT_WIDTH);
  const isResizingFile = useRef(false);
  const startXFile = useRef(0);
  const startWidthFile = useRef(DEFAULT_FILE_WIDTH);
  const currentWidthRefFile = useRef(DEFAULT_FILE_WIDTH);

  // ADR-052: one-shot health probe on mount - NOT a poll.
  // SplashScreen is the startup orchestrator: it calls `checkHealth()`
  // inside `finish()` before invoking `onReady()`, so by the time this
  // effect runs `status` should already be `connected`. This single probe
  // is only a safety net for edge cases (remote-gateway mode, an older
  // Rust binary that skipped the probe, store state reset) and cannot
  // flicker the indicator - the title-bar gateway button only changes
  // shape for `error`-class steady-state outages.
  useEffect(() => {
    checkHealth();
    // ADR-101: one-shot readiness read beside the health probe — `/api/status`
    // is the only surface that carries `memory_service`, and the memory tile
    // stays hidden until it answers. Not a poll (ADR-052).
    void refreshMemoryService();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ADR-052: AppLayout is mounted only AFTER SplashScreen confirms the
  // Gateway has booted, so by the time this effect runs `status` should be
  // `connected`. If we ever see `error` here, it is a *real* post-boot drop.
  // Any other transient state (`connecting` / `disconnected`) is owned by
  // SplashScreen and must not surface in the bottom bar - that bar is
  // dedicated to post-startup liveness signals.
  useEffect(() => {
    if (gatewayStatus === "error") {
      setStatus("Gateway connection failed", "error", "gateway");
    } else {
      clearStatus();
    }
  }, [gatewayStatus, setStatus, clearStatus]);

  // ── Gateway liveness: drop/rise from the single-authority verdict ──
  // `gatewayAlive` is maintained by `gatewayStore`: MQTT CONNACK is the
  // liveness authority (the broker lives inside the Gateway process),
  // and the HTTP probe is a subordinate death classifier that runs only
  // while MQTT is down. When the verdict lands on `dead`, nothing else
  // will arrive to refresh the UI — the broker died with the Gateway —
  // so the drop edge mirrors the natural `agent_status offline` MQTT
  // flow (agents marked offline, their sessions released, the node
  // snapshot marked offline). The rise edge re-pulls the agent list +
  // node topology and re-probes services. `unknown` never fires an
  // edge, so a link flap that was never classified leaves the UI
  // untouched.
  //
  // The edge-detection logic lives in `gatewayTransition.ts` so it is
  // unit-testable without rendering React. The effect here is a one-liner
  // that wires store actions into the pure helper.
  const prevGatewayAliveRef = useRef<GatewayAlive | null>(null);
  useEffect(() => {
    const prev = prevGatewayAliveRef.current;
    prevGatewayAliveRef.current = gatewayAlive;
    applyGatewayTransition(prev, gatewayAlive, {
      getAgentIds: () => Object.keys(useAgentStore.getState().agents),
      setAgentOffline: (id) => useAgentStore.getState().updateAgentLiveness(id, false),
      clearAgentSessions: (id) => useChatStore.getState().clearAgentSessions(id),
      refreshServices: () => {
        void useServicesStore.getState().diagnose();
        // ADR-101: the memory service is supervised by this Gateway, so a
        // Gateway rise can land before the service has bound its port. Re-read
        // its readiness with the same edge that re-probes every other service.
        void useGatewayStore.getState().refreshMemoryService();
      },
      markNodesOffline: () => useAgentStore.getState().markNodesOffline(),
      fetchAgents: () => useAgentStore.getState().fetchAgents(),
      fetchNodes: () => useAgentStore.getState().fetchNodes(),
    });
  }, [gatewayAlive]);

  // ── MQTT edge → liveness wiring ────────────────────────────────────
  // CONNACK (rise): the broker lives inside the Gateway process, so the
  // connack is sufficient proof of liveness. Cancel the in-flight
  // classifier probe FIRST — its question is moot, and a superseded
  // probe must never write a stale verdict — then stop the watch, mark
  // the verdict `alive`, and take a fresh probe for the health payload.
  // A drop (MQTT down) only starts the death classifier: MQTT down
  // alone does NOT mean the Gateway died. See `onMqttConnectionEdge`.
  const prevMqttConnectedRef = useRef<boolean | null>(null);
  useEffect(() => {
    const prev = prevMqttConnectedRef.current;
    prevMqttConnectedRef.current = mqttConnected;
    onMqttConnectionEdge(prev, mqttConnected, {
      onRise: () => {
        cancelHealthProbe("mqtt-connected");
        stopGatewayDeathWatch();
        markGatewayAlive("mqtt-connack");
        void checkHealth();
      },
      onDrop: () => {
        startGatewayDeathWatch();
      },
    });
  }, [mqttConnected, checkHealth]);

  // ADR-036: surface MQTT connection liveness in the status bar.
  //
  // The Rust eventloop is the source-of-truth (it observes CONNACK /
  // DISCONNECT on `rumqttc`'s eventloop and emits `mqtt-status` events
  // to the frontend).  We do NOT trigger any reconnect from here —
  // reconnect is owned by `rumqttc`'s built-in retry; we only reflect
  // the state so the user sees when input has gone disabled.
  //
  // Status priority: a Gateway-level warning/error takes precedence over
  // a transient MQTT disconnect, so we only update if Gateway is healthy.
  //
  // **Distinguishing "never connected" from "lost connection"**: the
  // store starts with `lastMqttError === null`, so we use it as the
  // "have we ever observed a disconnect?" flag.  Without this guard the
  // banner flashes for ~1s on every cold start (between Rust spawn and
  // the first mqtt-status event reaching the frontend).
  useEffect(() => {
    if (gatewayStatus !== "connected") return;
    // Auto-sleep was retired in Sept 2026 — every MQTT disconnect is a
    // real connection problem, not the expected aftermath of an
    // auto-slept Runtime. Surface the warning unconditionally.
    if (!mqttConnected && lastMqttError !== null) {
      const reason = lastMqttError ? `: ${lastMqttError}` : "";
      setStatus(t("statusBar.mqttDisconnected", { reason }), "warning", "mqtt");
    } else if (mqttConnected) {
      // MQTT just reconnected - clear the MQTT-disconnected status
      // by source rather than by fragile text matching on the
      // displayed string (which would break if translations change).
      clearStatus("mqtt");
    }
  }, [mqttConnected, lastMqttError, gatewayStatus, setStatus, clearStatus, t]);

  // Detect wake from sleep via visibility change and reconnect.
  //
  // ADR-036 originally declared "we do NOT touch the MQTT client here"
  // and relied entirely on the Rust `rumqttc` eventloop + 90 s watchdog
  // to recover from OS sleep/wake. Empirically that leaves the user
  // staring at a "Realtime connection lost, retrying..." banner for up
  // to 90 s after every wake event - and on some OSes the kernel never
  // detects the broken TCP connection at all (half-dead socket), so
  // the watchdog is the *only* recovery path. The fix:
  //
  //   1. Frontend proactively invokes `force_reconnect_mqtt` on wake
  //      whenever the store says we are disconnected. The Rust side
  //      drops the EventLoop + AsyncClient and creates a fresh pair,
  //      which immediately fails-or-succeeds against the (possibly
  //      just-restored) TCP socket - no need to wait for the watchdog.
  //   2. Debounced: a flurry of `visibilitychange` events (e.g. user
  //      switches apps then back rapidly) only triggers ONE reconnect.
  //   3. Falls back to `checkHealth()` if the Tauri command is missing
  //      or transiently rejects (e.g. during shutdown).
  useEffect(() => {
    let pending = false;
    let debounceHandle: ReturnType<typeof setTimeout> | null = null;

    const triggerForceReconnect = () => {
      if (pending) return;
      pending = true;
      // 500 ms window: collect a burst of visibilitychange events
      // into a single reconnect attempt.
      debounceHandle = setTimeout(() => {
        debounceHandle = null;
        const mqttConnected = useChatStore.getState().mqttConnected;
        if (mqttConnected) {
          log.debug("[AppLayout] visibility wake - already connected, skipping force_reconnect");
          pending = false;
          return;
        }
        log.debug("[AppLayout] visibility wake - forcing MQTT reconnect");
        invoke("force_reconnect_mqtt")
          .then(() => {
            log.debug("[AppLayout] force_reconnect_mqtt ok");
          })
          .catch((e) => {
            // Old binary without the command, or MQTT not yet
            // connected at all - fall back to health check so the
            // user still sees current Gateway status.
            log.warn("[AppLayout] force_reconnect_mqtt failed, falling back to checkHealth:", e);
            checkHealth();
          })
          .finally(() => {
            pending = false;
          });
      }, 500);
    };

    const handleVisibility = () => {
      if (document.visibilityState !== "visible") return;
      const a = useAgentStore.getState();
      const c = useChatStore.getState();
      const sid = a.selectedAgentId ?? "";
      log.debug("[AppLayout] Page visible after sleep/lock", {
        selectedAgentId: a.selectedAgentId,
        activeSessionId: c.agentStates[sid]?.activeSessionId ?? null,
        openSessionIds: c.agentStates[sid]?.openSessionIds ?? [],
        knownAgents: Object.keys(a.agents),
        sessionsForSelected: a.selectedAgentId ? (a.agents[a.selectedAgentId]?.sessions ?? []).map((s) => s.session_id) : null,
      });
      // Always poke Gateway health so the user sees current status,
      // even when MQTT is still connected (sanity check on wake).
      checkHealth();
      // Only force-reconnect MQTT when we believe it is down.
      // Otherwise the active connection would be torn down for no
      // reason, causing a brief UI flash.
      if (!useChatStore.getState().mqttConnected) {
        triggerForceReconnect();
      }
    };
    document.addEventListener("visibilitychange", handleVisibility);
    return () => {
      document.removeEventListener("visibilitychange", handleVisibility);
      if (debounceHandle) {
        clearTimeout(debounceHandle);
        debounceHandle = null;
      }
    };
  }, [checkHealth]);

  // Scale file panel proportionally when window size changes significantly (maximize/restore).
  // Sidebar and right panel keep their absolute widths; only session & file panels scale.
  // Small manual edge-drags (<5%) are ignored to avoid jitter.
  // clean-style: left/right icon rails are gone (tokens are 0). Keep a local
  // constant only for the resize-fit ledger that still subtracts "chrome".
  const NAV_WIDTH = 0;
  const prevAvailableWidthRef = useRef(window.innerWidth - sidebarWidth - (rightPanelCollapsed ? 0 : rightWidth) - NAV_WIDTH);
  useEffect(() => {
    const handleWindowResize = () => {
      // Don't scale during manual panel resize
      if (isResizingFile.current) return;

      const newWindowWidth = window.innerWidth;
      const constantWidths = sidebarWidthRef.current + (rightPanelCollapsedRef.current ? 0 : rightWidthRef.current) + NAV_WIDTH;
      const newAvailable = newWindowWidth - constantWidths;
      const prevAvailable = prevAvailableWidthRef.current;

      // Guard against zero or negative available space
      if (prevAvailable <= 0 || newAvailable <= 0) return;

      const ratio = newAvailable / prevAvailable;

      // Only scale when available space changes significantly (>5%)
      if (Math.abs(ratio - 1) < 0.05) return;

      prevAvailableWidthRef.current = newAvailable;

      // Scale the file panel by the available-space ratio; ChatPanel (flex-1) gets the rest.
      // This preserves the same proportion of file vs session within the available space.
      //
      // Only a pane the reader sized by hand is scaled. A pane on the fair
      // split needs no scaling: the split is a function of the window width,
      // so it already followed the resize — scaling it too would move it
      // away from the split.
      const hasFiles = useFileEditorStore.getState().openFiles.length > 0;
      if (hasFiles && filePaneUserSizedRef.current) {
        const newFile = clampFileWidth(
          fileWidthRef.current * ratio,
          filePaneCeiling({
            windowWidth: newWindowWidth,
            sidebarWidth: sidebarWidthRef.current,
            rightWidth: rightPanelCollapsedRef.current ? 0 : rightWidthRef.current,
          }),
        );
        setFileWidth(newFile);
        localStorage.setItem(FILE_WIDTH_KEY, String(newFile));
      }
    };

    window.addEventListener("resize", handleWindowResize);
    return () => window.removeEventListener("resize", handleWindowResize);
  }, []);

  // Absorb chat-view overflow. ChatPanel (`flex-1`) takes the first wave of
  // pressure by itself; once it is pinned at MIN_CHAT_WIDTH every pane in the
  // row is `shrink-0`, so opening the right panel used to add `rightWidth`
  // pixels that nothing gave back and the row overflowed the window instead of
  // re-flowing. `fitPanesToViewport` decides who pays: file pane first, then
  // the right pane, never the agent list (see panelClamp.ts for why width is
  // the wrong thing to rank by).
  //
  // Not written to localStorage on purpose — the stored value stays whatever
  // the user dragged to, so a restart with the right panel collapsed gets the
  // maxed file pane back. The clamp is idempotent, so each state write below
  // converges rather than oscillating.
  useEffect(() => {
    if (!hasOpenFiles || !windowWidth) return;
    const fit = fitPanesToViewport({ windowWidth, sidebarWidth, fileWidth: renderedFileWidth, rightWidth: rightPaneWidth });
    if (fit.fileWidth !== renderedFileWidth) setFileWidth(fit.fileWidth);
    if (fit.rightWidth !== rightPaneWidth) setRightWidth(fit.rightWidth);
  }, [windowWidth, sidebarWidth, renderedFileWidth, rightPaneWidth, hasOpenFiles]);

  const openSettings = useCallback((tab: SettingsTabId = "profile") => {
    setSettingsInitialTab(tab);
    setSettingsOpen(true);
  }, []);

  // Account row → settings dialog (profile).
  const handleAvatarClick = useCallback(() => {
    openSettings("profile");
  }, [openSettings]);

  // Title-bar gateway switcher's "Details" button — same dialog, Gateway tab.
  const handleOpenGatewaySettings = useCallback(() => {
    openSettings("gateway");
  }, [openSettings]);

  // Leaving "app" does NOT quit the hosted session (keep-alive until Quit).
  // "settings" opens the dialog instead of swapping NavView.
  const handleViewChange = useCallback((view: NavView) => {
    if (view === "settings") {
      openSettings("profile");
      return;
    }
    setCurrentView(view);
  }, [openSettings]);

  // Views opened from outside the nav bar (e.g. the sidebar UserList starting
  // a user conversation, ADR-076 §决策 8). `currentView` is local state, so
  // the request travels through the layout store's seq contract and is
  // consumed exactly once — same pattern as the workspace-search focus
  // request in `WorkspaceExplorer`.
  const navViewRequestSeq = useLayoutStore((s) => s.navViewRequestSeq);
  const consumedNavViewRequestRef = useRef(0);
  useEffect(() => {
    if (navViewRequestSeq <= consumedNavViewRequestRef.current) return;
    consumedNavViewRequestRef.current = navViewRequestSeq;
    const target = useLayoutStore.getState().navViewRequest;
    if (!target) return;
    if (target === "settings") {
      openSettings("profile");
      return;
    }
    setCurrentView(target);
  }, [navViewRequestSeq, openSettings]);

  // MCP recommendation "open settings" also bumps settingsTabRequestSeq —
  // open the dialog so the tab request is consumed while SettingsPage mounts.
  const settingsTabRequestSeq = useLayoutStore((s) => s.settingsTabRequestSeq);
  const consumedSettingsOpenRef = useRef(0);
  useEffect(() => {
    if (settingsTabRequestSeq <= consumedSettingsOpenRef.current) return;
    consumedSettingsOpenRef.current = settingsTabRequestSeq;
    const tab = useLayoutStore.getState().settingsTabRequest;
    if (tab) openSettings(tab);
  }, [settingsTabRequestSeq, openSettings]);

  const aliveHostedAppIds = useLayoutStore((s) => s.aliveHostedAppIds);
  const openDocTabCount = useDocEditorStore((s) => s.openTabIds.length);

  // Drag streams (a 1000 Hz pointer, ~120 Hz trackpad) wound through the commit
  // budget: one width commit per frame, the latest position wins. The widths in
  // between describe a pointer position nobody ever saw painted.
  const commitSidebarWidth = useMemo(() => createCoalesced((w: number) => setSidebarWidth(w)), []);
  const commitRightWidth = useMemo(() => createCoalesced((w: number) => setRightWidth(w)), []);
  const commitFileWidth = useMemo(() => createCoalesced((w: number) => setFileWidth(w)), []);
  useEffect(
    () => () => {
      commitSidebarWidth.cancel();
      commitRightWidth.cancel();
      commitFileWidth.cancel();
    },
    [commitSidebarWidth, commitRightWidth, commitFileWidth],
  );

  // Sidebar resize handlers
  const handleMouseMove = useCallback((e: MouseEvent) => {
    e.preventDefault();
    if (!isResizing.current) return;
    const delta = e.clientX - startX.current;
    const rawWidth = startWidth.current + delta;

    if (currentWidthRef.current === AVATAR_SIDEBAR_WIDTH) {
      // In collapsed state — only expand when dragged back past MIN_SIDEBAR_WIDTH
      if (rawWidth >= MIN_SIDEBAR_WIDTH) {
        const newWidth = Math.min(rawWidth, MAX_SIDEBAR_WIDTH);
        currentWidthRef.current = newWidth;
        commitSidebarWidth.call(newWidth);
      }
      return;
    }

    if (rawWidth < MIN_SIDEBAR_WIDTH) {
      // Crossed below minimum — collapse to avatar width
      currentWidthRef.current = AVATAR_SIDEBAR_WIDTH;
      commitSidebarWidth.call(AVATAR_SIDEBAR_WIDTH);
    } else if (rawWidth > MAX_SIDEBAR_WIDTH) {
      currentWidthRef.current = MAX_SIDEBAR_WIDTH;
      commitSidebarWidth.call(MAX_SIDEBAR_WIDTH);
    } else {
      currentWidthRef.current = rawWidth;
      commitSidebarWidth.call(rawWidth);
    }
  }, [commitSidebarWidth]);

  const handleMouseUp = useCallback(() => {
    if (!isResizing.current) return;
    isResizing.current = false;
    document.body.style.userSelect = '';
    document.removeEventListener("mousemove", handleMouseMove);
    document.removeEventListener("mouseup", handleMouseUp);
    localStorage.setItem(SIDEBAR_WIDTH_KEY, String(currentWidthRef.current));
  }, [handleMouseMove]);

  const handleMouseDown = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    document.body.style.userSelect = 'none';
    isResizing.current = true;
    startX.current = e.clientX;
    startWidth.current = sidebarWidth;
    currentWidthRef.current = sidebarWidth;
    document.addEventListener("mousemove", handleMouseMove);
    document.addEventListener("mouseup", handleMouseUp);
  }, [handleMouseMove, handleMouseUp, sidebarWidth]);

  // Right panel resize handlers
  const handleMouseMoveRight = useCallback((e: MouseEvent) => {
    e.preventDefault();
    if (!isResizingRight.current) return;
    const delta = e.clientX - startXRight.current;
    const newWidth = Math.min(Math.max(startWidthRight.current - delta, MIN_RIGHT_WIDTH), MAX_RIGHT_WIDTH);
    currentWidthRefRight.current = newWidth;
    commitRightWidth.call(newWidth);
  }, [commitRightWidth]);

  const handleMouseUpRight = useCallback(() => {
    if (!isResizingRight.current) return;
    isResizingRight.current = false;
    document.body.style.userSelect = '';
    document.removeEventListener("mousemove", handleMouseMoveRight);
    document.removeEventListener("mouseup", handleMouseUpRight);
    localStorage.setItem(RIGHT_WIDTH_KEY, String(currentWidthRefRight.current));
  }, [handleMouseMoveRight]);

  const handleMouseDownRight = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    document.body.style.userSelect = 'none';
    isResizingRight.current = true;
    startXRight.current = e.clientX;
    startWidthRight.current = rightWidth;
    currentWidthRefRight.current = rightWidth;
    document.addEventListener("mousemove", handleMouseMoveRight);
    document.addEventListener("mouseup", handleMouseUpRight);
  }, [handleMouseMoveRight, handleMouseUpRight, rightWidth]);

  // File panel resize handlers — the drag ceiling is ChatPanel's floor, not a
  // fixed pixel cap (see `filePaneCeiling` in panelClamp.ts).
  /** Captured on mousedown, before any mousemove can read it. */
  const maxFileWidthRef = useRef(MIN_FILE_WIDTH);

  const handleMouseMoveFile = useCallback((e: MouseEvent) => {
    e.preventDefault();
    if (!isResizingFile.current) return;
    const delta = e.clientX - startXFile.current;
    const newWidth = clampFileWidth(startWidthFile.current - delta, maxFileWidthRef.current);
    currentWidthRefFile.current = newWidth;
    commitFileWidth.call(newWidth);
    // A drag is the reader sizing the pane by hand. From here on their width
    // wins over the fair split — the split is the DEFAULT, not a ceiling.
    setFilePaneUserSized(true);
  }, [commitFileWidth, setFilePaneUserSized]);

  const handleMouseUpFile = useCallback(() => {
    if (!isResizingFile.current) return;
    isResizingFile.current = false;
    document.body.style.userSelect = '';
    document.removeEventListener("mousemove", handleMouseMoveFile);
    document.removeEventListener("mouseup", handleMouseUpFile);
    // Persist the reader's OWN width. The pixels the right panel lent to the
    // file pane are on loan, not a choice: recording them would restore a
    // pane wider than the reader ever dragged it, on the next first open.
    localStorage.setItem(FILE_WIDTH_KEY, String(currentWidthRefFile.current));
  }, [handleMouseMoveFile]);

  const handleMouseDownFile = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    document.body.style.userSelect = 'none';
    isResizingFile.current = true;
    startXFile.current = e.clientX;
    // The drag starts from the width the pane is RENDERED with: the fair
    // split until the reader sizes it, and their own width afterwards.
    startWidthFile.current = renderedFileWidth;
    currentWidthRefFile.current = renderedFileWidth;
    // Ceiling for the drag: whatever the row can spare once ChatPanel has its
    // floor — the same function the overflow ladder agrees with (that
    // equivalence is asserted in panelClamp.test.ts), so a drag can no longer
    // produce a width the ladder would immediately take back.
    maxFileWidthRef.current = filePaneCeiling({ windowWidth, sidebarWidth, rightWidth: rightPaneWidth });
    document.addEventListener("mousemove", handleMouseMoveFile);
    document.addEventListener("mouseup", handleMouseUpFile);
  }, [handleMouseMoveFile, handleMouseUpFile, renderedFileWidth, sidebarWidth, rightPaneWidth, windowWidth]);

  // Safety: if anything still lands on the retired settings NavView, bounce
  // back to chat and open the dialog instead of a blank shell.
  useEffect(() => {
    if (currentView !== "settings") return;
    setCurrentView("chat");
    openSettings(settingsInitialTab);
  }, [currentView, openSettings, settingsInitialTab]);

  // ADR-130 §7.3: a shell is a tab in the editor pane, so closing the tab has
  // to end the PTY. The binding lives in `lib/shellTabs.ts` (one subscription,
  // every close path) and is installed once, here.
  useEffect(() => watchShellTabs(), []);

  // clean-style: title bar paints the same zone colours as the panels under
  // it (left tree / centre / right) so the strip merges into the flush shell.
  // Hosted `app` stays in the tree shell too — a full-bleed app pane hid the
  // left tree (and the retired NavBar dock), so there was no way back.
  const treeShellViews =
    currentView === "chat" ||
    currentView === "projects" ||
    currentView === "docs" ||
    currentView === "extensions" ||
    currentView === "app";
  // ── Command palette shortcuts: Alt+F (search) / Alt+N (create) ──
  // Window-level so they fire wherever the focus is (the same reason the
  // ADR-081 search shortcut lived here). The palette is rendered by
  // `AgentList`, which only exists in the tree shell — off that shell the
  // request would land in a store nobody renders, so hop to chat first.
  // These keys belonged to ADR-081's global search until now; that dialog
  // keeps its FileEditorPanel entry and its store, only the title-bar button
  // is hidden.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mode = paletteModeForShortcut(e);
      if (!mode) return;
      e.preventDefault();
      if (!treeShellViews) handleViewChange("chat");
      useLayoutStore.getState().setTreePalette({ open: true, mode });
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [treeShellViews, handleViewChange]);

  const titleRightZone =
    (currentView === "chat" &&
      !rightPanelCollapsed &&
      (!!selectedAgentId || (!!activeGroupId && !activeIsDm))) ||
    (currentView === "projects" && pmPanelOpen && !pmNoContainerPane) ||
    // Docs only — Apps home / hosted apps do not own Doc Settings.
    (currentView === "docs" && docPanelOpen)
      ? rightWidth
      : 0;

  return (
    <div className="flex h-full w-full flex-col bg-page-bg">
      {/* Custom title bar — on macOS, sits under the native traffic lights
          (titleBarStyle:"Overlay"). On Windows/Linux, decorations are
          disabled in Rust setup() so this is the only title bar. */}
      <TitleBar
        leftZoneWidth={treeShellViews ? sidebarWidth : undefined}
        rightZoneWidth={titleRightZone > 0 ? titleRightZone : undefined}
        view={currentView}
      />

      {/* ADR-052: the Gateway outage indicator only renders for
          *steady-state* drops. AppLayout is gated by `gatewayReady` in
          App.tsx, so by the time we get here SplashScreen has already
          pushed `status` to `connected`. Showing it for any state other
          than `error` would re-introduce the pre-SplashScreen-era flicker
          where the indicator appeared during the boot window despite
          SplashScreen orchestrating the startup correctly.

          It renders inside <TitleBar /> as a status chip — a drop after a
          sleep/wake network switch persists until the user acts, so the
          affordance must be permanent, but a full-width strip across the
          top of every view out-shouted the content it was reporting. */}

      {/* Main content area — `relative` is the positioning context for the
          hover drawer (`RightPanelDrawer`), which overlays the view row.

          This box MUST stay `overflow-hidden` and not become `overflow-clip`.
          It is a `flex-1` item of the column above it, and a flex item's
          automatic minimum size is content-based unless the item is a scroll
          container: `hidden` is one, `clip` is not. Switching it to `clip`
          let the row's min-height resolve to the chat pane's content height,
          which pushed the whole app taller than the window. The drawer's
          transformed overflow is contained one level down, inside its own
          abspos clip layer — see RightPanelDrawer.tsx. */}
      <div className="relative flex flex-1 overflow-hidden">
        {/* clean-style: no left icon NavBar — view switching lives in the
            left tree panel (AgentList / LeftShell). NavBar kept imported
            for hosted-app dock until that migrates into the tree. */}

        {/* clean-style shell: left tree (AgentList) stays mounted across
            chat / projects / docs / apps. Center pane swaps by currentView.
            Settings / hosted-app keep their own full-bleed layouts. */}
        {treeShellViews && (
          // clean-style: flush edge-to-edge (no rounded-xl glass ring).
          <div className="flex flex-1 overflow-hidden">
            <AgentList
              width={sidebarWidth}
              currentView={currentView}
              onViewChange={handleViewChange}
              onOpenSettings={handleAvatarClick}
            />

            <div
              className={splitHandleClass}
              onMouseDown={handleMouseDown}
              role="separator"
              aria-label={t("appLayout.ariaLabelResizeSidebar")}
            >
              <div className={splitHandleHitClass} />
            </div>

            {currentView === "chat" && (
              <>
                <MiddleChatPane agentId={selectedAgentId} groupId={activeGroupId} />

                {/* The grid is a view of ALL sessions, so the file pane —
                    one session's workbench — folds away with it, exactly as
                    the right panel does (`rightSlotOccupied`). Entering the
                    grid already closes the clean tabs
                    (`layoutStore.setChatGridOpen`); this gate also covers the
                    dirty ones, which are never closed silently. */}
                {hasOpenFiles && !chatGridOpen && (
                  <>
                    <div
                      className={splitHandleClass}
                      onMouseDown={handleMouseDownFile}
                      role="separator"
                      aria-label={t("appLayout.ariaLabelResizeFileEditor")}
                    >
                      <div className={splitHandleHitClass} />
                    </div>
                    <ChunkLoadBoundary
                      key={editorLoadAttempt}
                      fallback={
                        <div className="flex h-full w-full flex-col items-center justify-center gap-3 px-4 text-center">
                          <AlertTriangle className="h-6 w-6 text-warning" />
                          <p className="text-sm text-text-tertiary ">
                            {t("errorBoundary.title")}
                          </p>
                          <div className="flex items-center gap-2">
                            <button
                              type="button"
                              onClick={() => setEditorLoadAttempt((n) => n + 1)}
                              className="flex items-center gap-2 rounded-md bg-surface-hover px-3 py-1.5 text-sm font-medium text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
                            >
                              <RefreshCw className="h-4 w-4" />
                              {t("errorBoundary.retry")}
                            </button>
                            <button
                              type="button"
                              onClick={() => window.location.reload()}
                              className="flex items-center gap-2 rounded-md px-3 py-1.5 text-sm font-medium text-white"
                              style={{ backgroundColor: "var(--color-accent-strong)" }}
                              onMouseEnter={(e) => { e.currentTarget.style.filter = "brightness(0.85)"; }}
                              onMouseLeave={(e) => { e.currentTarget.style.filter = ""; }}
                            >
                              {t("errorBoundary.refreshPage")}
                            </button>
                          </div>
                        </div>
                      }
                    >
                      <Suspense
                        fallback={
                          <div
                            aria-hidden="true"
                            className={cn(CAPSULE_PANE_CN, "shrink-0 bg-right-panel")}
                            style={{ width: renderedFileWidth, paddingRight: filePaneGutter }}
                          />
                        }
                      >
                        <FileEditorPanel width={renderedFileWidth} rightGutter={filePaneGutter} />
                      </Suspense>
                    </ChunkLoadBoundary>
                  </>
                )}

                {!rightPanelCollapsed && !chatGridOpen && selectedAgentId && (
                  <RightPanel width={rightWidth} onResizeStart={handleMouseDownRight} activeTab={activeTab} onTabChange={setActiveTab} tabs={PINNED_PANEL_TABS} />
                )}

                {!rightPanelCollapsed && !chatGridOpen && !selectedAgentId && activeGroupId && !activeIsDm && (
                  groupPanelTab === "tasks" ? (
                    <GroupTasksPanel width={rightWidth} onResizeStart={handleMouseDownRight} />
                  ) : (
                    <GroupMembersPanel width={rightWidth} onResizeStart={handleMouseDownRight} />
                  )
                )}
              </>
            )}

            {currentView === "projects" && (
              <>
                <ProjectsView hideSidebar />
                {pmPanelOpen && !pmNoContainerPane && (
                  <PmSettingsPanel
                    width={rightWidth}
                    onResizeStart={handleMouseDownRight}
                    onClose={() => setPmPanelOpen(false)}
                  />
                )}
              </>
            )}

            {/* Global Docs|Apps|files|apps workbench — keep-alive across chat. */}
            {(currentView === "docs" ||
              currentView === "extensions" ||
              currentView === "app" ||
              aliveHostedAppIds.length > 0 ||
              openDocTabCount > 0) && (
              <div
                className={cn(
                  "relative min-w-0 overflow-hidden",
                  currentView === "docs" ||
                    currentView === "extensions" ||
                    currentView === "app"
                    ? "flex min-h-0 flex-1"
                    : "hidden",
                )}
                aria-hidden={
                  currentView !== "docs" &&
                  currentView !== "extensions" &&
                  currentView !== "app"
                }
              >
                <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
                  <GlobalWorkbench currentView={currentView} />
                  {/* Doc Settings belongs to Docs (and open files), not Apps. */}
                  {currentView === "docs" && docPanelOpen && (
                    <DocSettingsPanel
                      width={rightWidth}
                      onResizeStart={handleMouseDownRight}
                      onClose={() => setDocPanelOpen(false)}
                    />
                  )}
                </div>
              </div>
            )}
          </div>
        )}

        <RightPanelDrawer drawer={rightDrawer} width={rightWidth}>
          {rightDrawer.key ? drawerContent(rightDrawer.key) : null}
        </RightPanelDrawer>

        {/* The gutter's hint: the chevrons say "there is a panel over
            here" and breathe toward the direction it comes from. The
            button opens it for good — the hover only peeks. */}
        {edgePeekEnabled && (
          <button
            type="button"
            onClick={() => setRightPanelCollapsed(false)}
            aria-label={t("appLayout.ariaLabelOpenWorkspacePanel")}
            className="absolute right-0 top-0 bottom-0 z-10 flex w-4 items-center justify-center text-text-tertiary transition-colors hover:text-text-secondary"
          >
            <ChevronsLeft className="edge-peek-hint h-3.5 w-3.5" />
          </button>
        )}

        {/* clean-style 1B: far-right icon rail removed — Workspace/Setup/…
            segments live inside RightPanel. Group/PM/Doc settings rails
            also collapse (spacing-rail = 0). */}

      </div>

      {/* ADR-081: app-wide global search dialog (Ctrl+Shift+F). Fixed
          overlay; mounted regardless of current view. */}
      <GlobalSearchDialog onNavigate={handleViewChange} />

      {/* Setup / Status / Memory / Tasks / Debug left the right pane for this
          dialog; the title-bar capsule opens it (fixed overlay). */}
      <AgentPanelsDialog />

      {/* ADR-121 §6.4: the Save As target picker a hosted app's save asks for.
          Mounted once here; both the editor preview and the app canvas open it
          through `saveAsStore`. */}
      <SaveAsDialog />
      {/* app 的另存为落在 doc：选择器挂一次，两个 app 画布共用。 */}
      <DocSaveAsHost />

      {/* ADR-123 D5/D7: disk-watermark alarm. Mounted once here because
          AppLayout owns the view/tab state the "go clean" button has to
          switch — the dialog itself only reacts to the Gateway's event. */}
      <DiskAlarmDialog onOpenStorage={handleOpenGatewaySettings} />

      {/* Design doc 38 §5.5: macOS screen-recording guidance. Mounted once —
          Rust pushes the event whenever a screenshot was blocked. */}
      <ScreenPermissionDialog />

      {/* clean-style: settings as modal over the shell (not a NavView). */}
      <SettingsDialog
        open={settingsOpen}
        initialTab={settingsInitialTab}
        onClose={() => setSettingsOpen(false)}
      />

      {/* ADR-087 follow-up: "start a local Node?" — asked once per launch,
          answered once, then gone (no banner lifetime to maintain). */}
      <LocalNodeLaunchPrompt />

    </div>
  );
}

