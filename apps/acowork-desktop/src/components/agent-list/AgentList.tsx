import { useEffect, useState, useRef, useMemo, useCallback, useSyncExternalStore, Fragment } from "react";

import { agentReachable, useAgentStore } from "../../stores/agentStore";
import { isStaleOfflineNode } from "../nodes/nodeAvailability";
import { nodePlatformIcon } from "../nodes/nodePlatform";
import { useChatStore } from "../../stores/chatStore";
import { splitGroupsByKind, useProjectGroupStore, useUnreadChatTotal, type GroupBucket } from "../../stores/projectGroupStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useToast } from "../common/ToastProvider";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { CloneDialog } from "./CloneDialog";
import { PermissionDialog, type PermissionTarget } from "./PermissionDialog";
import { AgentLibraryDialog } from "./AgentLibraryDialog";
import { RemoteNodeEnrollDialog } from "../nodes/RemoteNodeEnrollDialog";
import { ConnectPhoneDialog } from "../settings/ConnectPhoneDialog";
import { PublishWizard } from "./PublishWizard";
import { CreateWizard } from "./CreateWizard";
import { AgentAvatar } from "../common/AgentAvatar";
import { AccentSwatches } from "../common/AccentSwatches";
import { CapsuleSegmented } from "../common/CapsuleSegmented";
import { Tooltip } from "../common/Tooltip";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  AVATAR_CSS,
  getAvatarPx,
  SIDEBAR_ROW_META_MIN_HEIGHT,
  TREE_LABEL_CN,
  listRowHover,
  sidebarRowCn,
  sidebarRowSelectedCn,
  sidebarRowTitleCn,
} from "../../lib/ui-styles";
import {
  COUNT_BADGE_NEUTRAL_CN,
  COUNT_BADGE_PLAIN_CN,
} from "../common/sidebarCountBadge";
import {
  SIDE_GUIDE_BANNER,
  SIDE_GUIDE_ROW,
  SIDE_GUIDE_ROW_PAD_CN,
  SIDE_GUIDE_ROW_SUB,
  SIDE_GUIDE_ROW_SUB_PAD_CN,
  TREE_GUIDE_NEST_CN,
  TREE_GUIDE_NEST_SUB_CN,
  TreeGuideBranch,
} from "../common/treeGuide";
import {
  ChatGroupIcon,
  ProjectGroupIcon,
  WorkflowGroupIcon,
} from "../common/sidebarGroupIcons";
import { CAPSULE_PANE_CN } from "../common/capsule";
import {
  SIDEBAR_GROUP_BANNER_CN,
  SIDEBAR_GROUP_HEADER_BTN_CN,
  SIDEBAR_GROUP_HEADER_ICON_CN,
  TREE_NEST_CN,
} from "../common/sidebarGroupBanner";
import { Play, Square, Trash2, Copy, Plus, Package, Bug, ChevronRight, ChevronLeft, Check, Globe, Palette, Settings, Server, Monitor, MessagesSquare, Contact, FolderKanban, Workflow, Eye, EyeOff, FileText, AppWindow, LayoutDashboard, RefreshCw, Smartphone, type LucideIcon } from "lucide-react";
import { instanceIdOf, type AgentInfo, type CardStyle, type CloneResponse, type NavView, type ShellAccess, type Theme } from "../../lib/types";
import { useStartLocalNode } from "../../hooks/useStartLocalNode";
import { openNodeShellTab } from "../../lib/shellTabs";
import { gatewayAddressOptions } from "../../lib/gatewayUrl";
import { startAgentAndSyncUI } from "../../lib/agent-start";
import { partitionAgentsByNode, nodeDisplayName } from "./partitionAgentsByNode";
import { agentsMidTurn, attentionByAgent } from "../../lib/sessionAttention";
import { outdatedNodeIds } from "../../lib/updatesApi";
import { anyUpdateAvailable, useUpdatesStore } from "../../stores/updatesStore";
import { useGatewayStore } from "../../stores/gatewayStore";
import { UserList, type UserListHandle } from "../user-list/UserList";
import { GroupAvatarStack } from "../chat/GroupAvatarStack";
import { MemberAvatar, sessionMembers, useResolvedMembers } from "../../views/pm/pmMembers";
import type { ChatSessionInfo } from "../../stores/chatSessionStore";
import { NewGroupDialog } from "../chat/NewGroupDialog";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { useAgentInboxStore } from "../../stores/agentInboxStore";
import { openBotFromStrip } from "../../lib/botOpenTarget";
import {
  PIN_REFRESH_MS,
  livePinnedIds,
  selectChatInbox,
  useLayoutStore,
} from "../../stores/layoutStore";
import { useAuthStore } from "../../stores/authStore";
import { useUserProfileStore } from "../../stores/userProfileStore";
import { UserAvatar } from "../common/UserAvatar";
import { UnifiedCommandPalette } from "../layout/UnifiedCommandPalette";
import { BrowseGalleryDialog } from "../apps/BrowseGalleryDialog";
import { usePmWorkflowStore, type PmActivePane } from "../../stores/pm/workflowStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmApprovalStore } from "../../stores/pm/approvalStore";
import { myActorId } from "../../lib/pm-actor";
import { ProjectAvatar } from "../common/ProjectAvatar";
import { SidebarEntityRow } from "../common/SidebarEntityRow";
import {
  ContextMenu,
  useContextMenu,
  type ContextMenuItem,
} from "../common/ContextMenu";
import { DocTreeSidebar } from "../../views/doc/DocTreeSidebar";
import { DocLibraryDialog } from "../../views/doc/DocLibraryDialog";
import { AppsTreeLeaves } from "./AppsTreeLeaves";
import { ThemeModeIcon } from "../../lib/themeModeIcons";
import { shellAccessLabelKey } from "../../lib/shellAccess";
import { ShellIcon } from "../common/ShellIcon";
import {
  DEFAULT_THEME_PACK,
  TINTED_PACKS,
  getActiveThemePack,
  packTint,
  setThemePack,
  subscribeThemePacks,
} from "../../styles/themePacks";

/** The three theme modes the account menu offers — the same three
 *  Settings ▸ Appearance lists, in the same order. */
const THEME_PICKER_ROWS: Theme[] = ["light", "dark", "system"];

/** A theme pack's preview dot — its tint, so the row shows what picking
 *  it does (the same preview the Settings radio group shows). */
function packDot(hue: number | null) {
  return (
    <span
      className="block h-3 w-3 rounded-full"
      style={{ backgroundColor: packTint(hue) ?? "var(--color-menu-icon)" }}
    />
  );
}

/** L1 tree sections in the clean-style left shell (prototype `tree-section`). */
type TreeL1 = "running" | "chat" | "todos" | "projects" | "workflows" | "docs" | "apps";

/**
 * PM 的三个根（My Todos / Projects / Workflows）共用同一个 NavView "projects"，
 * 只能靠 PM 当前面板区分。因此它们互斥展开：打开一个就收起另外两个，
 * 否则点 Workflows 会把 Projects 一起铺开，看上去像互相联动。
 */
const PM_L1_SECTIONS: readonly TreeL1[] = ["todos", "projects", "workflows"];

/** PM 当前面板 → 拥有它的 L1 根。 */
const PM_PANE_L1: Record<PmActivePane, TreeL1> = {
  projects: "projects",
  workflows: "workflows",
  dashboard: "todos",
};

interface AgentListProps {
  width?: number;
  /** clean-style: L1 tree sections drive view switching (no icon rail). */
  currentView?: NavView;
  onViewChange?: (view: NavView) => void;
  onOpenSettings?: () => void;
}

export function AgentList({ width, currentView = "chat", onViewChange, onOpenSettings }: AgentListProps) {
  const { t } = useTranslation();
  const isCollapsed = width !== undefined && width <= 80;
  const { selectedAgentId, loading, fetchAgents, selectAgent, stopAgent, uninstallAgent, fetchLatestSession } =
    useAgentStore();
  const agentsMap = useAgentStore((s) => s.agents);
  // ADR-130 §7.3: the icon opens a *tab* in the editor pane, exactly like a
  // file does. `openNodeShellTab` is the one place that pairs "tab opened"
  // with "PTY started"; the sidebar knows about neither.

  // ADR-014 derived view for the sidebar working dot — an agent shows the
  // dot when *any* of its cached sessions is not in `idle` (i.e. streaming,
  // waiting_approval, or paused). This is the IM-style "needs attention"
  // semantic: the dot disappears when everything is idle, regardless of
  // whether the agent process itself is running. It is a WORKING signal
  // only — there is deliberately no read/unread notion here, matching the
  // mobile agent row, so the two never disagree about what a dot means.
  //
  // Source: `chatStore.agentStates[aid].sessionStates[sid].sessionStatus`,
  // kept up-to-date by `fetchSessions`'s ADR-014 Pull repair and by MQTT
  // `session_status_changed` events. Agents that have never been opened
  // have an empty sessionStates map — they show no dot until the user
  // opens them.
  //
  // Agent-scoped and INDEPENDENT of which session is on screen: an agent
  // churning through tools is worth knowing about even while you read it,
  // and a `waiting_approval` session carries no new message to announce
  // itself — it would be invisible under a message-count rule.
  const sessionStatesByAgent = useChatStore((s) => s.agentStates);
  const busyAgentIds = useMemo(() => agentsMidTurn(sessionStatesByAgent), [sessionStatesByAgent]);

  // Update status, from the one snapshot the whole window reads
  // (`updatesStore`): the settings gear below wears a dot when anything —
  // shell, this Gateway host, or a node — can be upgraded, and each node's own
  // gear wears one when that node is behind. Both dots lead to the same place
  // the upgrade happens: the settings dialog, and a node's settings dialog.
  const updateSnapshot = useUpdatesStore((s) => s.snapshot);
  const updatePending = useUpdatesStore((s) =>
    anyUpdateAvailable(s.snapshot, s.shellUpdate),
  );
  // In local mode the Desktop's installer does the whole stack, so a node's
  // gear has nothing of its own to offer — the dot would point at a dialog
  // with no button in it.
  const ownsLocalStack = useGatewayStore((s) => s.localOwnership === "owned");
  const outdatedNodes = useMemo(
    () => (ownsLocalStack ? new Set<string>() : outdatedNodeIds(updateSnapshot)),
    [updateSnapshot, ownsLocalStack],
  );

  // The RED dot — "this agent is holding a turn open waiting for you", which is
  // a different fact from the emerald working dot above and is why it lives in
  // a different place (the avatar's corner, the slot the group-unread badge
  // uses). A parked approval / ask_question / iteration-limit pause expires on
  // its own, so an agent the user is not looking at has to announce it; the
  // emerald dot cannot, because streaming looks identical.
  //
  // Source and rules: [lib/sessionAttention.ts](../../lib/sessionAttention.ts).
  // Suppression is per (agent, session): the pending card of the session already
  // on screen needs no badge, while a sibling parked session still gets one.
  // Offline agents are excluded — their retained state is the last thing they
  // published, and a dead Runtime cannot be waiting for an answer.
  const attentionByAgentId = useMemo(() => {
    const visible = selectedAgentId
      ? {
          agentId: selectedAgentId,
          sessionId: sessionStatesByAgent[selectedAgentId]?.activeSessionId ?? null,
        }
      : undefined;
    const derived = attentionByAgent(sessionStatesByAgent, visible);
    // Liveness is the sidebar row's own fact (`agent.alive`, the Gateway's MQTT
    // verdict), so it is applied here rather than inside the pure rule.
    const isLive = (agentId: string) => agentsMap[agentId]?.meta?.alive === true;
    for (const agentId of [...derived.keys()]) {
      if (!isLive(agentId)) derived.delete(agentId);
    }
    return derived;
  }, [sessionStatesByAgent, selectedAgentId, agentsMap]);

  const agentsList = useMemo(() => Object.values(agentsMap).map((s) => s.meta), [agentsMap]);
  const unreadAgentIds = useAgentInboxStore((s) => s.unread);
  const setVisibleAgent = useAgentInboxStore((s) => s.setVisibleAgent);

  // Node topology snapshot — owned by `agentStore` so the Gateway
  // connection lifecycle (drop → markNodesOffline, rise → fetchNodes)
  // drives it from one place; the ADR-059 `bootstrapVersion` realtime
  // path below refetches it on per-node online/offline transitions.
  const nodes = useAgentStore((s) => s.nodes);

  // ADR-073 §4: collapsible per-node groups. Default = all collapsed
  // (empty Set = nothing expanded) so opening Chat L1 does not dump every
  // L2 node / agent list at once. State is component-local and resets on remount.
  const [expandedNodes, setExpandedNodes] = useState<Set<string>>(new Set());
  const toggleNode = useCallback((nodeId: string) => {
    setExpandedNodes((prev) => {
      const next = new Set(prev);
      if (next.has(nodeId)) next.delete(nodeId);
      else next.add(nodeId);
      return next;
    });
  }, []);

  const { addToast } = useToast();
  const agentMenu = useContextMenu<{ agentId: string }>();
  // The account row's own menu (switch account / node start / settings).
  const accountMenu = useContextMenu<undefined>();
  /** Which page of the account menu is showing — see `accountMenuItems`. */
  const [accountMenuPage, setAccountMenuPage] = useState<"root" | "gateway" | "theme">(
    "root",
  );
  // The two nested decisions the menu now hosts (they were two title-bar
  // popovers). Same store reads those popovers did, so the two doors never
  // disagree.
  const gatewayUrl = useSettingsStore((s) => s.gatewayUrl);
  const gatewayUrlHistory = useSettingsStore((s) => s.gatewayUrlHistory);
  const lastGoodUrl = useSettingsStore((s) => s.lastGoodUrl);
  const gatewayRows = gatewayAddressOptions(gatewayUrl, gatewayUrlHistory, lastGoodUrl);
  const theme = useSettingsStore((s) => s.theme);
  const setTheme = useSettingsStore((s) => s.setTheme);
  // The accent colour rides along in the same theme page — one place to
  // restyle the app, not two. Card style sits with them: same Appearance
  // surface Settings owns, reached without opening the full dialog.
  const accentColor = useSettingsStore((s) => s.accentColor);
  const customAccent = useSettingsStore((s) => s.customAccent);
  const setAccentColor = useSettingsStore((s) => s.setAccentColor);
  const cardStyle = useSettingsStore((s) => s.cardStyle);
  const setCardStyle = useSettingsStore((s) => s.setCardStyle);
  // Theme packs are DOM state (a class on <html>), not store state — the
  // same listener set Settings ▸ Appearance subscribes to, so the two
  // doors to one state never disagree.
  const activePack = useSyncExternalStore(subscribeThemePacks, getActiveThemePack);
  // Create-account palette action opens CreateAccountModal via <UserList>.
  const userListRef = useRef<UserListHandle>(null);
  const [searchQuery, setSearchQuery] = useState("");
  // Shared with `TitleBar`, which owns the two buttons that open it (the
  // left tree no longer has a header row of its own).
  const palette = useLayoutStore((s) => s.treePalette);
  const setPalette = useLayoutStore((s) => s.setTreePalette);
  const profile = useUserProfileStore((s) => s.profile);
  const account = useAuthStore((s) => s.account);
  // Phone pairing mints the token from the signed-in identity, so the entry
  // only exists for a logged-in account (same gate as the settings card).
  const loggedIn = useAuthStore((s) => s.status === "logged_in");
  // Agent library dialog. Both install entries — the `+` menu and an empty
  // node group — open the SAME component (PRD REQ-001); the node the empty
  // group represents is only a pre-selection now, because the target picker
  // moved into the dialog's footer (PRD D4).
  const [libraryDialog, setLibraryDialog] = useState<{ open: boolean; nodeId?: string }>({
    open: false,
  });
  const [remoteEnrollOpen, setRemoteEnrollOpen] = useState(false);
  const [connectPhoneOpen, setConnectPhoneOpen] = useState(false);

  // "Create account" menu item gate. Mirrors the same canInvite logic used
  // by the old user-list banner "+" (see ADR-076 §决策 6): admins always,
  // non-admins only while self-registration is open.
  const selfAccount = useAuthStore((s) => s.account);
  const registrationOpen = useAuthStore((s) => s.registrationOpen);
  const canInviteUser = selfAccount?.role === "admin" || registrationOpen;

  // Read the shared in-flight set from the store so the sidebar's
  // "starting…" badge and the ChatPanel Play button spinner see the
  // same dedup gate — see `useAgentStore.tryStartAgent`. Reading the Set
  // directly (not via a `has(id)` selector) keeps the row's other
  // selector subscriptions untouched.
  const startingAgentIds = useAgentStore((s) => s.startingAgentIds);

  // Confirm dialog state
  const [confirmDialog, setConfirmDialog] = useState<{
    open: boolean;
    title: string;
    message: string;
    confirmLabel: string;
    destructive: boolean;
    onConfirm: () => void;
  }>({
    open: false,
    title: "",
    message: "",
      confirmLabel: t("common.confirm"),
    destructive: false,
    onConfirm: () => { },
  });

  // ADR-087: agent/node permissions dialog target (owner/guests/visibility).
  const [permTarget, setPermTarget] = useState<PermissionTarget | null>(null);

  // Clone dialog state
  const [cloneSource, setCloneSource] = useState<{ agentId: string; packageId: string; agentName: string } | null>(null);

  // Publish wizard state
  const [publishTarget, setPublishTarget] = useState<{ agentId: string; agentName: string } | null>(null);

  // Create wizard state
  const [showCreateWizard, setShowCreateWizard] = useState(false);
  const [docLibraryCreateOpen, setDocLibraryCreateOpen] = useState(false);

  // ADR-059: realtime trigger for `/api/nodes` refetch. Every retained
  // `bootstrap-state` snapshot the Gateway republishes (incl. per-node
  // online/offline transitions) bumps this counter; the effect below
  // refetches the node topology so a kill turns the dot gray within ~1s
  // and a reboot turns it green again within ~1s — no 30s polling
  // fallback needed (the original loop polled both agents and nodes).
  const bootstrapVersion = useChatStore((s) => s.bootstrapVersion);

  // Inventory-change counter — bumped by the `inventory-changed` Tauri
  // event (see chatStore.ts listener) and by every MQTT transition into
  // `connected`. The Gateway sends a live (non-retained)
  // `acowork/desktop/inventory` signal whenever its aggregated
  // `installed_agents` table mutates (remote Node finishes install /
  // uninstall, Node replays its retained inventory on reconnect, HTTP
  // DELETE /api/agents/{id}); the connection edge is the catch-up for
  // signals missed while disconnected. On bump we refetch the list —
  // replaces the previous mount-fetch + 30s `setInterval` polling
  // fallback that left the sidebar stale until a tab-switch remount.
  const inventoryVersion = useChatStore((s) => s.inventoryVersion);

  useEffect(() => {
    // Initial mount fetch — populates the list before any realtime
    // signal arrives, and the only fetch path when MQTT is unavailable.
    fetchAgents();
  }, [fetchAgents]);

  // Realtime refetch on every inventory change (signal or reconnect).
  useEffect(() => {
    if (inventoryVersion === 0) return; // Skip the initial 0 (mount fetch already ran)
    fetchAgents();
  }, [inventoryVersion, fetchAgents]);

  // Refetch the node topology on mount and on every bootstrap snapshot
  // transition. `bootstrapVersion` increments drive the realtime path
  // (ADR-059: per-node online/offline transitions republish the
  // snapshot); the Gateway drop/rise edges are handled globally by
  // `applyGatewayTransition` → `markNodesOffline` / `fetchNodes`.
  useEffect(() => {
    void useAgentStore.getState().fetchNodes();
  }, [bootstrapVersion]);

  // Ensure every ready agent's latest session title is loaded so the
  // sidebar shows it without requiring the user to click the agent.
  //
  // Two scenarios produce a stuck "skeleton" placeholder otherwise:
  //   1. System Agent (and other auto-started agents) whose lifecycle
  //      never goes through `startAgentAndSyncUI` → `initSessionForAgent`,
  //      so `sessionTitle` is never populated.
  //   2. Agents whose startup scan outlasts the 10-retry budget inside
  //      `initSessionForAgent`. The skeleton would otherwise persist until
  //      the user happens to click the agent.
  //
  // We key the effect on the *set* of agents that still need a fetch
  // (alive && sessionTitle === undefined) — as a STRING, not as the array
  // the memo builds. `useMemo(..., [agentsMap])` hands back a fresh array on
  // every write to the agents map (a node re-asserts every agent's status on
  // its presence heartbeat, and the fetch below writes back into the same
  // map), so an array dependency re-fires the effect on every one of those
  // writes: a request storm that feeds itself. The joined key only changes
  // when the SET changes.
  // Bug B v3 fix: only gate on `alive` (the user-driven start
  // transition), not on `ready`. `ready` is pushed via MQTT retained
  // and arrives asynchronously to Runtime HTTP readiness. Previously,
  // if the sidebar list re-rendered with `ready=false`, we never
  // fetched the title even after the Runtime came up — the gate had
  // latched false. The fetcher `fetchLatestSession` now owns the 503
  // retry loop via `with503Retry`, so a transient 503 during the boot
  // window recovers transparently.
  //
  // The gate is `agentReachable`, the same one every other automatic read
  // asks: this loop runs once per agent on every launch, so it also has to
  // know that the agent's NODE is up — a retained `alive` can outlive the
  // machine that published it, and the read would then wait out the Gateway's
  // connect timeout for an answer nobody is going to send.
  const needsTitleKey = useMemo(() => {
    const ids: string[] = [];
    const state = { agents: agentsMap, nodes };
    for (const [id, storage] of Object.entries(agentsMap)) {
      if (
        agentReachable(state, id) &&
        storage.sessionTitle === undefined
      ) {
        ids.push(id);
      }
    }
    return ids.join("|");
  }, [agentsMap, nodes]);

  useEffect(() => {
    if (!needsTitleKey) return;
    for (const id of needsTitleKey.split("|")) {
      void fetchLatestSession(id);
    }
  }, [needsTitleKey, fetchLatestSession]);

  // ADR-087: "Create local Node" — spawns the bundled acowork-node on this
  // machine, bound to the signed-in account. The enrollment token is minted
  // and consumed inside the command; it never surfaces in the UI.
  const {
    starting: creatingNode,
    start: handleCreateLocalNode,
    conflictDialog: localNodeConflictDialog,
  } = useStartLocalNode();

  const handleStart = async (agentId: string) => {
    // tryStartAgent is the dedup gate — a second click inside the
    // 1-3s MQTT-online window returns false silently instead of
    // hitting the backend "already running" branch. The full
    // orchestrator runs inside the in-flight window so the sidebar
    // badge stays on through session init.
    try {
      const started = await useAgentStore.getState().tryStartAgent(agentId, {
        run: (id) => startAgentAndSyncUI(id),
      });
      if (!started) return;
      addToast({ type: "success", message: t("agentList.agentStarted") });
    } catch (e: any) {
      addToast({ type: "error", message: e?.message ?? String(e) });
    }
  };

  const handleDebugStart = async (agentId: string) => {
    try {
      const started = await useAgentStore.getState().tryStartAgent(agentId, {
        devMode: true,
        run: (id) => startAgentAndSyncUI(id),
      });
      if (!started) return;
      addToast({ type: "success", message: t("agentList.agentStartedDebug") });
    } catch (e: any) {
      addToast({ type: "error", message: e?.message ?? String(e) });
    }
  };

  const handleStop = async (agentId: string) => {
    const agent = agentsMap[agentId]?.meta;
    setConfirmDialog({
      open: true,
      title: t("agentList.titleStopAgent"),
      message: t("agentList.stopConfirm", { agent: agent?.name ?? agentId }),
      confirmLabel: t("agentList.confirmStop"),
      destructive: true,
      onConfirm: async () => {
        setConfirmDialog((prev) => ({ ...prev, open: false }));
        try {
          await stopAgent(agentId);
          addToast({ type: "success", message: t("agentList.agentStopped") });
        } catch (e) {
          addToast({ type: "error", message: t("agentList.errorFailedToStopAgent", { error: String(e) }) });
        }
      },
    });
  };

  const handleUninstall = (agentId: string) => {
    // ADR-077: System Agent is a regular bundled agent; no uninstall
    // guard. Removing it goes through the same confirm dialog as every
    // other agent.
    const agent = agentsMap[agentId]?.meta;
    setConfirmDialog({
      open: true,
      title: t("agentList.titleUninstallAgent"),
      message: t("agentList.uninstallConfirm", { agent: agent?.name ?? agentId }),
      confirmLabel: t("agentList.confirmUninstall"),
      destructive: true,
      onConfirm: async () => {
        setConfirmDialog((prev) => ({ ...prev, open: false }));
        try {
          await uninstallAgent(agentId);
          addToast({ type: "success", message: t("agentList.agentUninstalled") });
        } catch (e) {
          addToast({ type: "error", message: t("agentList.errorFailedToUninstallAgent", { error: String(e) }) });
        }
      },
    });
  };

  // Open the unified context menu. `useContextMenu.openAt` handles
  // preventDefault / stopPropagation / payload capture / selection snapshot
  // — see src/components/common/ContextMenu/useContextMenu.ts.
  const handleContextMenu = useCallback(
    (e: React.MouseEvent, agentId: string) => {
      agentMenu.openAt(e, { agentId });
    },
    [agentMenu],
  );

  const contextAgent = agentMenu.payload?.agentId
    ? agentsMap[agentMenu.payload.agentId]?.meta
    : undefined;

  // Memoised menu items. Built only when the resolved `contextAgent`
  // changes (so the Start / Stop / Uninstall variants flip correctly when
  // the user right-clicks a different agent) or when translations change.
  const agentMenuItems = useMemo<ContextMenuItem<{ agentId: string }>[]>(() => {
    const aid = agentMenu.payload?.agentId;
    if (!aid) return [];
    const items: ContextMenuItem<{ agentId: string }>[] = [];

    if (contextAgent && !contextAgent.alive) {
      items.push({
        key: "start",
        icon: <Play size={14} />,
        label: t("agentList.contextStart"),
        onClick: ({ payload }) => payload && handleStart(payload.agentId),
      });
      items.push({
        key: "start-debug",
        icon: <Bug size={14} />,
        label: t("agentList.contextStartInDebug"),
        variant: "warning",
        onClick: ({ payload }) => payload && handleDebugStart(payload.agentId),
      });
    }
    if (contextAgent && contextAgent.alive) {
      items.push({
        key: "stop",
        icon: <Square size={14} />,
        label: t("agentList.contextStop"),
        onClick: ({ payload }) => payload && handleStop(payload.agentId),
      });
    }
    // One entry for the whole bot surface: the panels dialog carries the
    // details, the permissions and every config page. It reads the SELECTED
    // agent, so a right-click on a bot that is not selected selects it first.
    items.push({
      key: "setup",
      icon: <Settings size={14} />,
      label: t("agentList.contextSetup"),
      onClick: ({ payload }) => {
        if (!payload) return;
        useAgentStore.getState().selectAgent(payload.agentId);
        useLayoutStore.getState().setActivePanelTab("setup");
        useLayoutStore.getState().setPanelsDialogOpen(true);
      },
    });
    items.push({
      key: "clone",
      icon: <Copy size={14} />,
      label: t("agentList.contextClone"),
      onClick: () => {
        if (!contextAgent) return;
        setCloneSource({
          // ADR-073: clone source is instance-scoped — the Gateway route
          // resolves through the installed table, so use the row's instance
          // key (aid) and never the package `agent_id` (ambiguous in
          // multi-instance deployments). The package id travels alongside
          // for naming/display only.
          agentId: aid,
          packageId: contextAgent.agent_id,
          agentName: contextAgent.name,
        });
      },
    });
    items.push({
      key: "publish",
      icon: <Package size={14} />,
      label: t("agentList.contextPublish"),
      onClick: () => {
        if (!contextAgent) return;
        setPublishTarget({
          // ADR-073: publish prepare/execute and avatar upload are
          // instance-scoped routes — use the row's instance key (aid).
          agentId: aid,
          agentName: contextAgent.name,
        });
      },
    });
    // ADR-077: System Agent gets the same context menu as every other
    // agent — including Uninstall. No special-case omission.
    if (contextAgent) {
      items.push({
        key: "uninstall",
        icon: <Trash2 size={14} />,
        label: t("agentList.contextUninstall"),
        variant: "danger",
        dividerBefore: true,
        onClick: ({ payload }) => payload && handleUninstall(payload.agentId),
      });
    }
    return items;
    // contextAgent is the only signal that changes which items appear;
    // handlers are stable references from React state machinery below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [agentMenu.payload?.agentId, contextAgent, t]);
  const filteredAgents = agentsList.filter((a) =>
    a.name.toLowerCase().includes(searchQuery.toLowerCase()),
  );

  // Project group chats (design 27 §4.4): one `project_group` session per
  // project, listed through the user service's chat surface. The section
  // hides itself when empty (local mode has no user service at all).
  const projectGroups = useProjectGroupStore((s) => s.groups);
  const dms = useProjectGroupStore((s) => s.dms);
  // Human conversations with speech nobody has read — the same number the nav
  // rail badge shows, used here for the "Bots & Users" L1 dot: with the strip
  // now only listing what needs the reader, an unread DM must still be visible
  // while its section is folded.
  const unreadChats = useUnreadChatTotal();
  const activeGroupId = useProjectGroupStore((s) => s.activeGroupId);
  const fetchGroups = useProjectGroupStore((s) => s.fetchGroups);
  const selectGroup = useProjectGroupStore((s) => s.selectGroup);
  const selfUserId = useAuthStore((s) => s.account?.user_id ?? "");
  // Chat L2 group bands (chat / project / workflow) start collapsed.
  const [collapsedSections, setCollapsedSections] = useState<Partial<Record<GroupBucket, boolean>>>({
    chat: true,
    project: true,
    workflow: true,
  });
  // Prototype left tree: Chat expanded by default; sibling L1s start collapsed.
  const [collapsedL1, setCollapsedL1] = useState<Record<TreeL1, boolean>>({
    running: false,
    chat: false,
    todos: true,
    projects: true,
    workflows: true,
    docs: true,
    apps: true,
  });
  const setPmActivePane = usePmWorkflowStore((s) => s.setActivePane);
  const pmActivePane = usePmWorkflowStore((s) => s.activePane);
  const pmProjects = usePmProjectStore((s) => s.projects);
  const selectedPmProject = usePmProjectStore((s) => s.selected);
  const selectPmProject = usePmProjectStore((s) => s.selectProject);
  const loadPmProjects = usePmProjectStore((s) => s.loadProjects);
  const pmWorkflows = usePmWorkflowStore((s) => s.workflows);
  const selectedPmWorkflow = usePmWorkflowStore((s) => s.selected);
  const selectPmWorkflow = usePmWorkflowStore((s) => s.selectWorkflow);
  const loadPmWorkflows = usePmWorkflowStore((s) => s.loadWorkflows);
  const approvalCount = usePmApprovalStore((s) => s.approvals.length);
  const loadApprovals = usePmApprovalStore((s) => s.load);
  // Empty string from the `?? ""` selfUserId path is not a real id — fall
  // through to the local `human` sentinel the same way dashboard does.
  const actorId = myActorId(selfUserId || undefined);
  const [newGroupOpen, setNewGroupOpen] = useState(false);
  const [browseGalleryOpen, setBrowseGalleryOpen] = useState(false);

  // Prefetch PM lists once so L1 leaves are ready when expanded.
  useEffect(() => {
    void loadPmProjects({ silent: true });
    void loadPmWorkflows({ silent: true });
  }, [loadPmProjects, loadPmWorkflows]);

  // Keep the 工作台 attention dot live even when the dashboard pane is closed.
  useEffect(() => {
    if (!actorId) return;
    void loadApprovals(actorId, { silent: true });
  }, [actorId, loadApprovals]);

  /** 展开某个 L1；PM 的三个根互斥（它们共享同一个视图）。 */
  const expandL1 = useCallback((key: TreeL1) => {
    setCollapsedL1((prev) => {
      const next = { ...prev, [key]: false };
      if (PM_L1_SECTIONS.includes(key)) {
        for (const s of PM_L1_SECTIONS) if (s !== key) next[s] = true;
      }
      return next;
    });
  }, []);

  // Keep the matching L1 expanded when view changes from outside (palette / deep link).
  useEffect(() => {
    const map: Partial<Record<NavView, TreeL1>> = {
      chat: "chat",
      docs: "docs",
      extensions: "apps",
      app: "apps",
    };
    // "projects" 由 PM 的三个根共享：展开哪一个取决于 PM 当前面板，
    // 只看 currentView 会把 Projects 一起展开（点 Workflows / My Todos 时）。
    const key = currentView === "projects" ? PM_PANE_L1[pmActivePane] : map[currentView];
    if (!key) return;
    expandL1(key);
  }, [currentView, pmActivePane, expandL1]);

  /** Toggle L1 expand/collapse and route the center pane (prototype tree). */
  const activateL1 = useCallback(
    (section: TreeL1, pane?: PmActivePane) => {
      const target: NavView =
        section === "chat" || section === "running"
          ? "chat"
          : section === "docs"
            ? "docs"
            : section === "apps"
              ? "extensions"
              : "projects";
      const alreadyHere = currentView === target;
      setCollapsedL1((prev) => {
        const next = {
          ...prev,
          // Same view → toggle; jumping from another view → always expand.
          [section]: alreadyHere ? !prev[section] : false,
        };
        // PM 的三个根互斥：打开一个就收起另外两个。
        if (PM_L1_SECTIONS.includes(section)) {
          for (const s of PM_L1_SECTIONS) if (s !== section) next[s] = true;
        }
        return next;
      });
      if (pane) setPmActivePane(pane);
      // L1 Projects / Workflows roots land on the home grid (clear selection),
      // matching Docs goDocHome / Apps selectedId=null.
      if (pane === "projects") selectPmProject(null);
      if (pane === "workflows") selectPmWorkflow(null);
      onViewChange?.(target);
    },
    [currentView, onViewChange, setPmActivePane, selectPmProject, selectPmWorkflow],
  );

  /**
   * 打开工作台（PM dashboard）。
   *
   * 它和另外两个 PM 根不同：项目 / 工作流是**可展开的清单**（点开看里面
   * 有哪些容器），工作台是一个**叶子**（点开就是一页三张卡片）。所以这里
   * 不走 `activateL1`（那是「切到某个根并展开它」的语义），而是：切面板、
   * 收起另外两个 PM 根、切视图。
   */
  const openDashboard = useCallback(() => {
    setPmActivePane("dashboard");
    setCollapsedL1((prev) => {
      const next = { ...prev };
      for (const s of PM_L1_SECTIONS) next[s] = s !== "todos";
      return next;
    });
    onViewChange?.("projects");
  }, [onViewChange, setPmActivePane]);

  /** New project / new workflow from the tree's trailing `+`.
   *
   * The create dialogs are hosted by `ProjectsView` (it only mounts while
   * `currentView === "projects"`), so the intent has to carry the pane with
   * it: switch to the matching PM pane, then raise the store flag. Same rule
   * as pm's own `+` menu — "入口即意图". */
  const openProjectCreate = useCallback(() => {
    setPmActivePane("projects");
    onViewChange?.("projects");
    usePmProjectStore.getState().openCreate();
  }, [onViewChange, setPmActivePane]);

  const openWorkflowCreate = useCallback(() => {
    setPmActivePane("workflows");
    onViewChange?.("projects");
    usePmWorkflowStore.getState().openCreate();
  }, [onViewChange, setPmActivePane]);

  /** Chat-tree leaves (bot / group / DM) must bring the center pane back to
   *  chat — L1 sections stay expanded across views, so selecting a bot while
   *  Docs/Apps is foreground used to update selection with no visible change.
   *  Also leave the multi-chat grid: re-picking the already-selected group
   *  (or bot) does not change `agentId|groupId`, so MiddleChatPane's
   *  selection-change effect never clears `chatGridOpen` on its own. */
  const showChatPane = useCallback(() => {
    onViewChange?.("chat");
    useLayoutStore.getState().setChatGridOpen(false);
  }, [onViewChange]);

  /** Open a group / DM session in the middle pane. Middle-pane exclusivity
   *  (see projectGroupStore docs): `activeGroupId` is the single active chat
   *  session, so an open bot chat is dropped first. */
  const openGroupSession = useCallback((sessionId: string) => {
    showChatPane();
    if (selectedAgentId) selectAgent(null);
    selectGroup(sessionId);
  }, [showChatPane, selectedAgentId, selectAgent, selectGroup]);

  /** Docs-tree leaves (library / folder / doc) same contract as chat leaves. */
  const showDocsPane = useCallback(() => {
    onViewChange?.("docs");
  }, [onViewChange]);
  useEffect(() => {
    void fetchGroups();
    // `fetchGroups` reads the signed-in user from the store and bails (empty
    // list) when it is still unknown. On a cold start — including the
    // window reload after logout/switchAccount — authStore restores the
    // session asynchronously, so the first run races an empty `selfUserId`.
    // Depending on it re-fetches once the account lands; without it the
    // group list and DM unread badges stay blank until a nav switch.
  }, [fetchGroups, selfUserId]);
  const visibleGroupsChats = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return q
      ? projectGroups.filter((g) => g.title.toLowerCase().includes(q))
      : projectGroups;
  }, [projectGroups, searchQuery]);
  // DMs are the same session row as a group and belong in the same strip, so
  // they take the same search pass. A DM has no title (the server never names
  // a two-person chat), so a search hides them — matching on a peer's display
  // name would need the directory this list does not hold.
  const visibleDms = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return q ? dms.filter((d) => d.title.toLowerCase().includes(q)) : dms;
  }, [dms, searchQuery]);
  // Three separate banners (自建群 / 项目群 / 工作流群) instead of one mixed
  // "Groups" band — they were indistinguishable to scan once a user had a few
  // of each. The bucket rule lives in `splitGroupsByKind`.
  const groupBuckets = useMemo(() => splitGroupsByKind(visibleGroupsChats), [visibleGroupsChats]);

  /** The top "Chat" L1 is an avatar strip, not a list: one circle per
   *  conversation that wants the reader right now — a bot mid-turn (its avatar
   *  spins), a bot whose last turn ended out of view (red dot), a group or DM
   *  with speech you have not read (red dot). Rows would repeat identity the
   *  "Bots & Users" section below already lists in full; the strip answers
   *  "anything for me?". Working bots come first: a turn in flight is the one
   *  thing that cannot wait for a scroll.
   *
   *  The bot and group circles share ONE row in DOM order bots-then-groups
   *  (`chat-strip-row`), so a wrap never leaves the two kinds in two columns
   *  that look like two separate lists. */
  // ── Conversation pins ────────────────────────────────────────────────
  // A pin is written by the store action that puts a conversation in the
  // foreground (`agentStore.selectAgent` / `projectGroupStore.selectGroup`),
  // so every way in is covered without this component watching for it. Here
  // the pins only decide Chat-section membership.
  const conversationPins = useLayoutStore((s) => s.conversationPins);

  // A pin that expires while the app sits still must still leave the strip,
  // so a re-render has to be forced. 30s granularity against the TTL: the
  // worst case is a row lingering half a minute, and the timer only exists
  // while something is actually held by a clock — a pin.
  const [pinNow, setPinNow] = useState(() => Date.now());
  const onClock = Object.keys(conversationPins).length > 0;
  useEffect(() => {
    if (!onClock) return;
    setPinNow(Date.now());
    const id = setInterval(() => setPinNow(Date.now()), 30_000);
    return () => clearInterval(id);
  }, [onClock, conversationPins]);
  const pinnedAgentIds = useMemo(
    () => livePinnedIds(conversationPins, "agent:", pinNow),
    [conversationPins, pinNow],
  );
  const pinnedGroupIds = useMemo(
    () => livePinnedIds(conversationPins, "group:", pinNow),
    [conversationPins, pinNow],
  );

  // The TTL counts "the whole TTL of being neither in front nor working", so
  // the pin of anything that IS one of those has to be refreshed while it is: a
  // bot watched for ten minutes used to burn its pin on screen, and the instant
  // its turn ended (busy -> idle) the row vanished — same for a long turn
  // finished off screen. Refreshing rewrites "the TTL from NOW", which is why
  // the countdown starts on leaving, not on going idle.
  // `liveKey` is a string so a re-render cannot restart the interval.
  const liveKeys = useMemo(() => {
    const inFront = currentView === "chat";
    const keys: string[] = [];
    if (inFront && selectedAgentId != null) keys.push(`agent:${selectedAgentId}`);
    if (inFront && activeGroupId != null) keys.push(`group:${activeGroupId}`);
    for (const id of busyAgentIds) keys.push(`agent:${id}`);
    return keys.join(",");
  }, [currentView, selectedAgentId, activeGroupId, busyAgentIds]);
  useEffect(() => {
    const keys = liveKeys ? liveKeys.split(",") : [];
    if (keys.length === 0) return;
    // Only rewrite a pin that is getting old: an unconditional write on every
    // interval (and every busy-set change) would restart this effect forever.
    const refresh = () => {
      const { conversationPins, pinConversation } = useLayoutStore.getState();
      const now = Date.now();
      for (const k of keys) {
        if (now - (conversationPins[k] ?? 0) > PIN_REFRESH_MS) pinConversation(k);
      }
    };
    refresh();
    const id = setInterval(refresh, PIN_REFRESH_MS / 2);
    return () => clearInterval(id);
  }, [liveKeys]);

  const inbox = useMemo(() => selectChatInbox({
    agents: agentsList,
    // DMs are the same session row as a group, so one input carries both —
    // `kind` is what tells the two apart when drawing the circle.
    groups: [...visibleGroupsChats, ...visibleDms],
    busyIds: busyAgentIds,
    unreadIds: unreadAgentIds,
    pinnedAgentIds,
    pinnedGroupIds,
    selfUserId,
  }), [
    agentsList,
    visibleGroupsChats,
    visibleDms,
    busyAgentIds,
    unreadAgentIds,
    pinnedAgentIds,
    pinnedGroupIds,
    selfUserId,
  ]);
  // An empty strip collapses to a bare header with no way in, so the
  // placeholder wins over the fold state: "add conversation" is always
  // reachable while there is nothing to show.
  const chatSectionEmpty = inbox.bots.length === 0 && inbox.groups.length === 0;
  // Whatever is in the foreground right now must be visible in this section —
  // otherwise picking a conversation from the "add conversation" picker can
  // land in a strip the user had folded, and the pick reads as "nothing
  // happened". Same for the placeholder: an empty strip collapses to a bare
  // header with no way in.
  const foregroundPinned =
    (selectedAgentId != null && pinnedAgentIds.has(selectedAgentId)) ||
    (activeGroupId != null && pinnedGroupIds.has(activeGroupId));
  const runningOpen = !collapsedL1.running || chatSectionEmpty || foregroundPinned;

  // Read == "its chat is on screen". Publishing that here is also what clears
  // the dot: the inbox never keeps a state the user cannot see the end of.
  useEffect(() => {
    setVisibleAgent(currentView === "chat" ? selectedAgentId : null);
  }, [currentView, selectedAgentId, setVisibleAgent]);

  // ADR-073 §4: partition agents by `node_id` so each
  // group renders below a collapsible 1/3-height header. Groups are
  // emitted in `nodes` order (Gateway's natural ordering); any agents
  // whose `node_id` is missing or unknown to the Gateway fall into a
  // trailing "unknown" bucket so they never silently disappear.
  const nodeGroups = useMemo(
    () => partitionAgentsByNode(filteredAgents, nodes),
    [filteredAgents, nodes],
  );

  // A search is an agent-first intent ("find agent X"), so agent-less node
  // groups are dropped while one is active — otherwise the matches are
  // buried under empty headers. Outside a search every node is listed, so
  // an empty node stays reachable (e.g. to install its first agent).
  const searching = searchQuery.trim().length > 0;
  // A node that has been silent past the display window is not a machine the
  // user can act on, it is a leftover record — so it is hidden by default
  // instead of sitting in the sidebar as a permanent "offline" row.
  //
  // Hidden, never removed: the count below stays on screen while the groups
  // are not, because revealing them is the only way to reach a ghost node's
  // settings dialog, and that dialog is where Delete lives. Hiding something
  // must not silently make it undeletable.
  const [showStaleNodes, setShowStaleNodes] = useState(false);
  const { visibleGroups, staleNodeCount } = useMemo(() => {
    const base = searching
      ? nodeGroups.filter((g) => g.agents.length > 0)
      : nodeGroups;
    // A group with no `node` is the unknown-node bucket — it carries agents
    // the Gateway could not place, so it is never a stale node and must
    // never be hidden.
    const isStaleGroup = (g: (typeof base)[number]) =>
      g.node != null && isStaleOfflineNode(g.node);
    return {
      visibleGroups: showStaleNodes ? base : base.filter((g) => !isStaleGroup(g)),
      staleNodeCount: base.filter(isStaleGroup).length,
    };
  }, [nodeGroups, searching, showStaleNodes]);

  const renderAgentItem = (agent: AgentInfo) => {
    // ADR-073: the sidebar row is an INSTANCE. `id` is the
    // canonical addressing key (instance_id, with legacy
    // agent_id fallback); `agent.agent_id` is display-only.
    const id = instanceIdOf(agent);
    // Sidebar title = the `fetchSessions`/`fetchLatestSession` snapshot
    // heuristic (`sessions[0]`). The snapshot is only taken at fetch time,
    // and the Runtime generates a session's title AFTER the row was listed
    // (or never re-pushes it after `updateSessionTitle`'s removal), so the
    // overlay mirrors that same latest session when it is the live one —
    // same `live ?? snapshot` rule the tab strip and status card use. No
    // overlay for `sessions[0]` → no-op, preserving `fetchLatestSession`
    // semantics exactly.
    const latestSid = agentsMap[id]?.sessions[0]?.session_id;
    const latestLiveTitle = latestSid
      ? sessionStatesByAgent[id]?.sessionStates[latestSid]?.title
      : undefined;
    const sessionTitle = latestLiveTitle?.trim() ? latestLiveTitle : agentsMap[id]?.sessionTitle;
    // ADR-087: set when the Gateway refused this agent's session calls.
    const accessDenied = agentsMap[id]?.accessDenied === true;
    // Why this row wears the red corner dot (null = it does not).
    const attention = attentionByAgentId.get(id) ?? null;

    return (
      <div
        key={id}
        className={cn(
          // Geometry comes from the shared entity-row tokens
          // (`lib/ui-styles.ts`): the bots list IS the reference row that pm's
          // project rows and doc's library rows render through
          // `SidebarEntityRow`. Collapsed keeps a zero gap so the avatar can
          // centre in the rail.
          sidebarRowCn,
          "cursor-pointer",
          isCollapsed && "gap-0",
          // The guide's mark pad is the elbow's other half — and the whole
          // guide is meaningless in the 64px rail, where nothing is indented.
          !isCollapsed && SIDE_GUIDE_ROW_SUB_PAD_CN,
          selectedAgentId === id ? sidebarRowSelectedCn : listRowHover,
        )}
        onClick={() => {
          showChatPane();
          selectAgent(id);
        }}
        onDoubleClick={() => {
          // Convenience: double-click a stopped agent to start it.
          // Running/starting agents ignore this — use context menu for Stop.
          if (!agent.alive && !startingAgentIds.has(id)) {
            void handleStart(id);
          }
        }}
        title={agent.alive ? undefined : t("agentList.doubleClickToStart")}
        onContextMenu={(e) => handleContextMenu(e, id)}
        role="listitem"
      >
        {!isCollapsed && <TreeGuideBranch {...SIDE_GUIDE_ROW_SUB} />}
        {/* Avatar — the attention badge rides its top-right corner, so the
            signal survives the collapsed sidebar (where the whole content
            column is width-0) and stays out of the emerald presence dot's slot.
            Same position and colour as the group rows' unread badge: on this
            surface a red corner dot already means "there is something here for
            you". */}
        <span className={cn("relative shrink-0", isCollapsed && "mx-auto")}>
          <Tooltip
            content={isCollapsed ? (agent.name) : ""}
            variant="plain"
            position="right"
            delayMs={0}
          >
            <AgentAvatar
              agentId={id}
              displayName={agent.name}
              avatarUrl={agent.avatar}
              version={agent.version}
              builtinAvatarId={agent.builtin_avatar}
              size={AVATAR_CSS}
              className={isCollapsed ? "mx-auto" : ""}
            />
          </Tooltip>
          {attention && (
            <span
              data-testid="agent-attention-dot"
              className="absolute -right-1 -top-1 h-2 w-2 rounded-full bg-danger-solid"
              title={t("agentList.dotAttention")}
              aria-label={t("agentList.dotAttention")}
            />
          )}
        </span>

        {/* Content area — width-collapsed when sidebar is collapsed to preserve item height */}
        <div className={cn("min-w-0 overflow-hidden", isCollapsed ? "w-0" : "flex-1")}>
            {/* Top row: name */}
            <div className="flex items-center justify-between gap-2">
              <div className="min-w-0 flex items-center gap-1.5">
                {/* `text-xs`, not an inline `var(--ui-font-size)`: every other
                    sidebar list (pm / doc / settings / extensions)
                    renders its row name at `text-xs`, and the agent name was
                    the lone 14px outlier, so the chat column read as a
                    different scale from the rest of the nav. */}
                <span className={cn(sidebarRowTitleCn, agent.alive ? "text-text " : "text-text-secondary ")}>{agent.name}</span>
                <span
                  title={busyAgentIds.has(id) && agent.alive ? t("agentList.dotBusy") : agent.alive ? t("agentList.dotOnline") : t("agentList.dotOffline")}
                  aria-label={busyAgentIds.has(id) && agent.alive ? t("agentList.dotBusy") : agent.alive ? t("agentList.dotOnline") : t("agentList.dotOffline")}
                  className={cn(
                    "h-1.5 w-1.5 shrink-0 rounded-full",
                    agent.alive ? "bg-ok-solid" : "bg-loading",
                    agent.alive && busyAgentIds.has(id) && "dot-breathing",
                  )}
                />
              </div>
            </div>
            {/* Bottom row: current session title.
                * `text-10` is the app's standard meta size (same as the pm
                * sidebar's badge / footer lines) and replaces the old
                * `calc(var(--ui-font-size) * 0.85)` magic number, which
                * resolved to ~11.9px — a size nothing else used.
                * min-height + animate-pulse skeleton locks the row height so
                * the agent name above does not jump when the async session
                * title loads. The min-height stays a calc() so it keeps
                * tracking --ui-font-size through the em-based token. */}
            <div
              className="mt-0.5 flex items-center text-[length:var(--ui-text-meta)]"
              style={{ minHeight: SIDEBAR_ROW_META_MIN_HEIGHT }}
            >
              {agent.alive ? (
                accessDenied ? (
                  // ADR-087: the Gateway refused every session call for
                  // this agent. Showing the pulse skeleton here was
                  // indistinguishable from "still loading" — the row
                  // animated forever while nothing could ever arrive.
                  <span
                    className="block truncate text-text-tertiary/70"
                  >
                    {t("agentList.noAccess")}
                  </span>
                ) : sessionTitle === undefined ? (
                  <span
                    aria-hidden
                    className={cn(
                      "block h-2.5 w-2/3 animate-pulse rounded",
                      selectedAgentId === id
                        ? "bg-modal-surface/40"
                        : "bg-surface-strong/60",
                    )}
                  />
                ) : (
                  <span className="block truncate text-text-tertiary">
                    {sessionTitle === null ? null : (sessionTitle || t("sessionTabBar.untitled"))}
                  </span>
                )
              ) : (
                // Stopped agents have no session title to fetch or display.
                <span aria-hidden="true" />
              )}
            </div>
          </div>
      </div>
    );
  };

  /** One group row — same SidebarEntityRow geometry as DM / agent rows;
   *  only the avatar differs (a circle of member circles). */
  const renderGroupRow = (g: (typeof projectGroups)[number]) => {
    const unread = selfUserId ? (g.unread?.[selfUserId] ?? 0) : 0;
    const active = activeGroupId === g.session_id;
    return (
      <SidebarEntityRow
        key={g.session_id}
        testId="group-row"
        guide={isCollapsed ? undefined : SIDE_GUIDE_ROW_SUB}
        titleAttr={g.title}
        selected={active}
        className={cn(isCollapsed ? "gap-0" : SIDE_GUIDE_ROW_SUB_PAD_CN)}
        onClick={() => openGroupSession(g.session_id)}
        avatar={
          <span className={cn("relative shrink-0", isCollapsed && "mx-auto")}>
            <GroupAvatarStack
              participants={g.participants}
              size={getAvatarPx()}
            />
            {/* Unread count on the avatar's top-right corner, the IM
                position the user rows use for the same signal. */}
            {unread > 0 && (
              <span className="absolute -right-1 -top-1 h-[17px] min-w-[17px] rounded-full bg-[var(--color-destructive)] px-1 text-center text-10 font-medium leading-[17px] text-white">
                {unread > 99 ? "99+" : unread}
              </span>
            )}
          </span>
        }
        title={g.title || g.session_id.slice(0, 8)}
        meta={g.last_message_preview ?? ""}
        titleClassName={active ? "text-text-primary" : undefined}
      />
    );
  };

  /** One collapsible L2 header + L3 rows (rows nest one step further). */
  const renderGroupSection = (
    bucket: GroupBucket,
    rows: (typeof projectGroups),
    Icon: typeof ChatGroupIcon,
  ) => {
    const collapsed = collapsedSections[bucket] ?? true;
    return (
      <div data-testid={`group-section-${bucket}`}>
        <div className={cn("relative", SIDEBAR_GROUP_BANNER_CN)}>
          {!isCollapsed && <TreeGuideBranch {...SIDE_GUIDE_BANNER} />}
          <button
            type="button"
            onClick={() => setCollapsedSections((c) => ({ ...c, [bucket]: !collapsed }))}
            aria-expanded={!collapsed}
            aria-label={t(`agentList.${bucket}GroupsBanner`)}
            data-testid={`group-header-${bucket}`}
            className={SIDEBAR_GROUP_HEADER_BTN_CN}
          >
            <span className={SIDEBAR_GROUP_HEADER_ICON_CN}>
              <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden />
            </span>
            <span className={TREE_LABEL_CN}>{t(`agentList.${bucket}GroupsBanner`)}</span>
            <ChevronRight
              className={cn(
                "h-3 w-3 shrink-0 text-text-tertiary transition-transform duration-150",
                !collapsed && "rotate-90",
              )}
            />
            <span className={cn("ml-auto leading-none", COUNT_BADGE_PLAIN_CN)}>
              {rows.length}
            </span>
          </button>
        </div>
        {!collapsed && (
          <div className={cn(TREE_NEST_CN, !isCollapsed && TREE_GUIDE_NEST_SUB_CN)}>
            {rows.map(renderGroupRow)}
          </div>
        )}
      </div>
    );
  };

  /**
   * The account menu, as a two-page menu: the root page (switch account /
   * nodes / settings) and one "pick a value" page per nested decision. The
   * gateway switcher and the appearance popover used to be two icon buttons
   * in the title bar; they are two pages here instead, so the window chrome
   * stays empty and the controls sit with the account they apply to.
   *
   * `keepOpen` on the page-opening rows is what makes the swap work: the
   * menu stays up, only its `items` change.
   */
  const accountMenuItems = (): ContextMenuItem<undefined>[] => {
    if (accountMenuPage === "gateway") {
      return [
        {
          key: "gateway-back",
          icon: <ChevronLeft size={14} />,
          label: t("common.back"),
          keepOpen: true,
          onClick: () => setAccountMenuPage("root"),
        },
        ...gatewayRows.map((url) => ({
          key: `gateway-pick:${url}`,
          icon: url === gatewayUrl ? <Check size={14} /> : <Globe size={14} />,
          label: url,
          onClick: () => void useSettingsStore.getState().switchGateway(url),
        })),
      ];
    }
    if (accountMenuPage === "theme") {
      return [
        {
          key: "theme-back",
          icon: <ChevronLeft size={14} />,
          label: t("common.back"),
          keepOpen: true,
          onClick: () => setAccountMenuPage("root"),
        },
        {
          key: "theme-mode-header",
          label: t("settings.theme"),
          header: true,
          onClick: () => {},
        },
        ...THEME_PICKER_ROWS.map((value) => ({
          key: `theme-pick:${value}`,
          icon: <ThemeModeIcon mode={value} />,
          label: t(`settings.${value}`),
          trailingIcon: value === theme ? <Check size={14} /> : undefined,
          // The menu stays up: theme mode AND colour theme live in this
          // one list, so picking one must not close the door on the other.
          keepOpen: true,
          onClick: () => setTheme(value),
        })),
        {
          key: "theme-pack-header",
          label: t("settings.themePack"),
          header: true,
          dividerBefore: true,
          onClick: () => {},
        },
        {
          key: `theme-pack:${DEFAULT_THEME_PACK}`,
          icon: packDot(null),
          label: t("settings.themeDefault"),
          trailingIcon: activePack === DEFAULT_THEME_PACK ? <Check size={14} /> : undefined,
          keepOpen: true,
          onClick: () => setThemePack(DEFAULT_THEME_PACK),
        },
        ...TINTED_PACKS.map((pack) => ({
          key: `theme-pack:${pack.id}`,
          icon: packDot(pack.hue),
          label: pack.name,
          trailingIcon: activePack === pack.id ? <Check size={14} /> : undefined,
          keepOpen: true,
          onClick: () => setThemePack(pack.id),
        })),
        {
          key: "card-style-header",
          label: t("settings.cardStyle"),
          header: true,
          dividerBefore: true,
          onClick: () => {},
        },
        {
          key: "card-style-picker",
          // Two options side-by-side — Flat / Shadow — so the row costs one
          // capsule of height instead of two stacked radio rows.
          content: (
            <CapsuleSegmented<CardStyle>
              ariaLabel={t("settings.cardStyle")}
              semantics="radio"
              grow
              className="w-[168px]"
              value={cardStyle}
              onChange={setCardStyle}
              items={[
                {
                  key: "flat",
                  label: t("settings.cardStyleFlat"),
                  testId: "account-card-style-flat",
                },
                {
                  key: "shadow",
                  label: t("settings.cardStyleShadow"),
                  testId: "account-card-style-shadow",
                },
              ]}
            />
          ),
          onClick: () => {},
        },
        {
          key: "accent-header",
          label: t("settings.accentColor"),
          header: true,
          dividerBefore: true,
          onClick: () => {},
        },
        {
          key: "accent-swatches",
          // The eleven presets plus the custom slot = twelve swatches, laid
          // out 4 × 3: one 12-wide strip does not fit the menu's width.
          content: (
            <AccentSwatches
              value={accentColor}
              customColor={customAccent}
              onChange={setAccentColor}
              className="grid-cols-4 w-[168px] gap-x-2 gap-y-3"
            />
          ),
          onClick: () => {},
        },
      ];
    }
    return [
      {
        key: "switch-account",
        icon: <RefreshCw size={14} />,
        label: t("account.switchAccount"),
        onClick: () => void useAuthStore.getState().switchAccount(),
      },
      {
        key: "switch-gateway",
        icon: <Globe size={14} />,
        label: t("titleBar.switchGatewayServer"),
        dividerBefore: true,
        keepOpen: true,
        onClick: () => setAccountMenuPage("gateway"),
      },
      {
        key: "switch-theme",
        icon: <Palette size={14} />,
        label: t("titleBar.switchTheme"),
        keepOpen: true,
        onClick: () => setAccountMenuPage("theme"),
      },
      {
        key: "start-local-node",
        icon: <Server size={14} />,
        label: t("agentList.createLocalNode"),
        dividerBefore: true,
        onClick: () => void handleCreateLocalNode(),
      },
      {
        key: "start-remote-node",
        icon: <Monitor size={14} />,
        label: t("agentList.enrollRemoteNode"),
        onClick: () => setRemoteEnrollOpen(true),
      },
      ...(loggedIn
        ? [
            {
              key: "connect-phone",
              icon: <Smartphone size={14} />,
              // Same string as the settings section it mirrors — one label
              // for the one feature, no second translation to keep in sync.
              label: t("settings.pairingTitle"),
              onClick: () => setConnectPhoneOpen(true),
            },
          ]
        : []),
      {
        key: "settings",
        icon: <Settings size={14} />,
        label: t("navBar.settings"),
        dividerBefore: true,
        onClick: () => onOpenSettings?.(),
      },
    ];
  };

  return (
    // The pane wears the shared capsule shell (`CAPSULE_PANE_CN`) like
    // every other view's left column — pm / doc / settings all draw a
    // full rounded frame here. The chat column used to draw only a right
    // hairline, so switching views made the frame appear and disappear
    // and the panes' edges never quite lined up.
    <div
      className={cn(CAPSULE_PANE_CN, "shrink-0 bg-nav-surface")}
      style={{ width: width ?? 240 }}
    >
      {localNodeConflictDialog}
      {/* No header row: the Search / + pair moved up into the title bar's
          left zone (`TitleBar`), which let the L1 roots (Chat / Bots / …)
          start one row higher. */}
      {searchQuery.trim() && (
        <div className="border-b border-border-divider px-3 py-1.5 text-11 text-text-tertiary">
          Filter: {searchQuery}
          <button
            type="button"
            className="ml-2 underline"
            onClick={() => setSearchQuery("")}
          >
            clear
          </button>
        </div>
      )}

      {/* clean-style left tree: L1 sections (Chat / MyTodos / Projects / …) */}
      <OverlayScrollbar role="list" aria-label={t("agentList.ariaLabelAgentList")}>
        {/* ── Chat (what is running right now) ── */}
        <div data-testid="tree-section-running" className="mb-0 pt-1">
          <TreeSectionHeader
            icon={MessagesSquare}
            label={t("navBar.chat")}
            count={inbox.bots.length + inbox.groups.length}
            collapsed={!runningOpen}
            // No `active`: the strip is a filtered view of the same chat pane
            // (its avatars call `showChatPane(); openBotFromStrip()`), so
            // "Bots & Users" is the one L1 that owns the chat view — two lit
            // L1s at once is what made the sidebar look multi-selected.
            onToggle={() => activateL1("running")}
          />
          {/* Empty strip → a placeholder that opens the conversation picker
              (bots / groups / people). The strip answers "anything for me?",
              so with nothing in it the row would otherwise be a header
              followed by nothing, and the reader had no way in from here. */}
          {runningOpen && chatSectionEmpty && (
            // Same 26px icon box as `TreeSectionHeader`, so the glyph sits on
            // the L1 icon column and the text lines up with the L1 label — a
            // bare `pl-3` row hung LEFT of its own parent.
            <button
              type="button"
              data-testid="chat-empty-add"
              onClick={() => setPalette({ open: true, mode: "chat" })}
              className="flex w-full items-center gap-1.5 py-1 pl-3 pr-3 text-left text-[length:var(--ui-text-chrome)] font-normal text-text-tertiary transition-colors hover:text-text-secondary"
            >
              <span className="flex h-[26px] w-[26px] shrink-0 items-center justify-center">
                <Plus className="h-3.5 w-3.5" aria-hidden />
              </span>
              <span className="min-w-0 truncate">{t("agentList.addConversation")}</span>
            </button>
          )}
          {/* One shared wrap: bots then groups, in that DOM order. */}
          {runningOpen && !chatSectionEmpty && (
            <div
              data-testid="chat-strip-row"
              className={cn(TREE_NEST_CN, "flex flex-wrap items-center gap-2 py-1")}
            >
              {/* Bots first, groups after — one shared wrap, so a long bot row
                  pushes a group to the next line instead of leaving a gap. */}
              {inbox.bots.length > 0 && (
                <>
                  {inbox.bots.map((agent) => {
                    const id = instanceIdOf(agent);
                    const working = busyAgentIds.has(id);
                    // Third case: pinned only — neither mid-turn nor unread. It
                    // must not borrow either label, and (below) must not borrow
                    // the unread dot.
                    const hasUnread = unreadAgentIds[id] === true;
                    const label = `${agent.name} — ${t(
                      working ? "agentList.dotBusy" : hasUnread ? "navBar.unreadMessages" : "agentList.recent",
                    )}`;
                    return (
                      <Tooltip key={id} content={label} variant="plain" position="right" delayMs={0}>
                        <button
                          type="button"
                          data-testid="chat-strip-bot"
                          aria-label={label}
                          onClick={() => {
                            showChatPane();
                            // Mid-turn / unread may be on a group-bound host
                            // or exec — open that surface, not always 1:1.
                            void openBotFromStrip(id);
                          }}
                          // The strip is the same list in a denser form, so it
                          // gets the same menu as the full row (the node
                          // group's): one agent menu, one set of items, no
                          // second copy to drift.
                          onContextMenu={(e) => handleContextMenu(e, id)}
                          className="relative inline-flex shrink-0 items-center justify-center rounded-full"
                        >
                          {/* Working = the avatar turns. `motion-reduce` keeps it
                              still for readers who asked for less motion — the
                              green dot on the full rows still says "alive". */}
                          <span
                            className={cn(
                              "block",
                              working && "animate-[spin_2.5s_linear_infinite] motion-reduce:animate-none",
                            )}
                          >
                            <AgentAvatar
                              agentId={id}
                              displayName={agent.name}
                              avatarUrl={agent.avatar}
                              version={agent.version}
                              builtinAvatarId={agent.builtin_avatar}
                              size={AVATAR_CSS}
                            />
                          </span>
                          {hasUnread && (
                            <span
                              aria-hidden
                              className="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full bg-[var(--color-destructive)]"
                            />
                          )}
                        </button>
                      </Tooltip>
                    );
                  })}
                </>
              )}
              {/* Groups and DMs come after the bots in the same row. A DM is
                  the same session row, but one face instead of a member grid. */}
              {inbox.groups.length > 0 && (
                <>
                  {inbox.groups.map((g) => {
                    const hasUnread = !!selfUserId && (g.unread?.[selfUserId] ?? 0) > 0;
                    const label = `${g.title || g.session_id.slice(0, 8)} — ${t(
                      hasUnread ? "navBar.unreadMessages" : "agentList.recent",
                    )}`;
                    return g.kind === "user_user" ? (
                      <DmStripCircle
                        key={g.session_id}
                        session={g}
                        me={selfUserId}
                        size={getAvatarPx()}
                        onOpen={() => openGroupSession(g.session_id)}
                      />
                    ) : (
                      <Tooltip key={g.session_id} content={label} variant="plain" position="right" delayMs={0}>
                        <button
                          type="button"
                          data-testid="chat-strip-group"
                          aria-label={label}
                          onClick={() => openGroupSession(g.session_id)}
                          className="relative inline-flex shrink-0 items-center justify-center rounded-full"
                        >
                          <GroupAvatarStack participants={g.participants} size={getAvatarPx()} />
                          {hasUnread && (
                            <span
                              aria-hidden
                              className="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full bg-[var(--color-destructive)]"
                            />
                          )}
                        </button>
                      </Tooltip>
                    );
                  })}
                </>
              )}
            </div>
          )}
        </div>

        {/* ── Bots & Users ── */}
        <div data-testid="tree-section-chat" className="mb-0 pt-1">
          <TreeSectionHeader
            icon={Contact}
            label={t("agentList.botsAndUsers")}
            count={agentsList.length + visibleGroupsChats.length}
            collapsed={collapsedL1.chat}
            active={currentView === "chat"}
            onToggle={() => activateL1("chat")}
            attention={unreadChats > 0}
            attentionLabel={t("navBar.unreadMessages")}
            attentionTestId="chat-unread-dot"
          />
          {!collapsedL1.chat && (
            <div className={cn(TREE_NEST_CN, !isCollapsed && TREE_GUIDE_NEST_CN)}>
              {loading && agentsList.length === 0 && (
                <div className="flex items-center justify-center py-8">
                  <div className="h-5 w-5 animate-spin rounded-full border-2 border-border-strong border-t-zinc-600 dark:border-t-zinc-300" />
                </div>
              )}

              {visibleGroups.map((group) => {
                const collapsed = !expandedNodes.has(group.nodeId);
                const nodeOnline = group.node?.online ?? false;
                return (
                  <Fragment key={group.nodeId}>
                    <NodeGroupHeader
                      nodeName={nodeDisplayName(group)}
                      os={group.node?.os}
                      online={nodeOnline}
                      statusLabel={t(
                        nodeOnline ? "settings.nodesOnline" : "settings.nodesOffline",
                      )}
                      collapsed={collapsed}
                      onToggle={() => toggleNode(group.nodeId)}
                      canManage={group.node?.can_manage !== false}
                      updateAvailable={outdatedNodes.has(group.nodeId)}
                      onManagePermissions={() =>
                        setPermTarget({
                          kind: "node",
                          id: group.nodeId,
                          name: nodeDisplayName(group),
                          online: group.node?.online,
                          canManage: group.node?.can_manage,
                        })
                      }
                      permissionsLabel={t("agentList.nodePermissions")}
                      compact={isCollapsed}
                      shellAccess={group.node?.shell_access}
                      onOpenShell={() =>
                        openNodeShellTab(group.nodeId, nodeDisplayName(group))
                      }
                      shellLabel={t(shellAccessLabelKey(group.node?.shell_access))}
                    />
                    {!collapsed && (
                      <div className={cn(TREE_NEST_CN, !isCollapsed && TREE_GUIDE_NEST_SUB_CN)}>
                        {group.agents.length === 0 &&
                          group.node?.can_manage !== false && (
                            <button
                              type="button"
                              onClick={() => setLibraryDialog({ open: true, nodeId: group.nodeId })}
                              disabled={!nodeOnline}
                              title={t("agentList.installAgent")}
                              data-testid="node-group-install"
                              className="flex w-full items-center gap-2 px-2 py-2 text-left text-xs text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:bg-transparent"
                            >
                              <Plus className="h-3.5 w-3.5 shrink-0" />
                              <span className="truncate">{t("agentList.installAgent")}</span>
                            </button>
                          )}
                        {group.agents.map((agent) => renderAgentItem(agent))}
                      </div>
                    )}
                  </Fragment>
                );
              })}

              {!loading && visibleGroups.length === 0 && (
                <div className="px-3 py-8 text-center text-xs text-text-tertiary ">
                  {agentsList.length === 0
                    ? t("agentList.noAgentsInstalled")
                    : t("agentList.noMatchingAgents")}
                </div>
              )}

              {!loading && staleNodeCount > 0 && (
                <button
                  type="button"
                  data-testid="agent-list-toggle-stale-nodes"
                  onClick={() => setShowStaleNodes((v) => !v)}
                  className="flex w-full items-center gap-2 px-3 py-2 text-left text-10 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary"
                >
                  {showStaleNodes ? (
                    <EyeOff className="h-3.5 w-3.5 shrink-0" />
                  ) : (
                    <Eye className="h-3.5 w-3.5 shrink-0" />
                  )}
                  <span className="truncate">
                    {showStaleNodes
                      ? t("agentList.hideInactiveNodes", { count: staleNodeCount })
                      : t("agentList.showInactiveNodes", { count: staleNodeCount })}
                  </span>
                </button>
              )}

              {selfUserId && (
                <>
                  {renderGroupSection("chat", groupBuckets.chat, ChatGroupIcon)}
                  {groupBuckets.project.length > 0 &&
                    renderGroupSection("project", groupBuckets.project, ProjectGroupIcon)}
                  {groupBuckets.workflow.length > 0 &&
                    renderGroupSection("workflow", groupBuckets.workflow, WorkflowGroupIcon)}
                </>
              )}

              {newGroupOpen && <NewGroupDialog onClose={() => setNewGroupOpen(false)} />}
              <UserList ref={userListRef} />
            </div>
          )}
        </div>

        {/* ── Dashboard / Projects / Workflows / Docs / Apps ── */}
        {/* 「我的待办」原来是一台分流器：展开成「项目任务 / 工作流任务」两行，
            点了把人送到两块跨容器看板。现在它是**工作台**——一个叶子，不再
            展开：工作流 / 项目 / 待我审批三张卡片一页摆完。

            叶子就没有 chevron、也没有 `aria-expanded`（`leaf` 模式）：没有
            可展开的东西就别声称有。 */}
        <div data-testid="tree-section-todos" className="mb-0 pt-1">
          <TreeSectionHeader
            leaf
            icon={LayoutDashboard}
            label={t("pm.dashboard")}
            collapsed={collapsedL1.todos}
            active={currentView === "projects" && pmActivePane === "dashboard"}
            onToggle={() => openDashboard()}
            attention={approvalCount > 0}
            attentionLabel={t("navBar.pendingReview")}
          />
        </div>
        <div data-testid="tree-section-projects" className="mb-0 pt-1">
          <TreeSectionHeader
            icon={FolderKanban}
            label={t("navBar.projects")}
            count={pmProjects.length}
            collapsed={collapsedL1.projects}
            active={currentView === "projects" && pmActivePane === "projects"}
            onToggle={() => activateL1("projects", "projects")}
          />
          {!collapsedL1.projects && (
            <div className={cn(TREE_NEST_CN, !isCollapsed && TREE_GUIDE_NEST_CN)}>
              {pmProjects.map((p) => {
                const selected =
                  selectedPmProject?.id === p.id && pmActivePane === "projects";
                return (
                  <SidebarEntityRow
                    key={p.id}
                    guide={isCollapsed ? undefined : SIDE_GUIDE_ROW}
                    className={isCollapsed ? undefined : SIDE_GUIDE_ROW_PAD_CN}
                    avatar={
                      <ProjectAvatar
                        project={p}
                        size={getAvatarPx()}
                        selected={selected}
                      />
                    }
                    title={p.title}
                    meta={p.description || undefined}
                    selected={selected}
                    onClick={() => {
                      setPmActivePane("projects");
                      selectPmProject(p.id);
                      onViewChange?.("projects");
                    }}
                  />
                );
              })}
              {pmProjects.length === 0 && (
                <div className="px-2 py-2 text-11 text-text-tertiary">{t("pm.emptyTitle")}</div>
              )}
              {/* Same trailing `+` as the Docs tree (new library): one
                  affordance per L1 list, at the end of the list. */}
              <div className="p-1.5">
                <button
                  type="button"
                  onClick={openProjectCreate}
                  data-testid="tree-projects-new"
                  aria-label={t("pm.newProject")}
                  title={t("pm.newProject")}
                  className="flex w-full items-center justify-center rounded-md px-0 py-[var(--ui-btn-py)] text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 focus-visible:bg-nav-control"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          )}
        </div>
        <div data-testid="tree-section-workflows" className="mb-0 pt-1">
          <TreeSectionHeader
            icon={Workflow}
            label={t("pm.workflows")}
            count={pmWorkflows.length}
            collapsed={collapsedL1.workflows}
            active={currentView === "projects" && pmActivePane === "workflows"}
            onToggle={() => activateL1("workflows", "workflows")}
          />
          {!collapsedL1.workflows && (
            <div className={cn(TREE_NEST_CN, !isCollapsed && TREE_GUIDE_NEST_CN)}>
              {pmWorkflows.map((w) => {
                const selected =
                  selectedPmWorkflow?.id === w.id && pmActivePane === "workflows";
                return (
                  <SidebarEntityRow
                    key={w.id}
                    guide={isCollapsed ? undefined : SIDE_GUIDE_ROW}
                    className={isCollapsed ? undefined : SIDE_GUIDE_ROW_PAD_CN}
                    avatar={
                      <ProjectAvatar
                        project={w}
                        scope="workflow"
                        size={getAvatarPx()}
                        selected={selected}
                      />
                    }
                    title={w.title}
                    meta={w.description || undefined}
                    selected={selected}
                    onClick={() => {
                      setPmActivePane("workflows");
                      selectPmWorkflow(w.id);
                      onViewChange?.("projects");
                    }}
                  />
                );
              })}
              {pmWorkflows.length === 0 && (
                <div className="px-2 py-2 text-11 text-text-tertiary">{t("pm.noWorkflowsYet")}</div>
              )}
              <div className="p-1.5">
                <button
                  type="button"
                  onClick={openWorkflowCreate}
                  data-testid="tree-workflows-new"
                  aria-label={t("pm.newWorkflow")}
                  title={t("pm.newWorkflow")}
                  className="flex w-full items-center justify-center rounded-md px-0 py-[var(--ui-btn-py)] text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 focus-visible:bg-nav-control"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          )}
        </div>
        <div data-testid="tree-section-docs" className="mb-0 pt-1">
          <TreeSectionHeader
            icon={FileText}
            label={t("navBar.docs")}
            collapsed={collapsedL1.docs}
            active={currentView === "docs"}
            onToggle={() => activateL1("docs")}
          />
          {!collapsedL1.docs && (
            <div
            className={cn(TREE_NEST_CN, !isCollapsed && TREE_GUIDE_NEST_CN)}
            data-testid="tree-docs-nest"
          >
              <DocTreeSidebar embedded onActivateView={showDocsPane} />
            </div>
          )}
        </div>
        <div data-testid="tree-section-apps" className="mb-0 pt-1">
          <TreeSectionHeader
            icon={AppWindow}
            label={t("navBar.extensions")}
            collapsed={collapsedL1.apps}
            active={currentView === "extensions" || currentView === "app"}
            onToggle={() => activateL1("apps")}
          />
          {!collapsedL1.apps && (
            <AppsTreeLeaves
              onBrowseGallery={() => setBrowseGalleryOpen(true)}
            />
          )}
        </div>
      </OverlayScrollbar>

      {/* clean-style account row: avatar + name (no email). TWO click
          targets: the identity opens the account menu, the gear opens the
          Settings dialog. The gear used to be part of one button, so both
          answers lived behind the same gesture. */}
      <div
        className={cn(
          // `pb-2` + a 44px row = the composer shell's bar (8px under it,
          // 44 tall), so the account avatar's centre sits on the composer's
          // `+` centre. Derived from the bar, never from the avatar's own
          // size: `pb-3.5` + `py-1` moved the avatar up as soon as it grew.
          "relative flex items-center gap-1 pb-2 pt-1",
          // Collapsed rail (64px) fits avatar + gear only — the 6px side
          // padding came out of the avatar's own width.
          isCollapsed ? "px-1" : "px-1.5",
        )}
      >
        <button
          type="button"
          onClick={(e) => {
            // Fixed anchor, not the cursor: the menu always opens at the
            // avatar's left edge, its bottom sitting on the row's top edge
            // (the flip-above logic then puts it just over the sidebar
            // footer). `firstElementChild` is the avatar itself — the row
            // is avatar (+ name) and nothing else.
            setAccountMenuPage("root");
            const avatar = e.currentTarget.firstElementChild?.getBoundingClientRect();
            accountMenu.openAt(
              e,
              undefined,
              avatar && avatar.width > 0 ? { x: avatar.left, y: avatar.top } : undefined,
            );
          }}
          className={cn(
            "flex min-h-[44px] items-center gap-2 rounded-md text-left transition-colors hover:bg-[var(--color-accent)]/10",
            // Expanded: the button grows and the name truncates inside it.
            // Collapsed rail (64px): the row's own padding plus the button's
            // padding left the avatar ~10px of box, and Tailwind's preflight
            // `img{max-width: 100%}` then squeezed the 26px avatar into that
            // 10px while its inline height stayed — a squashed ellipse. The
            // collapsed button keeps its width but drops its padding, so the
            // avatar gets its full 26px.
            isCollapsed ? "min-w-0 flex-1 px-0" : "min-w-0 flex-1 px-2",
          )}
          aria-label={t("account.menuAriaLabel")}
        >
          <UserAvatar
            displayName={account?.display_name ?? profile.displayName}
            avatarUrl={profile.backendAvatarUrl ?? null}
            builtinAvatarId={profile.backendBuiltinAvatarId ?? undefined}
            size={AVATAR_CSS}
            className="shrink-0"
          />
          {/* Same SIZE step as every other sidebar name (13px), but quiet:
              the account label is chrome, not content — it was the only
              `font-semibold` row in the tree and read as a shout next to
              the L1 captions. Normal weight + secondary colour.
              Two lines now: the display name alone identified nobody in a
              multi-account install and said nothing about which account you
              ARE, so the handle rides under it at meta size, with the role
              appended for an admin. The avatar keeps its size — the row grows
              to its content, the face does not. */}
          {!isCollapsed && (
            <span className="min-w-0 flex-1 leading-tight">
              <span className="block truncate text-[length:var(--ui-text-item)] font-normal text-text-secondary">
                {account?.display_name ?? profile.displayName}
              </span>
              {account && (
                <span className="block truncate text-[length:var(--ui-text-meta)] text-text-tertiary">
                  {`@${account.username}`}
                  {account.role === "admin" && ` · ${t("userList.roleAdmin")}`}
                </span>
              )}
            </span>
          )}
        </button>
        <button
          type="button"
          onClick={() => onOpenSettings?.()}
          className="relative flex h-9 w-9 shrink-0 items-center justify-center rounded-md transition-colors hover:bg-[var(--color-accent)]/10"
          aria-label={t("navBar.settings")}
        >
          <Settings className="h-3.5 w-3.5 shrink-0 text-text-tertiary" />
          {/* Same dot the sidebar's other "something needs you" rows use. It
              says only "there is an update in settings" — Settings → General →
              About is where the version and the button are. */}
          {updatePending && (
            <span
              data-testid="settings-update-dot"
              aria-label={t("settings.updateAvailableDot")}
              className="absolute right-1 top-1 h-2 w-2 rounded-full bg-[var(--color-destructive)]"
            />
          )}
        </button>
      </div>

      {/* Account menu — switch account, node start, settings. */}
      <ContextMenu
        isOpen={accountMenu.isOpen}
        menuProps={accountMenu.menuProps}
        payload={accountMenu.payload}
        selectionAtOpen={accountMenu.selectionAtOpen}
        onClose={accountMenu.close}
        items={accountMenuItems()}
      />

      {/* Unified context menu — items only depend on the right-clicked agent. */}
      <ContextMenu<{ agentId: string }>
        isOpen={agentMenu.isOpen}
        menuProps={agentMenu.menuProps}
        items={agentMenuItems}
        payload={agentMenu.payload}
        selectionAtOpen={agentMenu.selectionAtOpen}
        onClose={agentMenu.close}
      />

      {/* Agent library dialog — both install entries land here, so the Hub
          catalog, the local-file tab and the target-node picker exist once. */}
      <AgentLibraryDialog
        open={libraryDialog.open}
        initialNodeId={libraryDialog.nodeId}
        onClose={() => setLibraryDialog({ open: false })}
      />

      <RemoteNodeEnrollDialog
        open={remoteEnrollOpen}
        onClose={() => setRemoteEnrollOpen(false)}
      />

      {/* Phone pairing (方案③) — same card as Settings → My Profile. */}
      <ConnectPhoneDialog
        open={connectPhoneOpen}
        onClose={() => setConnectPhoneOpen(false)}
      />

      {/* Confirm dialog */}
      <ConfirmDialog
        open={confirmDialog.open}
        title={confirmDialog.title}
        message={confirmDialog.message}
        confirmLabel={confirmDialog.confirmLabel}
        destructive={confirmDialog.destructive}
        onConfirm={confirmDialog.onConfirm}
        onCancel={() => setConfirmDialog((prev) => ({ ...prev, open: false }))}
      />

      {/* ADR-087: node permissions dialog — a bot's own ACL moved into the
          Setup dialog's Permissions page. */}
      <PermissionDialog
        open={!!permTarget}
        target={permTarget}
        onClose={() => setPermTarget(null)}
        // ADR-075 D4: a rename lands in the node's identity.json and the
        // node republishes its info snapshot, so the Gateway's view is
        // already correct — re-pull it so the group header above stops
        // rendering the old name.
        onRenamedNode={() => void useAgentStore.getState().fetchNodes()}
        // A node delete is Gateway-side only, but it also drops the
        // projection rows of the agents that were hosted on it, so both
        // lists have to be re-pulled — otherwise the sidebar keeps showing
        // agents on a machine the Gateway no longer knows about.
        onNodeDeleted={() => {
          void useAgentStore.getState().fetchNodes();
          void useAgentStore.getState().fetchAgents();
          addToast({ type: "success", message: t("agentList.nodeDeleted") });
        }}
      />

      {/* Clone dialog */}
      <CloneDialog
        open={!!cloneSource}
        agentId={cloneSource?.agentId ?? ""}
        packageId={cloneSource?.packageId ?? ""}
        agentName={cloneSource?.agentName ?? ""}
        onCloned={(result: CloneResponse) => {
          setCloneSource(null);
          addToast({ type: "success", message: t("agentList.agentCloned", { agentId: result.agent_id }) });
          void fetchAgents().then(() => {
            // ADR-073: select by INSTANCE identity — the clone response
            // carries the new package id, so match the freshly installed
            // row through the manifest agent_id and select its instance key.
            const entry = Object.entries(useAgentStore.getState().agents).find(
              ([, s]) => s.meta.agent_id === result.agent_id,
            );
            if (entry) {
              showChatPane();
              selectAgent(entry[0]);
            }
          });
        }}
        onClose={() => setCloneSource(null)}
      />

      {/* Publish wizard */}
      <PublishWizard
        open={!!publishTarget}
        agentId={publishTarget?.agentId ?? ""}
        agentName={publishTarget?.agentName ?? ""}
        onClose={() => setPublishTarget(null)}
      />

      {/* Create wizard — owns its own target-node selection (ADR-113). */}
      <CreateWizard
        open={showCreateWizard}
        onCreated={(agentId) => {
          setShowCreateWizard(false);
          addToast({ type: "success", message: t("agentList.agentCreated", { agentId }) });
          void fetchAgents().then(() => {
            showChatPane();
            selectAgent(agentId);
          });
        }}
        onClose={() => setShowCreateWizard(false)}
      />

      <UnifiedCommandPalette
        open={palette.open}
        mode={palette.mode}
        startPickingProject={palette.pickProject}
        onClose={() => setPalette({ open: false, mode: palette.mode })}
        onNavigate={(view) => onViewChange?.(view)}
        onCreateAgent={() => setShowCreateWizard(true)}
        onInstallAgent={() => setLibraryDialog({ open: true })}
        onCreateGroup={
          selfAccount ? () => setNewGroupOpen(true) : undefined
        }
        onCreateLibrary={() => setDocLibraryCreateOpen(true)}
        onBrowseGallery={() => setBrowseGalleryOpen(true)}
        onCreateLocalNode={
          selfAccount && !creatingNode
            ? () => void handleCreateLocalNode()
            : undefined
        }
        onEnrollRemoteNode={
          selfAccount ? () => setRemoteEnrollOpen(true) : undefined
        }
        onCreateAccount={
          canInviteUser ? () => userListRef.current?.openCreate() : undefined
        }
        onPickAgent={(agentId) => {
          showChatPane();
          selectAgent(agentId);
        }}
        onPickGroup={(sessionId) => {
          showChatPane();
          if (selectedAgentId) selectAgent(null);
          selectGroup(sessionId);
        }}
      />

      {docLibraryCreateOpen && (
        <DocLibraryDialog
          mode="create"
          onClose={() => setDocLibraryCreateOpen(false)}
        />
      )}

      {browseGalleryOpen && (
        <BrowseGalleryDialog onClose={() => setBrowseGalleryOpen(false)} />
      )}
    </div>
  );
}

/**
 * ADR-073 §4: collapsible group header shown above each node bucket in
 * remote-mode view — compact (h-6 = 24px vs the agent row's ~56px), no
 * background, bordered top and bottom with the same divider color the
 * agent rows use, plus a chevron + the node display name. Click anywhere
 * on the row to toggle; default state is collapsed=false (expanded).
 *
 * The leading dot doubles as the node's online/offline badge: solid
 * emerald while the node's MQTT session is alive, solid gray once the
 * Gateway has marked it offline. `statusLabel` is surfaced through the
 * native `title` tooltip so the dot's meaning is discoverable on hover.
 */

/** One `user_user` circle in the Chat strip. A DM has ONE face — the peer —
 *  so it cannot borrow the group's member grid; it resolves the peer through
 *  the same directory resolver the chat header capsule uses
 *  (`TopContextCapsule`), which is also the only place the peer's display name
 *  can come from: the server never titles a two-person session. */
function DmStripCircle({
  session,
  me,
  size,
  onOpen,
}: {
  session: ChatSessionInfo;
  me: string;
  size: number;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const participants = session.participants;
  const members = useMemo(() => sessionMembers(participants), [participants]);
  const peer = useResolvedMembers(members).find((m) => m.instance_id !== me);
  const hasUnread = (session.unread?.[me] ?? 0) > 0;
  const label = `${session.title || peer?.displayName || session.session_id.slice(0, 8)} — ${t(
    hasUnread ? "navBar.unreadMessages" : "agentList.recent",
  )}`;
  return (
    <Tooltip content={label} variant="plain" position="right" delayMs={0}>
      <button
        type="button"
        data-testid="chat-strip-dm"
        aria-label={label}
        onClick={onOpen}
        className="relative inline-flex shrink-0 items-center justify-center rounded-full"
      >
        {peer ? (
          <MemberAvatar member={peer} size={size} />
        ) : (
          // Unresolved (directory not loaded yet) — an id-less placeholder
          // still keeps the slot's size, so the row does not jump when the
          // face arrives.
          <span className="rounded-full bg-surface-hover" style={{ width: size, height: size }} />
        )}
        {hasUnread && (
          <span
            aria-hidden
            className="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full bg-[var(--color-destructive)]"
          />
        )}
      </button>
    </Tooltip>
  );
}

/** Prototype `tree-header`: circle icon + label + chevron + optional count. */
function TreeSectionHeader({
  icon: Icon,
  label,
  count,
  collapsed,
  active,
  onToggle,
  leaf = false,
  attention = false,
  attentionLabel,
  attentionTestId = "tree-dashboard-approval-dot",
}: {
  icon: LucideIcon;
  label: string;
  count?: number;
  collapsed: boolean;
  active?: boolean;
  onToggle: () => void;
  /** Leaf row: no children to expand, so no chevron and no `aria-expanded`. */
  leaf?: boolean;
  /** Red attention dot (e.g. 工作台 has pending approvals). */
  attention?: boolean;
  attentionLabel?: string;
  /** The dot answers two different questions ("approvals?" on 工作台, "unread
   *  chat?" on Bots & Users), so the caller names it for the tests. */
  attentionTestId?: string;
}) {
  return (
    <button
      type="button"
      onClick={onToggle}
      {...(leaf ? {} : { "aria-expanded": !collapsed })}
      data-testid="tree-section-header"
      className={cn(
        // Same gutter + 26px icon box as the Search/+ header buttons so
        // L1 glyphs share one vertical axis with the search icon.
        // L1 is a CAPTION, not a peer of the rows under it: 12px
        // (`--ui-text-size`), medium, secondary colour. The entity rows
        // below it carry the primary colour at 13px, so the tree reads
        // "quiet section heading, louder item" — the depth comes from
        // size + colour + indent, not from shrinking anything.
        "flex h-8 w-full items-center gap-1.5 rounded-md px-3 text-left text-[length:var(--ui-text-size)] font-medium leading-none text-text-secondary",
        "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
        // The active L1 keeps the shared accent tint (`listRowSelectedTint`):
        // it marks the section that owns the current view, which is a
        // different signal from the grey wash on an entity row.
        active && !collapsed && "bg-[var(--color-accent)]/20 dark:bg-[var(--color-accent)]/25",
      )}
    >
      <span className="flex h-[26px] w-[26px] shrink-0 items-center justify-center text-text-secondary">
        <Icon className="h-3.5 w-3.5 shrink-0" aria-hidden />
      </span>
      <span className={TREE_LABEL_CN}>{label}</span>
      {!leaf && (
        <ChevronRight
          className={cn(
            "h-3 w-3 shrink-0 text-text-tertiary transition-transform duration-150",
            !collapsed && "rotate-90",
          )}
          aria-hidden
        />
      )}
      {count != null && (
        // The shared number-pill (`COUNT_BADGE_NEUTRAL_CN`), same as the L2
        // group banners below — an L1 count rendered as bare dimmed text
        // read as a different kind of element than the pill beside it.
        <span className={cn("ml-auto leading-none", COUNT_BADGE_NEUTRAL_CN)}>
          {count}
        </span>
      )}
      {attention && (
        // Beside the count, not instead of it: the dot says "something in
        // here needs you", the count still says how much there is.
        <span
          data-testid={attentionTestId}
          aria-label={attentionLabel}
          className={cn(
            "h-2 w-2 shrink-0 rounded-full bg-[var(--color-destructive)]",
            count == null && "ml-auto",
          )}
        />
      )}
    </button>
  );
}

interface NodeGroupHeaderProps {
  nodeName: string;
  /** Node platform (`NodeInfo.os`) — picks the row glyph. Missing when the
   *  caller may not see platform metadata (ADR-087 D5) or the Gateway
   *  predates the field: the row falls back to the desktop monitor. */
  os?: string;
  online: boolean;
  statusLabel: string;
  collapsed: boolean;
  onToggle: () => void;
  /** ADR-087: caller may manage this node → show the permissions icon. */
  canManage: boolean;
  /** Opens the node permissions dialog. */
  onManagePermissions: () => void;
  /** Tooltip for the permissions icon. */
  permissionsLabel: string;
  /** This node runs a version behind the release channel — the gear that
   *  hosts its upgrade wears the dot. (`canManage` already gates the gear:
   *  only a caller who may change the node is told it needs changing.) */
  updateAvailable?: boolean;
  /** Sidebar dragged down to the avatar rail (`AgentList`'s `isCollapsed`).
   *  The band is then 64px wide and cannot seat a glyph + a name + the gear:
   *  the row's `shrink-0` children overflowed the flex button and painted the
   *  monitor on top of the permissions gear. */
  compact: boolean;
  /** ADR-130 D3: the Gateway's five-way verdict. `undefined` = a Gateway
   *  older than the field, i.e. no shell feature → no icon at all. */
  shellAccess?: ShellAccess;
  /** Opens (or raises) this node's shell window. Only `granted` may call it. */
  onOpenShell: () => void;
  /** Tooltip/aria text for the shell icon — says *why* it is unavailable. */
  shellLabel: string;
}

function NodeGroupHeader({
  nodeName,
  os,
  online,
  statusLabel,
  collapsed,
  onToggle,
  canManage,
  onManagePermissions,
  permissionsLabel,
  updateAvailable,
  compact,
  shellAccess,
  onOpenShell,
  shellLabel,
}: NodeGroupHeaderProps) {
  const PlatformIcon = nodePlatformIcon(os);
  return (
    <div
      data-testid="node-group-header"
      className={cn("relative", SIDEBAR_GROUP_BANNER_CN, "text-left")}
    >
      {/* In the 64px rail nothing is indented and no nest paints a guide, so a
          branch here would hang from empty space. */}
      {!compact && <TreeGuideBranch {...SIDE_GUIDE_BANNER} />}
      {/* Collapse toggle — a real button filling the row; the permissions
          icon sits beside it (buttons must not nest). */}
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={!collapsed}
        aria-label={`Toggle node group: ${nodeName}`}
        title={statusLabel}
        className={cn(
          SIDEBAR_GROUP_HEADER_BTN_CN,
          compact && "gap-1 px-1",
        )}
      >
        {!compact && (
          <span className={SIDEBAR_GROUP_HEADER_ICON_CN}>
            <PlatformIcon className="h-3.5 w-3.5 shrink-0" aria-hidden />
          </span>
        )}
        {!compact && <span className={TREE_LABEL_CN}>{nodeName}</span>}
        <ChevronRight
          className={cn(
            "h-3 w-3 shrink-0 text-text-tertiary transition-transform duration-150",
            !collapsed && "rotate-90",
          )}
        />
        <span
          className={cn(
            "h-1.5 w-1.5 shrink-0 rounded-full",
            online ? "bg-ok-solid" : "bg-loading",
          )}
          aria-hidden
        />
      </button>
      {shellAccess !== undefined && shellAccess !== "denied" && !compact && (
        // ADR-130: only `granted` is actionable. The other three states still
        // render, disabled, because "why is there no button?" is a worse
        // answer than a greyed icon with the reason in its tooltip; `denied`
        // renders nothing at all (the settings gear beside it already says
        // everything the caller may know about this node).
        <button
          type="button"
          onClick={shellAccess === "granted" ? onOpenShell : undefined}
          disabled={shellAccess !== "granted"}
          title={shellLabel}
          aria-label={shellLabel}
          data-testid="node-shell-btn"
          data-shell-access={shellAccess}
          className={cn(
            "mr-1 flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-text-tertiary transition-colors",
            shellAccess === "granted"
              ? "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 hover:text-text-secondary"
              : "cursor-not-allowed opacity-40",
          )}
        >
          <ShellIcon className="h-3.5 w-3.5" />
        </button>
      )}
      {canManage && (
        <button
          type="button"
          onClick={onManagePermissions}
          title={permissionsLabel}
          aria-label={permissionsLabel}
          data-testid="node-permissions-btn"
          className={cn(
            "relative mr-1 flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 hover:text-text-tertiary",
            compact && "mr-0.5",
          )}
        >
          <Settings className="h-3.5 w-3.5" />
          {updateAvailable && (
            // Same dot as the sidebar's settings gear: the upgrade lives one
            // click inside this node's own settings dialog.
            <span
              data-testid="node-update-dot"
              aria-label={permissionsLabel}
              className="absolute right-0.5 top-0.5 h-2 w-2 rounded-full bg-[var(--color-destructive)]"
            />
          )}
        </button>
      )}
    </div>
  );
}
