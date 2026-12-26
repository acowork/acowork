import { useState, useEffect, useLayoutEffect, useRef, useCallback } from "react";
import { createPortal } from "react-dom";
import { useAgentStore } from "../../stores/agentStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { useChatStore } from "../../stores/chatStore";
import { useTranslation } from "../../i18n/useTranslation";
import type { WorkspaceDir } from "../../stores/workspaceStore";
import { useToast } from "../common/ToastProvider";
import { FolderOpen, FolderPlus, Trash2, Shield, ShieldOff, Home, Check } from "lucide-react";
import * as dialog from "@tauri-apps/plugin-dialog";
import { cn } from "../../lib/utils";
import { computeDropdownPlacement } from "../../lib/dropdownPosition";
import { menuItemHover, menuItemSelected } from "../../lib/ui-styles";
import { ToolbarDropdownTrigger } from "../common/ToolbarDropdown";
import { Tooltip } from "../common/Tooltip";
import { RemoteFolderPicker } from "./RemoteFolderPicker";
import { browseTargetFor, browseUsesOsDialog } from "./workspaceBrowse";

/** Stable empty list for the "this array is not ours" case (see the
 *  `workspaces` selector below) — a fresh `[]` per render would churn. */
const EMPTY_WORKSPACES: WorkspaceDir[] = [];

function workspaceDisplayName(dir: WorkspaceDir) {
  const name = (dir.alias?.trim() || dir.path).split(/[\\/]+/).filter(Boolean).pop() || dir.path;
  return name;
}

export function WorkspaceSelector({ dropDirection = "up", textHidden, readOnly, readOnlyTip, value, onChange }: { dropDirection?: "up" | "down"; textHidden?: boolean; readOnly?: boolean; /** Overrides the ADR-076 "shared session" tooltip when read-only — the Chat surface shows the same chip for a different reason (display mirror, not a share lock). */ readOnlyTip?: string; /** Draft mode (design 27 §4.5, Chat surface): the highlighted workspace id instead of the active session's. `undefined` falls back to the session-derived value so the chip still shows the agent's current workspace before the user picks one. */ value?: string; /** Draft mode: route a selection here (a per-message `session_config` suggestion) instead of writing the active session's workspace. When present, the picker becomes a controlled draft selector. */ onChange?: (workspaceId: string) => void }) {
  const { t } = useTranslation();
  const { selectedAgentId } = useAgentStore();
  // Node id of the machine hosting the selected agent instance — when set,
  // the RemoteFolderPicker browses that node's filesystem via the
  // Gateway's `/api/fs/browse?target=...` reverse proxy (ADR-055 L7-1).
  // Undefined for locally-spawned agents on the Gateway machine, in which
  // case the picker falls back to browsing the Gateway filesystem (same
  // machine, equivalent result).
  const agentNodeId = useAgentStore((s) =>
    selectedAgentId ? s.agents[selectedAgentId]?.meta?.node_id : undefined,
  );
  const agentAlive = useAgentStore((s) =>
    selectedAgentId ? Boolean(s.agents[selectedAgentId]?.meta?.alive) : false,
  );
  const nodes = useAgentStore((s) => s.nodes);
  // `?target=` names the machine a picked path belongs to — the agent's node,
  // whenever it has one (see workspaceBrowse.ts: reachability must never pick
  // the machine). `browsePicksOnThisMachine` is the *only* thing an endpoint
  // decides: whether Browse may open the OS folder dialog.
  const browseTargetNodeId = browseTargetFor(agentNodeId);
  // Note: we intentionally do NOT gate `fetchWorkspaces` on
  // `s.agents[selectedAgentId]?.meta?.lifecycle` here (ADR-085;
  // formerly `meta.ready`). Bug B v3 fix — the lifecycle push arrives
  // asynchronously to Runtime HTTP readiness. Gating on it caused the
  // workspace dropdown to flash "Loading…" forever when the user opened
  // the workspace panel during the first second after agent start.
  // Instead, the store's `fetchWorkspaces` now owns the 503 retry loop
  // (see `lib/httpRetry.ts`) so transient 503s during Runtime port
  // registration recover transparently.
  //
  // We DO short-circuit when `alive=false`: a stopped agent has no
  // Runtime HTTP endpoint, so `with503Retry` would spin ~60s of 503s and
  // pin the dropdown on "Loading…". Clear the slot and wait for start.
  const { gatewayUrl, gatewayMode } = useSettingsStore();
  const browsePicksOnThisMachine = browseUsesOsDialog(gatewayMode, agentNodeId, nodes);
  const { addToast } = useToast();
  const { sessionWorkspaceMap, loading, deniedReason: deniedReasonRaw, fetchWorkspaces, setSessionWorkspace, workspacesAgentId } =
    useWorkspaceStore();
  // The denial is a fact about the list that was fetched, so it travels with
  // the ownership tag: a 403 on the agent someone else just started must not
  // pin *this* agent's panel into the "not on the manage list" copy.
  const deniedReason = workspacesAgentId === selectedAgentId ? deniedReasonRaw : null;
  // The list is a single global array; only render the one that describes the
  // selected agent. A foreign array is worse than an empty one — its ids can
  // be clicked and written into this agent's session (see
  // `WorkspaceState.workspacesAgentId`). Stable module-level empty array so a
  // mismatch does not hand memoized rows a fresh identity per render.
  const workspaces = useWorkspaceStore((s) =>
    s.workspacesAgentId === selectedAgentId ? s.workspaces : EMPTY_WORKSPACES,
  );
  const activeSessionId = useChatStore((s) => {
    if (!selectedAgentId) return null;
    return s.getActiveSessionId(selectedAgentId);
  });
  const [open, setOpen] = useState(false);
  const [searchQuery, _setSearchQuery] = useState("");
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [showRemotePicker, setShowRemotePicker] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [menuPos, setMenuPos] = useState<{ top: number; left: number } | null>(null);

  // Current workspace ID for the active session (defaults to agent home).
  // Draft mode (`value`) overrides it with the composer's pending choice —
  // the Chat surface has no execution session to write yet, so a pick is
  // carried on the next message instead of mutating a session.
  const currentWsId = value ?? (activeSessionId
    ? (sessionWorkspaceMap[activeSessionId] ?? "__agent_home__")
    : "__agent_home__");

  // Fetch workspaces whenever the selected agent changes. The store
  // owns the 503 retry loop — see `lib/httpRetry.ts` and the comment
  // at the top of this component — so we do not need to gate on
  // agentReady (the MQTT-retained ready flag is asynchronous to
  // Runtime HTTP readiness and gating on it caused the workspace
  // dropdown to hang at "Loading…" forever).
  useEffect(() => {
    if (!selectedAgentId) {
      useWorkspaceStore.getState().reset();
      return;
    }
    if (!agentAlive) {
      // Leave `workspacesAgentId` null so the moment the agent comes
      // alive we fall through to fetchWorkspaces (claiming the slot
      // with this id while stopped would skip that refetch).
      useWorkspaceStore.setState({
        workspaces: [],
        workspacesAgentId: null,
        loading: false,
        deniedReason: null,
      });
      return;
    }
    // `workspacesAgentId` is in the dependency list on purpose: starting
    // another agent fetches for *that* agent and overwrites this one's slot
    // (the list is one global array). When it does, re-fetch so the current
    // agent's panel stops showing — and stop being able to pick — a foreign
    // workspace. The guard below is what keeps that from looping: once the
    // slot describes this agent, there is nothing to re-fetch.
    if (workspacesAgentId === selectedAgentId) return;
    void fetchWorkspaces(selectedAgentId);
  }, [selectedAgentId, workspacesAgentId, fetchWorkspaces, agentAlive]);
  // Close on outside click
  useEffect(() => {
    if (!open) return;
    const handler = (e: MouseEvent) => {
      const target = e.target as Node;
      // The menu is portalled to document.body, so it is NOT a descendant
      // of the trigger wrapper — testing only `ref` would close the menu on
      // the very first mousedown inside it.
      if (ref.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, [open]);

  // ── Dropdown placement ────────────────────────────────────────────
  // The menu used to be `absolute left-0` inside the trigger's `.relative`
  // wrapper. That is fine while the anchor sits in a wide column, but the
  // workspace panel is user-resizable and can be dragged narrower than the
  // menu's fixed `w-80` — the menu was then cropped, because the whole
  // right panel sits inside `CAPSULE_PANE_CN` (`overflow-hidden`), so the
  // overflow was clipped by the pane, not merely hidden.
  //
  // Fix mirrors ProfileTab / AgentSetupTab: portal the menu to
  // `document.body` with `position: fixed`, then place it by measurement.
  // Anchor on the trigger's RIGHT edge and pull left when the menu would
  // cross it — i.e. the menu's right edge stays flush with the trigger's
  // right edge and it grows leftward, out of the narrow panel.
  //
  // ponytail: recomputed on resize + capture-phase scroll only, so the
  // ceiling is "a panel drag moves the trigger but the user must reopen
  // the menu". Upgrade path: observe `ref.current` with a
  // ResizeObserver if live-tracking during a drag is ever needed.
  const computeMenuPos = useCallback(() => {
    const anchorEl = ref.current;
    const menuEl = menuRef.current;
    if (!anchorEl || !menuEl) return;
    const r = anchorEl.getBoundingClientRect();
    // offsetWidth/Height, not getBoundingClientRect on the menu: the
    // placement is inline `left/top`, so there is no transform to cancel.
    const placement = computeDropdownPlacement({
      anchor: { left: r.left, right: r.right, top: r.top, bottom: r.bottom },
      menuWidth: menuEl.offsetWidth,
      menuHeight: menuEl.offsetHeight,
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
      direction: dropDirection,
    });
    setMenuPos({ top: placement.top, left: placement.left });
  }, [dropDirection]);

  // Measure synchronously before paint: the menu must never be visible at
  // its un-measured (0,0) position, otherwise it flashes in the corner.
  useLayoutEffect(() => {
    if (open) computeMenuPos();
    else setMenuPos(null);
  }, [open, computeMenuPos]);

  // Re-measure when the menu's own size changes. The list fills in
  // asynchronously ("Loading..." -> rows), and with `dropDirection="up"`
  // (the chat toolbar) the height feeds straight into `top` — without this
  // the menu would sit at the height it had while still loading.
  useLayoutEffect(() => {
    const menuEl = menuRef.current;
    if (!open || !menuEl || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => computeMenuPos());
    ro.observe(menuEl);
    return () => ro.disconnect();
  }, [open, computeMenuPos]);

  useEffect(() => {
    if (!open) return;
    computeMenuPos();
    window.addEventListener("resize", computeMenuPos);
    // Capture-phase: catches the workspace panel's own scroll containers,
    // not just the window, so the menu stays glued to the trigger.
    window.addEventListener("scroll", computeMenuPos, true);
    return () => {
      window.removeEventListener("resize", computeMenuPos);
      window.removeEventListener("scroll", computeMenuPos, true);
    };
  }, [open, computeMenuPos]);

  const handleSelect = async (dir: WorkspaceDir) => {
    // Draft mode: record the choice on the composer's pending config.
    if (onChange) {
      onChange(dir.id);
      setOpen(false);
      return;
    }
    if (!selectedAgentId || !activeSessionId) return;
    await setSessionWorkspace(selectedAgentId, activeSessionId, dir.id);
    setOpen(false);
  };

  const handleBrowse = async () => {
    // Relay mode: server-side fs browse is blocked by the Gateway's
    // remote ACL (design doc 24 §7.2 — `/api/fs/browse` answers 404 to
    // relay-originated requests), and the local dialog is meaningless
    // for a remote workspace host. The browse button is disabled; the
    // user picks workspaces from the list or via agent-side paths.
    if (gatewayMode === "relay") {
      return;
    }
    // Browse the filesystem the picked path will live on (ADR-055 L7-1): the
    // in-app picker names the agent's node via `?target=`, so it works for a
    // LAN node, a relay/loopback-advertising remote node, and a Gateway on
    // another machine alike. The OS dialog is only valid when the path is on
    // *this* machine — see workspaceBrowse.ts.
    if (!browsePicksOnThisMachine) {
      setShowRemotePicker(true);
      return;
    }
    try {
      const selected = await dialog.open({ directory: true });
      if (selected && selectedAgentId) {
        const response = await fetch(`${gatewayUrl}/api/agents/${selectedAgentId}/workspaces`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            path: selected,
            alias: selected.split(/[\/]/).filter(Boolean).pop() || undefined,
            access: "read-only",
          }),
        });
        if (response.ok) {
          addToast({ type: "success", message: "Workspace added" });
          void fetchWorkspaces(selectedAgentId);
        } else {
          const err = await response.json().catch(() => null);
          addToast({
            type: "error",
            message: err?.error || `Failed to add workspace (HTTP ${response.status})`,
          });
        }
      }
    } catch {
      // User cancelled the OS folder dialog — not an error.
    }
  };

  const handleDelete = useCallback(async (id: string, name: string) => {
    if (!selectedAgentId || deletingId) return;
    setDeletingId(id);
    try {
      // If the deleted workspace is the one in view, fall back to agent home —
      // on the surface that owns the pick. Draft mode (Chat surface) clears
      // its own config; it must never write a session workspace, which is the
      // execution session's working directory.
      if (currentWsId === id) {
        if (onChange) onChange("__agent_home__");
        else if (activeSessionId) await setSessionWorkspace(selectedAgentId, activeSessionId, "__agent_home__");
      }
      const response = await fetch(`${gatewayUrl}/api/agents/${selectedAgentId}/workspaces/${id}`, {
        method: "DELETE",
      });
      if (response.ok) {
        addToast({ type: "success", message: `Removed ${name}` });
        void fetchWorkspaces(selectedAgentId);
      } else {
        addToast({ type: "error", message: "Failed to remove workspace" });
      }
    } catch (error) {
      addToast({ type: "error", message: `Failed to remove workspace: ${String(error)}` });
    } finally {
      setDeletingId(null);
    }
    setConfirmDelete(null);
  }, [selectedAgentId, gatewayUrl, addToast, fetchWorkspaces, deletingId, currentWsId, activeSessionId, setSessionWorkspace, onChange]);

  const handleToggleAccess = useCallback(async (dir: WorkspaceDir) => {
    if (!selectedAgentId) return;
    const newAccess = dir.access === "read-only" ? "read-write" : "read-only";
    try {
      const response = await fetch(`${gatewayUrl}/api/agents/${selectedAgentId}/workspaces/${dir.id}`, {
        method: "PUT",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ access: newAccess }),
      });
      if (response.ok) {
        addToast({ type: "success", message: `Access changed to ${newAccess === "read-write" ? "RW" : "RO"}` });
        void fetchWorkspaces(selectedAgentId);
      } else {
        addToast({ type: "error", message: "Failed to update access" });
      }
    } catch (error) {
      addToast({ type: "error", message: `Failed to update access: ${String(error)}` });
    }
  }, [selectedAgentId, gatewayUrl, addToast, fetchWorkspaces]);

  const filteredWorkspaces = workspaces.filter((w) =>
    !searchQuery.trim() ||
    w.path.toLowerCase().includes(searchQuery.toLowerCase()) ||
    (w.alias && w.alias.toLowerCase().includes(searchQuery.toLowerCase())),
  );

  // The label is NOT pre-truncated here: a fixed character budget ignores the
  // panel's actual width, so a 24-char name still overflows a narrow panel
  // and lands on the action buttons. The trigger's CSS `truncate` cuts it to
  // the width that is really available, ellipsis included.
  const currentWsName = currentWsId === "__agent_home__"
    ? "Agent Home"
    : currentWsId
      ? (() => {
        const w = workspaces.find((ws) => ws.id === currentWsId);
        if (!w) return t("workspace.defaultWorkspaceName");
        return workspaceDisplayName(w);
      })()
      : t("workspace.defaultWorkspaceName");

  return (
    <>
      <ToolbarDropdownTrigger
        icon={<FolderOpen size={14} />}
        label={currentWsName}
        collapseClass="tb-ws-text"
        tipClass="tb-ws-tip"
        tooltip={readOnly ? (readOnlyTip ?? t("chatPanel.readOnlySession")) : t("workspace.selectWorkspace")}
        open={open}
        onToggle={() => !readOnly && setOpen(!open)}
        wrapperRef={ref}
        textHidden={textHidden}
        btnId="ws"
        disabled={readOnly}
      >
        {/* Dropdown menu — portalled to document.body.
            The right panel sits inside `CAPSULE_PANE_CN` (`overflow-hidden`),
            so the old `absolute left-0 w-80` menu was *clipped by the pane*
            whenever the user dragged the panel narrower than 320px — not
            merely hidden. `position: fixed` + measured coords (menuPos,
            see computeMenuPos) lifts it above every clip; right-anchoring
            lets it grow leftward, out of the panel, instead of being cut.
            The portal target is document.body, so keeping this JSX inside
            the trigger's children has no effect on where it paints. */}
        {open && createPortal(
          <div
            ref={menuRef}
            className={cn(
              // Same frame as every other menu (the Reasoning-effort / model /
              // `+` popovers): `border-border-outer` draws the 1px edge that
              // separates the sheet from the page behind it. The soft
              // `border-black/[0.06]` this used to carry was invisible in
              // light mode — the workspace menu was the only popup without a
              // border line.
              "dialog-radius w-80 max-w-[calc(100vw-2rem)] overflow-hidden rounded-xl border border-border-outer bg-modal-surface shadow-[0_16px_48px_rgba(0,0,0,0.18)]",
              // Stay hidden until the layout effect has measured us,
              // otherwise the first frame paints at (0,0).
              menuPos ? "visible" : "invisible",
            )}
            style={{
              position: "fixed",
              top: menuPos?.top ?? 0,
              left: menuPos?.left ?? 0,
              zIndex: 100,
            }}
          >
            {/* Menu title */}
            <div className="px-3 pt-2.5 pb-1">
              <h2 className="text-sm font-normal text-text-secondary ">
                {t("workspace.title")}
              </h2>
            </div>
            <div className="border-t border-black/[0.04] dark:border-white/[0.06]" />

            {/* Workspace list */}
            <div className="max-h-[420px] overflow-y-auto py-1">
              {/* Agent Home — always first, cannot be deleted */}
              <button
                onClick={async () => {
                  // Draft mode: pick agent home as the pending config.
                  if (onChange) {
                    onChange("__agent_home__");
                    setOpen(false);
                    return;
                  }
                  if (!selectedAgentId || !activeSessionId) return;
                  await setSessionWorkspace(selectedAgentId, activeSessionId, "__agent_home__");
                  setOpen(false);
                }}
                className={cn(
                  "flex w-full items-center gap-2 px-3 py-1.5 text-text transition-colors",
                  currentWsId === "__agent_home__" ? menuItemSelected : menuItemHover,
                )}
              >
                <Home className="h-3.5 w-3.5 shrink-0 text-text-tertiary" />
                <div className="min-w-0 flex-1 text-left">
                  <div className={cn("truncate text-xs", currentWsId === "__agent_home__" && "font-semibold")}>
                    Agent Home
                  </div>
                  <div className="truncate text-10 text-text-tertiary ">
                    {t("workspace.defaultWorkingDirectory")}
                  </div>
                </div>
                {currentWsId === "__agent_home__" && (
                  <Check size={12} className="shrink-0 text-[var(--color-accent)]" />
                )}
              </button>

              {/* Divider */}
              <div className="mx-3 my-1 border-t border-black/[0.04] dark:border-white/[0.06]" />

              {loading && agentAlive ? (
                <div className="py-4 text-center text-xs text-text-tertiary">{t("workspace.loading")}</div>
              ) : !agentAlive ? (
                <div className="px-4 py-4 text-center">
                  <div className="text-xs text-text-secondary">{t("workspace.agentStoppedTitle")}</div>
                  <div className="mt-1 text-10 leading-relaxed text-text-tertiary">
                    {t("workspace.agentStoppedHint")}
                  </div>
                </div>
              ) : deniedReason === "manage" ? (
                // ADR-087: the empty list here is a 403, not "this agent
                // has no workspaces". Without this the panel rendered
                // "未配置工作区" — actively wrong, it told the caller to
                // add one, which they are not allowed to do.
                <div className="px-4 py-4 text-center">
                  <div className="text-xs text-text-secondary">{t("workspace.deniedTitle")}</div>
                  <div className="mt-1 text-10 leading-relaxed text-text-tertiary">
                    {t("workspace.deniedHint")}
                  </div>
                </div>
              ) : filteredWorkspaces.length === 0 ? (
                <div className="py-4 text-center text-xs text-text-tertiary">
                  {searchQuery ? t("workspace.noMatchingWorkspaces") : t("workspace.noWorkspacesConfigured")}
                </div>
              ) : (
                <div className="space-y-0.5">
                  {filteredWorkspaces.map((dir) => {
                    const isCurrent = dir.id === currentWsId;
                    const isDeleting = confirmDelete === dir.id;
                    const displayName = workspaceDisplayName(dir);

                    return (
                      <div
                        key={dir.id}
                        className={cn(
                          "group flex items-center gap-2 px-3 py-1.5 transition-colors",
                          isCurrent ? menuItemSelected : menuItemHover,
                        )}
                      >
                        {/* Select workspace button */}
                        <button
                          onClick={() => handleSelect(dir)}
                          className="flex min-w-0 flex-1 items-center gap-2 text-left"
                        >
                          <FolderOpen className="h-3.5 w-3.5 shrink-0 text-text-tertiary" />
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-xs font-medium text-text-secondary ">
                              {displayName}
                            </div>
                            <Tooltip content={dir.path} variant="plain" position="bottom">
                              <div className="truncate text-10 text-text-tertiary ">
                                {dir.path}
                              </div>
                            </Tooltip>
                          </div>
                          {/* Sibling of the stacked name/path column, NOT
                              inside it: this column is a block box, so an
                              inline svg here lands on its own line under the
                              path. As a flex item of the button it inherits
                              items-center and sits beside the text. */}
                          {isCurrent && <Check size={12} className="shrink-0 text-[var(--color-accent)]" />}
                        </button>

                        {/* Action buttons: delete (reversible) + access toggle */}
                        <div className="flex shrink-0 items-center gap-1">
                          {/* Delete button */}
                          {isDeleting ? (
                            <div className="flex items-center gap-1">
                              <button
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void handleDelete(dir.id, displayName);
                                }}
                                disabled={deletingId !== null}
                className="rounded px-2 py-0.5 text-xs text-white disabled:opacity-50 disabled:cursor-not-allowed"
                style={{ backgroundColor: "var(--color-accent-strong)" }}
                              >
                                {t("workspace.delete")}
                              </button>
                              <button
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setConfirmDelete(null);
                                }}
                                className="rounded bg-surface-strong px-2 py-0.5 text-xs text-text-secondary hover:bg-[var(--color-accent)]/10  dark:hover:bg-[var(--color-accent)]/15"
                              >
                                {t("workspace.cancel")}
                              </button>
                            </div>
                          ) : (
                            <Tooltip content={t("workspace.removeWorkspace")} variant="plain">
                              <button
                                onClick={(e) => {
                                  e.stopPropagation();
                                  setConfirmDelete(dir.id);
                                }}
                                disabled={deletingId !== null}
                                className="rounded p-1 text-text-tertiary opacity-0 transition-all group-hover:opacity-100 hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 disabled:opacity-50 disabled:cursor-not-allowed"
                                style={{}}
                              >
                                <Trash2 className="h-3 w-3" />
                              </button>
                            </Tooltip>
                          )}

                          {/* Access toggle button */}
                          <Tooltip content={dir.access === "read-write" ? t("workspace.changeToReadOnly") : t("workspace.changeToReadWrite")} variant="plain">
                          <button
                              onClick={(e) => {
                                e.stopPropagation();
                                void handleToggleAccess(dir);
                              }}
                              className="flex items-center gap-1 rounded px-1.5 py-0.5 text-11 transition-colors hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                            >
                              {dir.access === "read-write" ? (
                                <>
                                  <ShieldOff className="h-3 w-3 text-warning-quiet" />
                                  <span className="font-medium text-warning-quiet">RW</span>
                                </>
                              ) : (
                                <>
                                  <Shield className="h-3 w-3 text-text-tertiary" />
                                  <span className="font-medium text-text-secondary ">RO</span>
                                </>
                              )}
                            </button>
                          </Tooltip>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Divider */}
            <div className="border-t border-black/[0.04] dark:border-white/[0.06]" />

            {/* Add workspace button */}
            <button
              onClick={handleBrowse}
              // ADR-087: mutation is manage-tier; a caller who was just
              // denied the list has no business offering the add path
              // either. One gate, both buttons.
              disabled={gatewayMode === "relay" || deniedReason === "manage"}
              className="mx-3 mt-2 mb-2.5 flex w-[calc(100%-1.5rem)] items-center justify-center gap-1.5 rounded-md bg-surface px-3 py-[var(--ui-btn-py)] text-xs font-medium text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text disabled:opacity-40 disabled:hover:bg-transparent  dark:hover:bg-[var(--color-accent)]/15"
            >
              <FolderPlus className="h-3.5 w-3.5" />
              {t("workspace.addWorkspace")}
            </button>
          </div>,
          document.body,
        )}
      </ToolbarDropdownTrigger>

      {/* Remote folder picker: Gateway host or agent Node (ADR-055 L7-1) */}
      {showRemotePicker && selectedAgentId && (
        <RemoteFolderPicker
          target={browseTargetNodeId}
          onSelect={async (path: string) => {
            setShowRemotePicker(false);
            try {
              const response = await fetch(`${gatewayUrl}/api/agents/${selectedAgentId}/workspaces`, {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                  path,
                  alias: path.split("/").filter(Boolean).pop() || undefined,
                  access: "read-only",
                }),
              });
              if (response.ok) {
                addToast({ type: "success", message: "Workspace added" });
                void fetchWorkspaces(selectedAgentId);
              } else {
                const err = await response.json().catch(() => null);
                addToast({ type: "error", message: err?.error || "Failed to add workspace" });
              }
            } catch (error) {
              addToast({ type: "error", message: `Failed to add workspace: ${String(error)}` });
            }
          }}
          onCancel={() => setShowRemotePicker(false)}
        />
      )}
    </>
  );
}
