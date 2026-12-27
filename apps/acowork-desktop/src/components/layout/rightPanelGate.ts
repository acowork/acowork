/**
 * rightPanelGate — the right-panel tab availability rules (pure, unit-tested).
 *
 * Three independent facts decide whether a tab in the right rail exists:
 *
 *   - `agentRunning`      — every agent-scoped tab reads that agent's Runtime,
 *                           so a stopped agent removes them (pre-existing rule).
 *   - `memoryServiceReady` — ADR-101 moved memory out of the Runtime into a
 *                           standalone service. When the supervisor holds no
 *                           live process, `/api/agents/{id}/memory/*` answers
 *                           503, so the memory tile must not be drawn at all —
 *                           the same reason the agent-scoped tiles disappear
 *                           when the agent stops.
 *   - `memoryMcpActive`   — the agent's memory MCP switch (`agent-mcp.json`
 *                           `active_names`, the toggle in the Setup panel and
 *                           the composer `+` menu). Everything the panel shows
 *                           is written by those tools: switch them off and the
 *                           memory surface has no reason to be in the rail.
 *
 * `RightNavBar` (which tiles to draw) and `AppLayout` (which tab to fall back
 * to) both read these helpers, so the rail and the panel can never disagree
 * about whether the memory tab exists.
 *
 * The module also answers "what is on screen right now": `panelsDialogTab`
 * for the agent-panels dialog, and `workspacePanelVisible` for the pinned
 * pane the drawer can peek over. A collapsed layout is not the same thing as
 * an invisible panel, and `lib/workspaceFsWatch.ts` needs the difference (see
 * `layoutStore.hoverPanelTab`).
 */
import type { ExternalUiSurfaces } from "../../lib/externalUi";
import { SETUP_SECTION_TABS, type PanelTab } from "../../stores/layoutStore";

export interface RightPanelFlags {
  agentRunning: boolean;
  /** `GET /api/status` → `memory_service.ready`. Unknown counts as false. */
  memoryServiceReady: boolean;
  /**
   * The selected agent's memory MCP switch. `null` = `active_names` has not
   * been read yet — an unanswered question, not a "no". Reading it as `false`
   * would make the tile blink out on every agent switch before the read
   * lands, so unknown keeps the pre-linkage behaviour (draw the tile, the
   * panel retries on its own).
   */
  memoryMcpActive: boolean | null;
}

/** Whether the memory tile may be drawn. Narrower on purpose than the
 * `agentRunning` rule the other agent-scoped tabs use: the agent-stop bounce
 * in `AppLayout` stays edge-triggered, and this rule only ever adds a reason
 * to leave the memory tab. */
export function memoryTabAvailable(flags: RightPanelFlags): boolean {
  return (
    flags.agentRunning &&
    flags.memoryServiceReady &&
    flags.memoryMcpActive !== false
  );
}

/**
 * The tab to switch to when `activeTab` has just become unavailable, or
 * `null` to leave it alone. `status` is the landing tab for every fall-back
 * (it is the only tile that is always available).
 */
export function memoryTabFallback(
  activeTab: PanelTab,
  flags: RightPanelFlags,
): PanelTab | null {
  if (activeTab !== "memory") return null;
  return memoryTabAvailable(flags) ? null : "status";
}

/** Everything the two visibility questions below need. Structural, so both
 *  the Zustand state and a plain fixture satisfy it. */
export interface PanelVisibility {
  activePanelTab: PanelTab;
  rightPanelCollapsed: boolean;
  /** Tab previewed by the hover drawer, or `null`. Optional because the
   *  feature post-dates most of this module's callers and fixtures. */
  hoverPanelTab?: PanelTab | null;
}

/**
 * What the pinned right pane renders: the workspace, and nothing else.
 * Setup / Status / Memory moved into `AgentPanelsDialog`; the two lists are
 * disjoint on purpose (see `panelsDialogTabs`), so one tab can never be on
 * screen in two places at once. Tasks moved to the explorer's own source
 * switch (Workspace | Docs | Tasks).
 */
export const PINNED_PANEL_TABS: readonly PanelTab[] = ["workspace"];

/** The pages every agent has, memory aside. `memory` is appended by
 *  `panelsDialogTabs` only when the memory gate is open — see below. */
const DIALOG_PANEL_TABS: readonly PanelTab[] = [
  ...SETUP_SECTION_TABS,
  "status",
];

/**
 * Filter Bot Setup / panels-dialog nav from Profile surfaces (design 40).
 * Builtin agents pass no surfaces → full list. External agents pass the
 * degrade map from `externalUi.surfaces` — never `if (engine === "dsh")`.
 *
 * When `externalTrack` is set but surfaces are not yet known (meta wiped /
 * `/profiles` pending), hide Host-product pages that almost never apply
 * until capabilities land (conservative blank rather than a misleading Host
 * LLM / MCP editor).
 */
const EXTERNAL_PENDING_HIDE: ReadonlySet<PanelTab> = new Set([
  "sessionParams",
  "modelParams",
  "chatRouter",
  "schedules",
  "builtinTools",
  "mcpServers",
  "promptsSkills",
  // Host memory panel — external engines do not use the Host memory service.
  "memory",
]);

/**
 * Identity cache keyed by every input. The dialog feeds the result into hook
 * dependency arrays, so a fresh array per render would re-run them all — the
 * same reason the lists used to be module constants. `surfaces` is keyed by
 * its bits, so a fresh-but-equal map still hits the entry.
 */
const dialogTabsCache = new Map<string, readonly PanelTab[]>();

/**
 * The nav items of `AgentPanelsDialog`, in order.
 *
 * `debug` is hidden by default and closes the list when it shows. Debugging is
 * a rare, deliberate mode — the page is a session inspector, not a setting — so
 * an entry that is useless 99% of the time does not earn a permanent slot, and
 * it appears only once the agent IS in DevMode: the page is not the way IN.
 * DevMode is turned on where it belongs — the runtime's `--dev-mode` flag /
 * `POST /api/agents/{id}/debug/enable` — and the page serves the session from
 * then on (its switch still turns it off).
 *
 * `memory` is appended only when `memoryAvailable` is true — pass
 * `memoryTabAvailable(...)` for the selected agent: the page needs the memory
 * service AND the agent's memory MCP switch. When the gate is closed the entry
 * must not be drawn at all; the nav used to list it unconditionally, and
 * `AppLayout`'s fall-back effect bounced the tab straight back to Status, so
 * the row looked dead.
 *
 * `externalTrack` / `surfaces` drop the Host-product pages a Profile does not
 * offer (design 40) — see `EXTERNAL_PENDING_HIDE`.
 */
export function panelsDialogTabs(
  debugMode: boolean,
  opts?: {
    memoryAvailable?: boolean;
    externalTrack?: boolean;
    surfaces?: ExternalUiSurfaces | null;
  },
): readonly PanelTab[] {
  const memoryAvailable = opts?.memoryAvailable ?? true;
  const externalTrack = opts?.externalTrack === true;
  const surfaces = externalTrack ? opts?.surfaces ?? null : undefined;
  const key = `${debugMode}:${memoryAvailable}:${
    surfaces === undefined ? "-" : surfaces ? JSON.stringify(surfaces) : "?"
  }`;
  const cached = dialogTabsCache.get(key);
  if (cached) return cached;
  const tabs: PanelTab[] = [...DIALOG_PANEL_TABS];
  // Host memory is a Host-runtime surface; external track never offers it.
  if (memoryAvailable && !externalTrack) tabs.push("memory");
  if (debugMode) tabs.push("debug");
  const out = tabs.filter((id) => {
    if (!externalTrack) return true;
    if (!surfaces) return !EXTERNAL_PENDING_HIDE.has(id);
    switch (id) {
      case "sessionParams":
      case "modelParams":
      case "chatRouter":
        return surfaces.hostLlm;
      case "schedules":
        return surfaces.schedules;
      case "builtinTools":
        return surfaces.builtinTools;
      case "mcpServers":
        return surfaces.mcp;
      case "promptsSkills":
        return surfaces.promptsSkills;
      case "memory":
        return false;
      default:
        return true;
    }
  });
  dialogTabsCache.set(key, out);
  return out;
}

/** Primary-only Setup sections (ADR-135 D15) — hidden when editing a subagent. */
export const PRIMARY_ONLY_SETUP_TABS: readonly PanelTab[] = [
  "permissions",
  "schedules",
  "memory",
];

/** Dialog tabs for the current Setup target (primary vs subagent). */
export function panelsDialogTabsForTarget(
  debugMode: boolean,
  setupTarget: string | null,
  opts?: {
    memoryAvailable?: boolean;
    externalTrack?: boolean;
    surfaces?: ExternalUiSurfaces | null;
  },
): readonly PanelTab[] {
  const tabs = panelsDialogTabs(debugMode, opts);
  if (!setupTarget) return tabs;
  const memoryAvailable = opts?.memoryAvailable ?? true;
  const externalTrack = opts?.externalTrack === true;
  const surfacesKey =
    !externalTrack ? "-" : opts?.surfaces ? JSON.stringify(opts.surfaces) : "?";
  const key = `${debugMode}:${memoryAvailable}:${surfacesKey}:sub:${setupTarget}`;
  const cached = dialogTabsCache.get(key);
  if (cached) return cached;
  const filtered = tabs.filter((t) => !PRIMARY_ONLY_SETUP_TABS.includes(t));
  dialogTabsCache.set(key, filtered);
  return filtered;
}

/**
 * Which dialog panel is on screen, or `null` while the dialog is closed.
 *
 * This used to be `visiblePanelTab` — "the pinned tab, else whatever the
 * drawer previews". Both halves are gone: the pane always shows the
 * workspace, so the only tab-shaped surface left is the dialog, and its
 * open flag is the whole answer.
 */
export function panelsDialogTab(
  layout: PanelVisibility & { panelsDialogOpen?: boolean },
): PanelTab | null {
  return layout.panelsDialogOpen ? layout.activePanelTab : null;
}

/**
 * Whether the workspace file tree is on screen.
 *
 * This is the question `lib/workspaceFsWatch.ts` answers when it decides which
 * directories the Runtime should keep watched: a tree the user can look at must
 * stay live, whether it is pinned into the layout or merely previewed in the
 * drawer. The pane has no tab strip any more, so "expanded" IS "workspace on
 * screen" — the drawer is the only other way to see it.
 */
export function workspacePanelVisible(layout: PanelVisibility): boolean {
  return layout.hoverPanelTab != null
    ? layout.hoverPanelTab === "workspace"
    : !layout.rightPanelCollapsed;
}
