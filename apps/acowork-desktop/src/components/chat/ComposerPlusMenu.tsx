import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import {
  Sparkles,
  Plug,
  Wrench,
  Paperclip,
  Crop,
  MessageSquarePlus,
  ChevronLeft,
  ChevronRight,
  RotateCcw,
  Loader2,
  ShieldCheck,
  Check,
} from "lucide-react";
import { SCREENSHOT_HOTKEY_HINT } from "../../lib/screenshot";
import { cn } from "../../lib/utils";
import { computeDropdownPlacement, DROPDOWN_EDGE_GAP } from "../../lib/dropdownPosition";
import { menuItemHover, toolbarIconButton } from "../../lib/ui-styles";
import { Tooltip } from "../common/Tooltip";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { Switch } from "../common/Switch";
import { usePaneAgentId, usePaneSessionId } from "../../lib/chatPaneScope";
import { selectPolicyEntry, useToolPolicyStore } from "../../stores/toolPolicyStore";
import {
  deriveBuiltinState,
  deriveMcpServerState,
  deriveMcpToolState,
  emptyToolPolicy,
  nextBuiltinNames,
  nextMcpTools,
  nextServerNames,
  setAgentBuiltinTools,
  setAgentMcpTools,
  type AgentToolInventory,
  type SessionToolPolicy,
} from "../../lib/toolInventory";
import { isProtectedBuiltinTool } from "../../lib/protectedBuiltinTools";
import { emitAgentConfigRefresh } from "../../lib/refresh";
import {
  getEffectiveShellApproval,
  patchSessionConfig,
} from "../../lib/session-control";
import { useMcpStore } from "../../stores/mcpStore";
import { useTranslation } from "../../i18n/useTranslation";
import { SkillMenuList } from "../skills/SkillMenuList";
import type { ExternalUiSurfaces } from "../../lib/externalUi";

/**
 * The composer's `+` menu — one trigger, four things the input can carry.
 *
 * # Why a drill-down column instead of a horizontal flyout
 *
 * The composer is a narrow, bottom-anchored strip inside a pane that can be
 * dragged very small. A nested flyout (level 2 opening to the right of level 1,
 * level 3 to the right of level 2) needs three panel widths of horizontal room
 * and silently clips the third one in exactly the window size users drag
 * themselves into. So each level replaces the previous one *in the same
 * fixed-size box*: predictable geometry, one scroll container, and the back
 * chevron makes the depth obvious.
 *
 * # Level 1 → 2 → 3
 *
 *   Skills      → the skill list (pick = the next message carries `skill_name`)
 *   MCP Servers → server switches, chevron → that server's tool switches
 *   Builtin     → tool switches
 *   Shell approval → the four thresholds, written as a session override
 *                 (execution scope only — a Chat session has no shell to approve)
 *   Attachments → not a panel: closes the menu and opens the OS file picker
 *
 * # What the switches mean
 *
 * These are the **session** layer, not the agent layer: each switch can only
 * take away what `agent-mcp.json` / `agent-tools.json` already grants, never add
 * to it (`lib/toolInventory.ts`, module doc). A tool the agent itself disables
 * therefore shows an off, disabled switch — the honest presentation of "you
 * cannot widen this here" — and the group header offers `跟随 Agent 默认` to drop
 * the session's narrowing entirely.
 *
 * Every write goes through `useToolPolicyStore`, which persists only the
 * changed group and leaves a never-touched session at `null` (inheriting).
 *
 * # `scope="agent"` (a Chat surface, `AgentChatView`)
 *
 * A Chat session has no tool layer of its own, so the same menu there writes the
 * **agent** layer instead — the switches are the right panel's own switches, and
 * flipping one changes every session of that agent. Two consequences: skills
 * drop out (`showSkills={false}`; a skill is picked per message, not configured)
 * and there is no reset, because nothing sits above the agent layer to return to.
 */
/** The agent-scope rows derive their state against an empty session policy —
 *  that layer does not exist on a Chat surface, so a row's effective value IS
 *  the agent's own. One frozen object, so the `counts` memo stays stable. */
const EMPTY_POLICY_AGENT_SCOPE: SessionToolPolicy = emptyToolPolicy();

type PlusView =
  | { kind: "root" }
  | { kind: "skills" }
  | { kind: "builtin" }
  | { kind: "mcp" }
  | { kind: "mcpTools"; server: string }
  | { kind: "shellApproval" };

/** The four thresholds, in the order the Agent Setup panel lists them, using
 *  that panel's own `agentSetup.approval*` strings — `"<name> — <what it does>"`
 *  — so the two surfaces cannot drift in wording. The row splits each string into
 *  a title and a sub-line instead of truncating one sentence into a 288px panel. */
const SHELL_APPROVAL_OPTIONS = ["medium", "low", "high", "auto_approve"] as const;

const SHELL_APPROVAL_KEYS: Record<string, string> = {
  medium: "agentSetup.approvalMedium",
  low: "agentSetup.approvalLow",
  high: "agentSetup.approvalHigh",
  auto_approve: "agentSetup.approvalAutoApprove",
};

/**
 * The `+` trigger's mark.
 *
 * Drawn here instead of taken from lucide for one measurable reason: lucide
 * gives every glyph a 24-unit box but fills it unevenly, and `Plus` is a light
 * case — its paths run 5→19 on each axis. Rendered at the 16 this cluster's
 * icon-only buttons use (`Send`, `Paperclip`, `Eye`, the usage ring), that is
 * only ~10.7px of ink at a 1.33px stroke, which is the "the + is barely
 * visible" tell.
 *
 * The mark is therefore specified in *ink* rather than in box size, and it
 * lands between the ring and the rest of the row:
 *
 *     usage ring            16.0px span, 2.00px stroke  (the loud end)
 *     this cross            12.5px span, 1.50px stroke
 *     lucide Plus at 16     10.7px span, 1.33px stroke  (the quiet end)
 *
 * Matching the ring exactly was tried first and reads as abrupt: the cross then
 * carries more ink and a heavier stroke than every other glyph in the strip, so
 * it stops being one control among peers and becomes the loudest thing on the
 * row. ~78% of the ring's span at 75% of its weight is still clearly the
 * largest mark in the left cluster without shouting over the ring.
 *
 * Geometry: a 16 box (the cluster's size, so the button and the fold engine's
 * measurement are untouched), 1.5 stroke, round caps on centrelines of 11 —
 * the caps add half a stroke at each end, so the ink measures 12.5px across.
 *
 * `currentColor` keeps colour with the button's own tokens
 * (`toolbarIconButton`, plus its open-state tint) — this glyph owns size only.
 */
function PlusGlyph() {
  return (
    <svg
      width={16}
      height={16}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.5}
      strokeLinecap="round"
      aria-hidden="true"
    >
      <path d="M2.5 8h11" />
      <path d="M8 2.5v11" />
    </svg>
  );
}

export function ComposerPlusMenu({
  readOnly,
  onPickAttachments,
  onPickScreenshot,
  onCreateSession,
  visibilityItem,
  disabled,
  agentId,
  sessionId,
  showSkills = true,
  scope = "session",
  placement = "top",
  buttonClassName,
  openClassName,
  portal = false,
  surfaces = null,
}: {
  /** ADR-076: a session shared with us is read-only — attachments are
   *  session-write input and tool switches are session writes, so the whole
   *  trigger is disabled rather than half-working. */
  readOnly?: boolean;
  /** Open the OS file picker (the handler the removed paperclip used). */
  onPickAttachments: () => void;
  /** Design doc 38: start the desktop region-screenshot overlay (same action
   *  as the global Alt+S hotkey). Opt-in so surfaces without a screenshot
   *  entry omit the row. */
  onPickScreenshot?: () => void;
  /** Create a new execution session (the tab bar's `+` action). Opt-in:
   *  a surface that owns a *specific* run (the block's reply drawer) must not
   *  offer it — creating a session there would be a write nobody asked for.
   *  When omitted the row is not rendered at all. */
  onCreateSession?: () => void;
  /** Session read-visibility row (ADR-076 §4), slotted in by the caller that
   *  owns a session: the row's state lives in the visibility hook, and a slot
   *  keeps that hook from running on the menus that do not offer it (the
   *  Chat block's action row already renders its own toggle). Rendered last,
   *  after the content rows — it is a session setting, not message content. */
  visibilityItem?: ReactNode;
  /** No session / agent yet. */
  disabled?: boolean;
  /** Target agent (ADR-073 instance id). Absent = the surface's selected
   *  agent. The Chat execution block passes the block's own agent, because
   *  the global selection points at the Chat surface, not at the run. */
  agentId?: string | null;
  /** Target session. Absent = the agent's active session. */
  sessionId?: string | null;
  /** The Skills row rides the exec composer's pending-send state (`activeSkill`
   *  is that input's, not the session's), so a surface without that input —
   *  the block's reply drawer — hides it instead of writing state nothing reads.
   *  `scope="agent"` hides it unconditionally: skills have no agent-level
   *  setting, so there is nothing that row could write. */
  showSkills?: boolean;
  /** Which layer the switches edit.
   *
   *  `"session"` (default) is the exec composer: the rows are the session's
   *  narrowing over the agent layer (deny lists, `toolPolicyStore`), and a row
   *  the agent disabled is a locked, disabled switch.
   *
   *  `"agent"` is a Chat surface: there is no session tool layer there, so the
   *  rows ARE the agent layer — the same unconditional writes the right-panel
   *  settings cards make (`agent-tools.json` / `agent-mcp.json` /
   *  `agent_mcp_tools.json`). Every switch is operable, no "follow the agent
   *  default" reset exists (there is nothing above to reset to), and the Skills
   *  row is off regardless of `showSkills` — skills have no agent-level setting.
   *
   *  `"message"` is the group chat composer: a group turn's execution config
   *  comes from the mentioned participant's own session, so there is no layer
   *  here to write — every config row drops out and only the content rows
   *  (attachments, screenshot, new session) remain. */
  scope?: "session" | "agent" | "message";
  /** Which side the panel opens on. The composer strip opens upward ("top");
   *  the block's action row sits above its transcript, so it opens downward. */
  placement?: "top" | "bottom";
  /** Trigger style override — the block's action row uses its own 24px round
   *  cluster instead of `toolbarIconButton`. */
  buttonClassName?: string;
  /** Trigger style while the menu is open (mirrors `buttonClassName` for the
   *  open tint, which is surface-specific). */
  openClassName?: string;
  /** Render the panel through a `document.body` portal with `position: fixed`
   *  placement. The Chat block's row lives inside a scroll container that
   *  hard-crops an absolutely-positioned panel (the failure
   *  `WorkspaceSelector`/`ContextUsageIcon` document); a surface inside one
   *  sets this. */
  portal?: boolean;
  /**
   * design 40: external-track surface map. `null` / omitted = builtin (show
   * everything the scope already allows). Prefer hide over disable.
   */
  surfaces?: ExternalUiSurfaces | null;
}) {
  const { t } = useTranslation();
  // Selector form, not a bare destructure: the bare call subscribes to the
  // whole store (every agent mutation re-renders the menu) and assumes the
  // hook is always invoked with a selector.
  const selectedAgentId = usePaneAgentId();
  const activeSessionId = usePaneSessionId();
  // The override-or-global pair: every read/write below targets THIS menu's
  // session, which on the exec composer is the global selection (props absent)
  // and on a Chat execution block is the block's own run (props present).
  const targetAgentId = agentId ?? selectedAgentId;
  const targetSessionId = sessionId ?? activeSessionId;

  const [open, setOpen] = useState(false);
  const [view, setView] = useState<PlusView>({ kind: "root" });
  const ref = useRef<HTMLDivElement>(null);
  // Portal-mode panel: measured placement, same grammar as
  // `WorkspaceSelector` / the block's `ContextUsageIcon` — the panel must
  // escape the transcript's scroll container, which hard-crops it otherwise.
  const panelRef = useRef<HTMLDivElement>(null);
  const [panelPos, setPanelPos] = useState<{ top: number; left: number } | null>(null);

  const loadInventory = useToolPolicyStore((s) => s.loadInventory);
  const loadPolicy = useToolPolicyStore((s) => s.loadPolicy);
  const toggleBuiltin = useToolPolicyStore((s) => s.toggleBuiltin);
  const toggleMcpServer = useToolPolicyStore((s) => s.toggleMcpServer);
  const toggleMcpTool = useToolPolicyStore((s) => s.toggleMcpTool);
  const resetGroup = useToolPolicyStore((s) => s.resetGroup);

  const inventory: AgentToolInventory | undefined = useToolPolicyStore((s) =>
    targetAgentId ? s.inventory[targetAgentId] : undefined,
  );
  const inventoryLoading = useToolPolicyStore((s) =>
    targetAgentId ? (s.inventoryLoading[targetAgentId] ?? false) : false,
  );
  const inventoryError = useToolPolicyStore((s) =>
    targetAgentId ? (s.inventoryError[targetAgentId] ?? null) : null,
  );
  // `selectPolicyEntry` returns a module-level constant when the session has
  // no entry yet, so this selector is identity-stable across renders.
  const policyEntry = useToolPolicyStore((s) =>
    selectPolicyEntry(s, targetAgentId, targetSessionId),
  );
  const agentScope = scope === "agent";
  /** A message-only surface has no layer to write, so no row is offered and
   *  the inventory / policy / shell reads below never run. */
  const configRows = scope !== "message";
  const policy: SessionToolPolicy = agentScope
    ? EMPTY_POLICY_AGENT_SCOPE
    : policyEntry.policy;
  // Agent-scope write feedback (there is no policy entry to carry it).
  const [agentSaving, setAgentSaving] = useState(false);
  const [agentError, setAgentError] = useState<string | null>(null);

  /** What this session enforces right now — its own override, or the agent's
   *  setting when it has none — plus whether an override exists (that is what
   *  the reset arrow is for). Read on open like the two tool layers; a failed
   *  write re-reads rather than leaving the row showing a value the Runtime
   *  rejected. */
  const [shell, setShell] = useState<{
    value: string | null;
    overridden: boolean;
    loading: boolean;
    saving: boolean;
    error: string | null;
  }>({ value: null, overridden: false, loading: false, saving: false, error: null });

  /** `[name, what it does]` for one threshold value. */
  const approvalLabel = (value: string): [string, string] => {
    const label = t(SHELL_APPROVAL_KEYS[value] ?? value);
    const i = label.indexOf(" — ");
    return i < 0 ? [label, ""] : [label.slice(0, i), label.slice(i + 3)];
  };

  const loadShell = useCallback(async () => {
    if (!targetAgentId || !targetSessionId) return;
    setShell((s) => ({ ...s, loading: true }));
    try {
      const eff = await getEffectiveShellApproval(targetAgentId, targetSessionId);
      setShell({ ...eff, loading: false, saving: false, error: null });
    } catch (e) {
      setShell((s) => ({ ...s, loading: false, error: e instanceof Error ? e.message : String(e) }));
    }
  }, [targetAgentId, targetSessionId]);

  const writeShell = useCallback(
    async (value: string) => {
      if (!targetAgentId || !targetSessionId) return;
      setShell((s) => ({ ...s, saving: true, value: value || null, overridden: !!value }));
      try {
        await patchSessionConfig(targetAgentId, targetSessionId, {
          shell_approval_threshold: value,
        });
        if (value) {
          setShell((s) => ({ ...s, saving: false }));
        } else {
          // Cleared: what shows now is the agent's setting, which this write
          // response does not carry.
          await loadShell();
        }
      } catch (e) {
        setShell((s) => ({
          ...s,
          saving: false,
          error: e instanceof Error ? e.message : String(e),
        }));
        void loadShell();
      }
    },
    [targetAgentId, targetSessionId, loadShell],
  );

  /** One agent-layer write: persist, then re-read the inventory so the menu and
   *  the right panel show what the Runtime now holds. The panel reloads itself
   *  off `acowork:refresh-agent-config` — the only way it learns about a write
   *  made from here.
   *
   *  The MCP server switch calls `setActiveServers` with the list derived from
   *  THIS menu's inventory, not `mcpStore.toggleServer`: that action's base is
   *  `activeServers[agentId]`, a slice only the right panel ever loads, so from
   *  this surface it reads `[]` and would PUT a one-element list — switching
   *  every other server off. The price is that the panel's per-server reconcile
   *  spinner (`perServerLoading`, set by `toggleServer`) does not start; the
   *  write and the ADR-090 ensure-watch inside `setActiveServers` still do. */
  const writeAgentLayer = useCallback(
    async (write: (id: string) => Promise<void>) => {
      if (!targetAgentId) return;
      setAgentSaving(true);
      setAgentError(null);
      try {
        await write(targetAgentId);
        emitAgentConfigRefresh(targetAgentId);
      } catch (e) {
        setAgentError(e instanceof Error ? e.message : String(e));
      } finally {
        // Re-read either way: on success this shows what the Runtime now holds,
        // on failure it snaps the switch back to the value that is still true.
        await loadInventory(targetAgentId, { force: true });
        setAgentSaving(false);
      }
    },
    [targetAgentId, loadInventory],
  );

  // Both layers are re-read on every open; flipping between levels costs no
  // further reads because the store caches them for the duration of the visit.
  //
  // The agent layer is refreshed every time (not once per session) because the
  // settings panel is not its only writer: MCP tools appear only after a
  // server's connection completes, so a copy cached at the first open would
  // list a server with no tools — and hence no drill-down — for the rest of the
  // session, with no way for the user to refresh it. The store keeps the
  // previous copy visible while the refresh is in flight, so this costs no
  // flicker.
  useEffect(() => {
    if (!open || !targetAgentId || !configRows) return;
    void loadInventory(targetAgentId, { force: true });
    // No session layer on a Chat surface: there is no policy to read, and
    // reading one for the Chat session id would be a request about nothing.
    if (!agentScope && targetSessionId) {
      void loadPolicy(targetAgentId, targetSessionId, { force: true });
      void loadShell();
    }
  }, [open, targetAgentId, targetSessionId, agentScope, configRows, loadInventory, loadPolicy, loadShell]);

  // Closing resets the depth, so reopening always starts at level 1 — and drops
  // the last write's error, which is about a row the user has stopped looking at.
  useEffect(() => {
    if (!open) {
      setView({ kind: "root" });
      setAgentError(null);
    }
  }, [open]);

  // ── Portal-mode placement ─────────────────────────────────────────
  const computePanelPos = useCallback(() => {
    const anchorEl = ref.current;
    const panelEl = panelRef.current;
    if (!anchorEl || !panelEl) return;
    const r = anchorEl.getBoundingClientRect();
    const ph = panelEl.offsetHeight;
    // Prefer the requested side; flip only when it cannot fit there but
    // fits on the other. (The block asks for "bottom".)
    const fitsRequested =
      (placement === "bottom"
        ? window.innerHeight - r.bottom >= ph + DROPDOWN_EDGE_GAP
        : r.top >= ph + DROPDOWN_EDGE_GAP);
    const flipFits =
      placement === "bottom"
        ? r.top >= ph + DROPDOWN_EDGE_GAP
        : window.innerHeight - r.bottom >= ph + DROPDOWN_EDGE_GAP;
    const direction = fitsRequested || !flipFits
      ? (placement === "bottom" ? "down" : "up")
      : (placement === "bottom" ? "up" : "down");
    const p = computeDropdownPlacement({
      anchor: { left: r.left, right: r.right, top: r.top, bottom: r.bottom },
      menuWidth: panelEl.offsetWidth,
      menuHeight: ph,
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
      direction,
      // Same rule as the block's usage popover: the row sits on the chat
      // pane's LEFT side, so the panel grows rightward, back into the chat.
      align: "left",
    });
    setPanelPos({ top: p.top, left: p.left });
  }, [placement]);

  // Measure synchronously before paint so the panel never flashes at (0,0).
  useLayoutEffect(() => {
    if (!portal) return;
    if (open) computePanelPos();
    else setPanelPos(null);
  }, [open, portal, computePanelPos]);

  // Re-measure while open: drill-down swaps the panel's height, the
  // transcript scrolls under it, the window resizes.
  useEffect(() => {
    if (!portal || !open) return;
    computePanelPos();
    const panelEl = panelRef.current;
    const ro =
      typeof ResizeObserver !== "undefined" && panelEl
        ? new ResizeObserver(() => computePanelPos())
        : null;
    if (ro && panelEl) ro.observe(panelEl);
    window.addEventListener("resize", computePanelPos);
    window.addEventListener("scroll", computePanelPos, true);
    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", computePanelPos);
      window.removeEventListener("scroll", computePanelPos, true);
    };
  }, [portal, open, computePanelPos]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      // The portalled panel is NOT a descendant of the trigger wrapper —
      // testing only `ref` would close the menu on the first click inside
      // a switch (the trap `WorkspaceSelector` documents).
      if (ref.current?.contains(target) || panelRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // Escape steps back one level before it closes — the menu is a stack.
      setView((v) => (v.kind === "root" ? v : { kind: "root" }));
      if (view.kind === "root") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open, view.kind]);

  const blocked = disabled || readOnly;
  // A switch is a *whole-policy replacement*, so it must not be offered before
  // the read that establishes the current value has landed — writing an empty
  // base would erase the denies set by another surface. `policyReady` is the
  // same condition the store enforces; the UI just refuses to lie about it.
  const policyReady = agentScope || policyEntry.loaded;
  const rowBusy = agentScope
    ? agentSaving || inventory === undefined
    : policyEntry.saving || !policyReady;

  // Builtin: surfaces null → all rows. External: Profile capabilities only.
  const showPlusSkills = surfaces == null || surfaces.skills;
  const showPlusMcp = surfaces == null || surfaces.mcp;
  const showPlusBuiltin = surfaces == null || surfaces.builtinTools;
  const showPlusShell = surfaces == null || surfaces.shellApproval;
  const showPlusAttachments = surfaces == null || surfaces.attachments;

  const counts = useMemo(() => {
    const builtinOn = inventory
      ? inventory.builtin.filter((x) => deriveBuiltinState(x, policy).effective)
          .length
      : 0;
    const builtinTotal = inventory?.builtin.length ?? 0;
    const serversOn = inventory
      ? inventory.mcpServers.filter((s) => deriveMcpServerState(s, policy).effective)
          .length
      : 0;
    const serversTotal = inventory?.mcpServers.length ?? 0;
    return { builtinOn, builtinTotal, serversOn, serversTotal };
  }, [inventory, policy]);

  const activeServer =
    view.kind === "mcpTools"
      ? inventory?.mcpServers.find((s) => s.name === view.server)
      : undefined;

  return (
    // `data-toolbar-btn` (no `data-toolbar-text` / `-chevron`): the responsive
    // fold engine collects every `[data-toolbar-btn]` to size the row, so an
    // unmarked icon button is invisible to it and the row would over-subscribe
    // the available width. Marked with no label, its fold delta is 0 — it
    // contributes width without ever being foldable, which is what an icon-only
    // trigger is.
    <div ref={ref} data-toolbar-btn="plus" className="relative inline-block shrink-0">
      <Tooltip
        content={
          readOnly
            ? t("chatPanel.readOnlySession")
            : disabled
              ? t("chatPanel.plusMenuUnavailable")
              : t("chatPanel.plusMenu")
        }
      >
        <button
          type="button"
          onClick={() => setOpen((v) => !v)}
          disabled={blocked}
          aria-label={t("chatPanel.plusMenu")}
          aria-expanded={open}
          className={cn(
            buttonClassName ?? toolbarIconButton,
            open && (openClassName ?? "bg-surface-hover text-text"),
          )}
        >
          <PlusGlyph />
        </button>
      </Tooltip>

      {open && (() => {
        const panel = (
        <div
          ref={portal ? panelRef : undefined}
          className={cn(
            "z-[100] flex w-72 flex-col overflow-hidden rounded-md border border-border-outer bg-modal-surface shadow-lg",
            portal
              ? panelPos
                ? "visible"
                : "invisible"
              : cn(
                  "absolute left-0",
                  placement === "top" ? "bottom-full mb-1" : "top-full mt-1",
                ),
          )}
          style={
            portal
              ? {
                  // Fixed + portalled: escapes the transcript's scroll
                  // container, which hard-crops an absolute panel.
                  position: "fixed",
                  top: panelPos?.top ?? 0,
                  left: panelPos?.left ?? 0,
                  maxHeight: "min(380px, 60vh)",
                }
              : { maxHeight: "min(380px, 60vh)" }
          }
          role="menu"
        >
          {view.kind === "root" ? (
            <div className="py-1">
              {/* Emphatically not `showSkills` alone: the agent scope has no
                  skill setting to write, so a caller that forgets to pass
                  `showSkills={false}` must not get a row that writes nothing. */}
              {configRows && showSkills && showPlusSkills && !agentScope && (
                <RootRow
                  icon={<Sparkles className="h-3.5 w-3.5" />}
                  label={t("chatPanel.plusSkills")}
                  submenu
                  onClick={() => setView({ kind: "skills" })}
                />
              )}
              {configRows && showPlusMcp && (
                <RootRow
                  icon={<Plug className="h-3.5 w-3.5" />}
                  label={t("chatPanel.plusMcp")}
                  submenu
                  value={
                    inventory ? `${counts.serversOn}/${counts.serversTotal}` : undefined
                  }
                  onClick={() => setView({ kind: "mcp" })}
                />
              )}
              {configRows && showPlusBuiltin && (
                <RootRow
                  icon={<Wrench className="h-3.5 w-3.5" />}
                  label={t("chatPanel.plusBuiltinTools")}
                  submenu
                  value={
                    inventory ? `${counts.builtinOn}/${counts.builtinTotal}` : undefined
                  }
                  onClick={() => setView({ kind: "builtin" })}
                />
              )}
              {/* Session-only: the agent layer already has this setting in the
                  Bot Setup panel, and a Chat surface has no session config row
                  to write. */}
              {configRows && showPlusShell && !agentScope && (
                <RootRow
                  icon={<ShieldCheck className="h-3.5 w-3.5" />}
                  label={t("agentSetup.shellCommandApproval")}
                  submenu
                  value={shell.value ? approvalLabel(shell.value)[0] : undefined}
                  onClick={() => setView({ kind: "shellApproval" })}
                />
              )}
              {showPlusAttachments && (
                <RootRow
                  icon={<Paperclip className="h-3.5 w-3.5" />}
                  label={t("chatPanel.plusAttachments")}
                  onClick={() => {
                    setOpen(false);
                    onPickAttachments();
                  }}
                />
              )}
              {showPlusAttachments && onPickScreenshot && (
                <RootRow
                  icon={<Crop className="h-3.5 w-3.5" />}
                  label={t("chatPanel.plusScreenshot")}
                  hint={SCREENSHOT_HOTKEY_HINT}
                  onClick={() => {
                    setOpen(false);
                    onPickScreenshot();
                  }}
                />
              )}
              {onCreateSession && (
                <RootRow
                  icon={<MessageSquarePlus className="h-3.5 w-3.5" />}
                  label={t("chatPanel.plusNewSession")}
                  hint={t("chatPanel.plusNewSessionHint")}
                  onClick={() => {
                    setOpen(false);
                    onCreateSession();
                  }}
                />
              )}
              {visibilityItem}
            </div>
          ) : (
            <>
              <MenuHeader
                title={
                  view.kind === "skills"
                    ? t("chatPanel.plusSkills")
                    : view.kind === "builtin"
                      ? t("chatPanel.plusBuiltinTools")
                    : view.kind === "mcp"
                      ? t("chatPanel.plusMcp")
                      : view.kind === "shellApproval"
                        ? t("agentSetup.shellCommandApproval")
                        : (activeServer?.displayName?.trim() || activeServer?.name || view.server)
                }
                onBack={() => setView({ kind: "root" })}
                onReset={
                  // Nothing sits above the agent layer: there is no "follow the
                  // agent default" to go back to there.
                  agentScope
                    ? undefined
                    : view.kind === "builtin"
                    ? () => targetAgentId && targetSessionId &&
                        void resetGroup(targetAgentId, targetSessionId, "builtin")
                    : view.kind === "mcp"
                      ? () => targetAgentId && targetSessionId &&
                          void resetGroup(targetAgentId, targetSessionId, "mcpServers")
                      : view.kind === "mcpTools"
                        ? () => targetAgentId && targetSessionId &&
                            void resetGroup(targetAgentId, targetSessionId, "mcpTools")
                        : view.kind === "shellApproval"
                          ? () => void writeShell("")
                          : undefined
                }
                resetDisabled={
                  view.kind === "shellApproval"
                    ? shell.saving || !shell.overridden
                    : !policyReady ||
                      (view.kind === "builtin"
                    ? policy.disabled_builtin_tools.length === 0
                    : view.kind === "mcp"
                      ? policy.disabled_mcp_servers.length === 0
                      : view.kind === "mcpTools"
                        ? policy.disabled_mcp_tools.length === 0
                        : true)
                }
                resetTip={t("chatPanel.followAgentDefault")}
                saving={
                  view.kind === "shellApproval"
                    ? shell.saving || shell.loading
                    : policyEntry.saving || policyEntry.loading
                }
              />

              {/* The menu body is the only part that can overflow (the panel is
                  capped at `min(380px, 60vh)`), so it gets the app's floating
                  overlay thumb instead of an OS scrollbar — it is strictly
                  inside the panel's `overflow-hidden` rounded frame. */}
              <OverlayScrollbar fill="flex" className="px-1.5 pb-1.5">
                {/* The policy groups' switches stay disabled until the session
                    layer has been read — say so instead of leaving a wall of
                    dead switches unexplained. */}
                {(view.kind === "builtin" ||
                  view.kind === "mcp" ||
                  view.kind === "mcpTools") &&
                  inventory !== undefined &&
                  !policyReady && <BusyLine label={t("chatPanel.plusLoading")} />}

                {view.kind === "shellApproval" &&
                  (shell.loading ? (
                    <BusyLine label={t("chatPanel.plusLoading")} />
                  ) : (
                    SHELL_APPROVAL_OPTIONS.map((v) => {
                      const [name, desc] = approvalLabel(v);
                      return (
                        <OptionRow
                          key={v}
                          label={name}
                          sub={desc || undefined}
                          selected={shell.value === v}
                          disabled={shell.saving || shell.value === v}
                          onClick={() => void writeShell(v)}
                        />
                      );
                    })
                  ))}

                {view.kind === "skills" && (
                  <SkillMenuList
                    readOnly={readOnly}
                    onDone={() => setOpen(false)}
                  />
                )}

                {(view.kind === "builtin" || view.kind === "mcp") &&
                  !inventory &&
                  (inventoryLoading ? (
                    <BusyLine label={t("chatPanel.plusLoading")} />
                  ) : (
                    <HintLine
                      text={
                        inventoryError ?? t("chatPanel.plusLoadFailed")
                      }
                    />
                  ))}

                {view.kind === "builtin" && inventory && (
                  <>
                    {inventory.builtin.length === 0 ? (
                      <HintLine text={t("chatPanel.plusNoTools")} />
                    ) : (
                      inventory.builtin.map((tool) => {
                        const st = deriveBuiltinState(tool, policy);
                        const platformLocked = isProtectedBuiltinTool(tool.name);
                        return (
                          <SwitchRow
                            key={tool.name}
                            label={tool.name}
                            sub={
                              platformLocked
                                ? t("agentSetup.protectedBuiltinTool")
                                : undefined
                            }
                            state={
                              platformLocked
                                ? { ...st, agentEnabled: true, effective: true, denied: false }
                                : st
                            }
                            saving={rowBusy}
                            agentLayer={agentScope}
                            locked={platformLocked}
                            onChange={(on) => {
                              if (platformLocked) return;
                              if (agentScope) {
                                void writeAgentLayer((id) =>
                                  setAgentBuiltinTools(
                                    id,
                                    nextBuiltinNames(inventory.builtin, tool.name, on),
                                  ),
                                );
                                return;
                              }
                              if (targetAgentId && targetSessionId) {
                                void toggleBuiltin(
                                  targetAgentId,
                                  targetSessionId,
                                  tool.name,
                                  on,
                                );
                              }
                            }}
                          />
                        );
                      })
                    )}
                    {!agentScope && (
                      <ResetNote
                        agentDisabledCount={
                          inventory.builtin.filter((x) => !x.agentEnabled).length
                        }
                      />
                    )}
                  </>
                )}

                {view.kind === "mcp" && inventory && (
                  <>
                    {inventory.mcpServers.length === 0 ? (
                      <HintLine text={t("chatPanel.plusNoMcp")} />
                    ) : (
                      inventory.mcpServers.map((server) => {
                        const st = deriveMcpServerState(server, policy);
                        return (
                          <SwitchRow
                            key={server.name}
                            label={server.displayName?.trim() || server.name}
                            sub={
                              server.tools.length > 0
                                ? t("chatPanel.plusToolCount", {
                                    n: server.tools.length,
                                  })
                                : t("chatPanel.plusNoToolsConnected")
                            }
                            state={st}
                            saving={rowBusy}
                            // At the agent layer nothing sits above to lock a
                            // switch — the row IS the switch.
                            agentLayer={agentScope}
                            // A server switched off by the agent has no tool
                            // list to drill into — the chevron would open an
                            // empty box.
                            drill={
                              server.agentEnabled && server.tools.length > 0
                                ? () =>
                                    setView({
                                      kind: "mcpTools",
                                      server: server.name,
                                    })
                                : undefined
                            }
                            onChange={(on) =>
                              agentScope
                                ? void writeAgentLayer((id) =>
                                    useMcpStore
                                      .getState()
                                      .setActiveServers(
                                        id,
                                        nextServerNames(
                                          inventory.mcpServers,
                                          server.name,
                                          on,
                                        ),
                                      ),
                                  )
                                : targetAgentId &&
                                  targetSessionId &&
                                  void toggleMcpServer(
                                    targetAgentId,
                                    targetSessionId,
                                    server.name,
                                    on,
                                  )
                            }
                          />
                        );
                      })
                    )}
                  </>
                )}

                {view.kind === "mcpTools" && activeServer && (
                  <>
                    {activeServer.tools.map((tool) => {
                      const st = deriveMcpToolState(tool, policy);
                      return (
                        <SwitchRow
                          key={tool.tool}
                          label={tool.tool}
                          sub={tool.description ?? undefined}
                          state={st}
                          saving={rowBusy}
                          agentLayer={agentScope}
                          onChange={(on) =>
                            agentScope
                              ? void writeAgentLayer((id) =>
                                  setAgentMcpTools(
                                    id,
                                    nextMcpTools(
                                      inventory?.mcpTools ?? {},
                                      tool.server,
                                      tool.tool,
                                      on,
                                    ),
                                  ),
                                )
                              : targetAgentId &&
                                targetSessionId &&
                                void toggleMcpTool(
                                  targetAgentId,
                                  targetSessionId,
                                  tool.server,
                                  tool.tool,
                                  on,
                                )
                          }
                        />
                      );
                    })}
                  </>
                )}
              </OverlayScrollbar>

              {(agentScope ? agentError : view.kind === "shellApproval" ? shell.error : policyEntry.error) && (
                <HintLine
                  text={
                    (agentScope
                      ? agentError
                      : view.kind === "shellApproval"
                        ? shell.error
                        : policyEntry.error) as string
                  }
                  tone="error"
                />
              )}
            </>
          )}
        </div>
        );
        return portal ? createPortal(panel, document.body) : panel;
      })()}
    </div>
  );
}

/** A level-1 row: icon + label + optional count, then either a chevron (this
 *  row has a submenu) or a hint (this row acts immediately).
 *
 *  The chevron is opt-in — the row used to always draw one, which put "there is
 *  something behind this" on "Attachments" (opens a file picker) and "New
 *  session" (creates one). A trailing hint says what a click does instead, the
 *  same way the session-visibility row below says "click to toggle". */
function RootRow({
  icon,
  label,
  value,
  submenu,
  hint,
  onClick,
}: {
  icon: React.ReactNode;
  label: string;
  value?: string;
  submenu?: boolean;
  hint?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      onClick={onClick}
      className={cn(
        "flex w-full items-center gap-2 rounded px-2 py-1.5 text-left text-xs text-text-secondary transition-colors",
        menuItemHover,
      )}
    >
      <span className="shrink-0 text-text-tertiary">{icon}</span>
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {value && (
        <span className="shrink-0 text-10 text-text-tertiary">{value}</span>
      )}
      {hint && <span className="shrink-0 text-10 text-text-tertiary">{hint}</span>}
      {submenu && <ChevronRight className="h-3.5 w-3.5 shrink-0 text-text-tertiary" />}
    </button>
  );
}

/** Back chevron + title + per-group "follow the agent" reset. */
function MenuHeader({
  title,
  onBack,
  onReset,
  resetDisabled,
  resetTip,
  saving,
}: {
  title: string;
  onBack: () => void;
  onReset?: () => void;
  resetDisabled?: boolean;
  resetTip: string;
  saving?: boolean;
}) {
  return (
    <div className="flex items-center gap-1 border-b border-border-divider px-1.5 py-1.5">
      <button
        type="button"
        onClick={onBack}
        aria-label="back"
        className={cn(toolbarIconButton, "h-6 w-6")}
      >
        <ChevronLeft size={14} />
      </button>
      <span className="min-w-0 flex-1 truncate text-xs font-medium text-text-secondary">
        {title}
      </span>
      {saving && (
        <Loader2 className="h-3 w-3 shrink-0 animate-spin text-text-tertiary" />
      )}
      {onReset && (
        <Tooltip content={resetTip}>
          <button
            type="button"
            onClick={onReset}
            disabled={resetDisabled}
            aria-label={resetTip}
            className={cn(toolbarIconButton, "h-6 w-6")}
          >
            <RotateCcw size={13} />
          </button>
        </Tooltip>
      )}
    </div>
  );
}

/**
 * One switchable row. Not a `<button>`: `Switch` renders its own `<label>`, and
 * nesting a label inside a button is invalid HTML and breaks the click target.
 *
 * When the row drills, the row *is* the target — `role="button"` on the div,
 * which is exactly how `ExpandableRow` does it. The first version had this
 * backwards: the drill was a separate 24px chevron button inside a ~260px row,
 * while the row itself carried a hover tint that promised a click would do
 * something. Clicking the row — what the settings panel trains users to do, and
 * what the hover says — did nothing at all. The chevron now stays what it was
 * always better at: an `aria-hidden` indicator of depth.
 *
 * The `Switch` keeps its own click and stops propagation, so flipping a server
 * on or off does not also navigate into its tools — the same contract as
 * `ExpandableRow`'s `trailing` slot.
 */
function SwitchRow({
  label,
  sub,
  state,
  saving,
  onChange,
  drill,
  agentLayer,
  locked,
}: {
  label: string;
  sub?: string;
  state: { agentEnabled: boolean; denied: boolean; effective: boolean };
  saving?: boolean;
  onChange: (on: boolean) => void;
  drill?: () => void;
  /** This row IS the agent layer (a Chat surface's `+` menu, `scope="agent"`):
   *  `agentEnabled` is its own current value, not a ceiling someone above set,
   *  so the switch stays operable when it reads off. */
  agentLayer?: boolean;
  /** Platform-protected builtin — switch stays on and disabled. */
  locked?: boolean;
}) {
  const { t } = useTranslation();
  const lockedByAgent = !state.agentEnabled && !agentLayer;
  const switchLocked = locked || lockedByAgent;
  const drillable = !!drill;
  return (
    <div
      role={drillable ? "button" : undefined}
      tabIndex={drillable ? 0 : undefined}
      aria-label={drillable ? t("chatPanel.plusShowTools") : undefined}
      onClick={drillable ? drill : undefined}
      onKeyDown={
        drillable
          ? (e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                drill();
              }
            }
          : undefined
      }
      className={cn(
        "flex items-center gap-1.5 rounded px-1.5 py-1",
        // The hover tint is a promise that clicking the row does something, so
        // it may only sit on a row that actually does one.
        drillable && [menuItemHover, "cursor-pointer"],
      )}
    >
      <div className="min-w-0 flex-1">
        <div
          className={cn(
            "truncate text-xs",
            switchLocked ? "text-text-tertiary" : "text-text-secondary",
            state.denied && "line-through",
          )}
        >
          {label}
        </div>
        {sub && (
          <div className="truncate text-10 text-text-tertiary">{sub}</div>
        )}
      </div>
      {drillable && (
        <ChevronRight
          aria-hidden
          className="h-3.5 w-3.5 shrink-0 text-text-tertiary"
        />
      )}
      <span onClick={(e) => e.stopPropagation()}>
        <Switch
          size="sm"
          checked={state.effective}
          disabled={switchLocked || saving}
          onChange={onChange}
        />
      </span>
    </div>
  );
}

/**
 * One choice row: the four shell approval thresholds are mutually exclusive, so
 * this is a check mark on the active one, not a switch.
 */
function OptionRow({
  label,
  sub,
  selected,
  disabled,
  onClick,
}: {
  label: string;
  sub?: string;
  selected: boolean;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="menuitemradio"
      aria-checked={selected}
      disabled={disabled}
      onClick={onClick}
      className={cn(
        "flex w-full items-start gap-1.5 rounded px-1.5 py-1 text-left transition-colors",
        menuItemHover,
        disabled && "cursor-default opacity-60",
      )}
    >
      <span className="min-w-0 flex-1">
        <span
          className={cn(
            "block truncate text-xs",
            selected ? "text-text" : "text-text-secondary",
          )}
        >
          {label}
        </span>
        {sub && (
          <span className="block truncate text-10 text-text-tertiary">{sub}</span>
        )}
      </span>
      {selected && (
        <Check className="mt-0.5 h-3.5 w-3.5 shrink-0 text-text-secondary" />
      )}
    </button>
  );
}

function BusyLine({ label }: { label: string }) {
  return (
    <div className="flex items-center justify-center gap-1.5 px-2 py-3 text-xs text-text-tertiary">
      <Loader2 className="h-3 w-3 animate-spin" />
      {label}
    </div>
  );
}

function HintLine({ text, tone }: { text: string; tone?: "error" }) {
  return (
    <div
      className={cn(
        "px-2 py-3 text-center text-xs",
        tone === "error" ? "text-danger-icon" : "text-text-tertiary",
      )}
    >
      {text}
    </div>
  );
}

/** Explains the disabled switches instead of leaving them unexplained. */
function ResetNote({ agentDisabledCount }: { agentDisabledCount: number }) {
  const { t } = useTranslation();
  if (agentDisabledCount === 0) return null;
  return (
    <div className="mt-1 px-1.5 pb-0.5 text-10 text-text-tertiary">
      {t("chatPanel.plusAgentDisabledNote", { n: agentDisabledCount })}
    </div>
  );
}
