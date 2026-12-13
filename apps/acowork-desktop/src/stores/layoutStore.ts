import { create } from "zustand";

import { onScopeChange, readPref, writePref } from "../lib/prefsScope";
import type { NavView, PaletteMode } from "../lib/types";
import { useFileEditorStore } from "./fileEditorStore";
import { useHostedAppDocumentStore } from "./hostedAppDocumentStore";

/**
 * Right panel tabs — THE definition. `RightNavBar` (which tiles to draw),
 * `RightPanel` (which tab to render), `rightPanelDrawerState` (which peeks are
 * tab-shaped) and `AppLayout` (the persisted active tab) all import this one
 * type; a second copy of the union is how the rail and the panel drift apart.
 *
 * The `tools` tab is gone: its Builtin Tools / MCP cards moved into the
 * Setup panel and are now Setup sections of their own (see
 * `SETUP_SECTION_TABS` below), so there is no longer a rail entry that could
 * become the active tab.
 *
 * `tasks` is the odd one out on purpose: it is the only tab whose data does
 * NOT come from the selected agent's Runtime but from the PM service (the
 * tasks dispatched to that agent), so it stays available while the agent is
 * stopped — see `RightNavBar`'s `show` flags.
 */
/**
 * The Setup panel's sections, each of which is now a page of its own in the
 * agent-panels dialog (the nav on the left lists them; the page shows the
 * section's title as a plain heading).
 *
 * `setup` is the page that keeps what belongs to the bot itself: Bot Info
 * and the package / process details. `permissions` sits right next to it —
 * it used to be a card inside `setup`, and it answers the same question
 * ("what is this bot, and who may touch it").
 */
export const SETUP_SECTION_TABS = [
    "setup",
    "permissions",
    "schedules",
    "sessionParams",
    "modelParams",
    "chatRouter",
    "promptsSkills",
    "builtinTools",
    "mcpRecommended",
    "mcpServers",
] as const;

export type AgentSetupSection = (typeof SETUP_SECTION_TABS)[number];

export type PanelTab =
    | "debug"
    | "status"
    | "memory"
    | "workspace"
    | "tasks"
    | AgentSetupSection;

/** Is this tab one of the Setup panel's own pages? */
export function isSetupSection(tab: PanelTab): tab is AgentSetupSection {
    return (SETUP_SECTION_TABS as readonly string[]).includes(tab);
}

/** Settings page tabs — keep in sync with SettingsPage's tab list. */
export type SettingsTabId =
    | "profile"
    | "general"
    | "appearance"
    | "gateway"
    | "providers"
    | "mcp"
    | "embedding"
    | "lsp";

/**
 * Browse source inside the pinned right-rail files panel (WorkspaceExplorer).
 * Named `workspace` (not "local") because the Runtime root may live on a
 * remote Node. Lives in layoutStore so auto-collapse / remount of the rail
 * (file pane borrow) does not reset the user's Workspace | Docs choice.
 */
export type ExplorerSource = "workspace" | "docs";

interface LayoutState {
    /** Selected tab of the agent-panels dialog (see `panelsDialogOpen`). The
     *  pinned right pane no longer reads it: workspace is its only content. */
    activePanelTab: PanelTab;
    setActivePanelTab: (tab: PanelTab) => void;

    /**
     * WorkspaceExplorer source switch (Workspace | Docs). Session UI state —
     * survives right-rail collapse/remount; not written to prefs (a cold
     * start still opens on Workspace).
     */
    explorerSource: ExplorerSource;
    setExplorerSource: (source: ExplorerSource) => void;

    /** Whether the right panel is collapsed. */
    rightPanelCollapsed: boolean;
    /**
     * Update the collapsed state. Accepts either a boolean or an updater
     * function (mirrors React's `setState(prev => !prev)` API) so call sites
     * can avoid stale-closure bugs.
     */
    setRightPanelCollapsed: (collapsed: boolean | ((prev: boolean) => boolean)) => void;

    /**
     * The middle chat pane is showing the multi-chat GRID (design §2/§3).
     *
     * Layout, not chat, which is why it lives here rather than in the chat
     * stores: it decides how much room the pane gets. The grid replaces the
     * side panel's reason to exist — a workbench / memory / tasks surface
     * belongs to ONE session, and the grid is the view of all of them — so the
     * right panel folds away while it is open and every pixel it held goes to
     * the cards. Not persisted: reopening the app lands on a conversation, not
     * on a wall of cards.
     */
    chatGridOpen: boolean;
    setChatGridOpen: (open: boolean) => void;

    /**
     * The tab the hover drawer is currently previewing, or `null`.
     *
     * The drawer is a *preview*: it floats over the row while
     * `rightPanelCollapsed` stays true, so the layout keeps the width the user
     * gave the file editor. That also means `collapsed` alone no longer answers
     * "is this panel on screen?" — and the answer matters to consumers that
     * hold no DOM of their own, above all the demand-driven fs-watch set in
     * `lib/workspaceFsWatch.ts`, which must keep watching the tree the drawer is
     * showing or the previewed file list goes stale under the user's cursor.
     *
     * Written by `AppLayout` (the drawer's owner), read through
     * `layout/rightPanelGate.ts`'s `visiblePanelTab`. Never persisted.
     */
    hoverPanelTab: PanelTab | null;
    setHoverPanelTab: (tab: PanelTab | null) => void;

    /**
     * Whether the pm view's right settings panel is open. Separate from
     * `rightPanelCollapsed` (which belongs to the chat view's agent panel);
     * the two share only the rail geometry and the panel width.
     */
    pmPanelOpen: boolean;
    setPmPanelOpen: (open: boolean | ((prev: boolean) => boolean)) => void;

    /** Whether the docs view's right settings panel is open (see pmPanelOpen). */
    docPanelOpen: boolean;
    setDocPanelOpen: (open: boolean | ((prev: boolean) => boolean)) => void;

    /**
     * Whether the agent-panels dialog (Setup / Status / Memory / Tasks, opened
     * from the title-bar capsule) is open. Those panels left the right pane,
     * which now shows the workspace and nothing else, so `activePanelTab` is
     * the dialog's selection — a store field rather than dialog state because
     * surfaces inside it (the memory panel's refetch gate) ask "am I on
     * screen?" from outside the dialog's tree. Never persisted.
     */
    panelsDialogOpen: boolean;
    setPanelsDialogOpen: (open: boolean) => void;

    /**
     * Monotonically-increasing counter for "reset this bot's setup" requests.
     * The dialog's nav carries the Reset button; the Setup panel owns the
     * reset itself (it has to drop the pending debounced writes first), so it
     * listens for the counter and opens its confirmation. Same consume-once
     * contract as `workspaceSearchFocusSeq`.
     */
    setupResetSeq: number;
    requestSetupReset: () => void;

    /**
     * Monotonically-increasing counter for "focus the workspace search input"
     * requests. WorkspaceExplorer consumes each new value once (via a local
     * ref) so the same Ctrl+F press can both open the panel (via the AppLayout
     * handler) and place the caret in the input (via this counter).
     */
    workspaceSearchFocusSeq: number;
    requestFocusWorkspaceSearch: () => void;

    /**
     * Monotonically-increasing counter for "switch the main area" requests
     * raised from outside `AppLayout` (e.g. the sidebar `UserList` opening a
     * user chat, ADR-076 §决策 8). `AppLayout` owns `currentView`, so a peer
     * component cannot set it directly; same consume-once ref contract as
     * `workspaceSearchFocusSeq`. Read `navViewRequest` for the payload.
     */
    navViewRequestSeq: number;
    navViewRequest: NavView | null;
    requestNavView: (view: NavView) => void;

    /**
     * Focused hosted-app id (ADR-116 left-nav user canvas). Stays set when the
     * user leaves to chat/settings/etc. so the keep-alive session can resume;
     * only `quitHostedApp` (or LRU eviction) clears the iframe.
     */
    hostedAppId: string | null;
    setHostedAppId: (id: string | null) => void;
    /**
     * Hosted apps whose `HostedAppCanvas` stays mounted (hidden when not
     * focused). Cap: `MAX_ALIVE_HOSTED_APPS` — Wasm/fonts are large.
     *
     * Order = **stable mount order** (append on first open, remove on quit /
     * eviction). Never reorder on focus — Chromium reloads moved `<iframe>`s.
     * Recency for the cap lives in `aliveHostedAppMru`.
     */
    aliveHostedAppIds: string[];
    /**
     * MRU of alive hosted apps (oldest first, newest last). Used only to pick
     * the eviction victim when the pool exceeds `MAX_ALIVE_HOSTED_APPS`.
     */
    aliveHostedAppMru: string[];
    /** Tear down one keep-alive session; focus another alive app or leave the slot. */
    quitHostedApp: (id: string) => void;
    /**
     * Open a hosted app in the main shell (left-nav slot), not an inline
     * panel inside Extensions. Same consume-once seq as `requestNavView`.
     */
    openHostedAppRequestSeq: number;
    openHostedAppRequestId: string | null;
    requestOpenHostedApp: (id: string) => void;
    /**
     * Invalidation signal for "the set of installed apps changed" — an install,
     * an uninstall, or an interface that just became ready. Every surface that
     * holds a `/api/apps` snapshot re-reads when it changes (`AppsTreeLeaves`,
     * `AppsWorkbench`, `ExtensionsView`); the surface that changed it raises it,
     * because none of them may assume the change came through itself.
     */
    hostedAppsEpoch: number;
    bumpHostedAppsEpoch: () => void;
    /**
     * Hosted app ids the user docked to the left nav. Empty by default — an
     * install does not dock itself; the app detail page's Dock button does
     * (`hostedNavApps` reads this list). Persisted per device in localStorage,
     * the same place `agentStore` keeps its nav-affecting prefs: which apps
     * live in the rail is a UI preference of this machine, not package state,
     * so it never travels through the Gateway.
     *
     * ponytail: ceiling — the dock list is per browser profile, so it does not
     * follow the account to another machine, and ids of uninstalled apps
     * linger (a reinstall silently re-docks). Upgrade path when cross-device
     * is actually wanted: a `docked` column on the Gateway's app-install
     * ledger, toggled through `/api/apps/:id/…` next to `enabled`.
     */
    dockedAppIds: string[];
    setAppDocked: (id: string, docked: boolean) => void;

    /**
     * Monotonically-increasing counter for "open the settings page on this
     * tab" requests (ADR-104: the MCP recommendation group sends the
     * user to the MCP tab to enter an API key). `SettingsPage` owns its active
     * tab, so the request travels through the same consume-once seq contract
     * as `navViewRequestSeq`; callers request the view *and* the tab.
     */
    settingsTabRequestSeq: number;
    settingsTabRequest: SettingsTabId | null;
    requestSettingsTab: (tab: SettingsTabId) => void;

    /**
     * The left tree's command palette (search / create). `TitleBar`'s left
     * cluster opens it, `AgentList` renders it — it sits here because the
     * trigger and the owner are not the same component. Never persisted: a
     * reload must not re-open a dialog.
     */
    treePalette: TreePalette;
    setTreePalette: (next: TreePalette) => void;

    /**
     * When each conversation last entered the foreground, keyed
     * `agent:<instance_id>` / `group:<session_id>`.
     *
     * This is what keeps the Chat section stable: it only listed busy and
     * unread conversations, so picking an idle bot from the "add
     * conversation" picker made it flash into the strip and disappear (or
     * never appear) — "I picked it and nothing happened". A pin holds the
     * row for `CONVERSATION_PIN_MS` after it leaves the foreground.
     *
     * Persisted (per account, like `dockedAppIds`), because the Chat section's
     * OTHER two inputs — busy state and unread counts — are both live-only: a
     * restart left the strip holding just the one bot whose last message was
     * still unread. The stamp is an absolute time, so a pin that died while the
     * app was closed is dropped on load instead of resurrecting a stale row.
     */
    conversationPins: Record<string, number>;
    pinConversation: (key: string) => void;
}

/** The Chat section's retention window — one number for both of its inputs:
 *  how long a conversation stays after it stops being busy / unread / on
 *  screen (a pin), and how recent its last message must be for the activity
 *  rule to carry it (see `activeRecently`). The user's number: long enough
 *  that a conversation touched today is still there tomorrow, so the strip
 *  doubles as a shelf of recent conversations rather than only "what needs
 *  me". Two windows would be two answers to the same question. */
export const CONVERSATION_PIN_MS = 24 * 60 * 60 * 1000;

/** Wire unit of a chat session's `last_active_at` (and of a message `ts`):
 *  the user service stamps both with `now_unix()`, i.e. unix **seconds**,
 *  while every clock on this side is milliseconds. The conversion lives here
 *  so no caller multiplies by a magic 1000. */
export const SESSION_TS_MS = 1000;

/**
 * Did this conversation speak recently enough to belong in the Chat section?
 *
 * `lastActiveAt` is the session row's `last_active_at` (unix seconds, see
 * {@link SESSION_TS_MS}); `nowMs` is `Date.now()`.
 *
 * This is the activity rule, and it is what makes "a message landed here" a
 * membership reason without the strip having to watch the doorbell itself:
 * the server bumps `last_active_at` on EVERY append (`chat_sessions::
 * append_message`), bookkeeping rows included. That last part matters — a
 * turn dispatched into a project group writes a `system_notice` /
 * `execution_round` reference row, and those are deliberately EXEMPT from
 * the unread counter (they are milestones, not new speech). Counting unread
 * alone therefore misses exactly the case that matters: a group where a bot
 * is working and has not answered yet.
 *
 * Absent (`0`) or garbage timestamps read as "no activity", never as "fresh":
 * a row that never spoke must not sit in the strip forever.
 */
export function activeRecently(lastActiveAt: number, nowMs: number): boolean {
    if (!Number.isFinite(lastActiveAt) || lastActiveAt <= 0) return false;
    return nowMs - lastActiveAt * SESSION_TS_MS < CONVERSATION_PIN_MS;
}

/** How stale a pin may get before a keep-alive refreshes it. The pin of a
 *  conversation that is in the foreground or working must never expire, so
 *  something has to keep rewriting it; refreshing on a fixed slice (not on
 *  every render) is what makes "in front" beat the clock without a write
 *  loop. Well inside `CONVERSATION_PIN_MS`: a miss is not an expiry. */
export const PIN_REFRESH_MS = 60 * 1000;

/**
 * Ids of `pins` still inside the TTL at `now`, for one key prefix.
 *
 * Pure and exported because the expiry rule is the one part of the pin
 * mechanism a component test cannot pin down cheaply (it needs a clock),
 * and getting it wrong is invisible: rows would just never leave, or leave
 * immediately.
 */
export function livePinnedIds(
    pins: Record<string, number>,
    prefix: string,
    now: number,
): Set<string> {
    const live = new Set<string>();
    for (const [key, at] of Object.entries(pins)) {
        if (now - at >= CONVERSATION_PIN_MS) continue;
        if (key.startsWith(prefix)) live.add(key.slice(prefix.length));
    }
    return live;
}

/** What {@link selectChatInbox} needs from a bot. Structural, like the
 *  attention rules: the caller passes whatever it already holds (`AgentInfo`
 *  in the sidebar, the same row again in the grid). */
export interface ChatInboxAgent {
    instance_id: string;
}

/** What {@link selectChatInbox} needs from a group / DM chat row. */
export interface ChatInboxGroup {
    session_id: string;
    unread?: Record<string, number>;
    last_active_at: number;
}

/**
 * Who belongs in the Chat section — THE rule, shared by the two surfaces that
 * draw it: the L1 avatar strip and the multi-chat grid.
 *
 * A conversation is in while any of four things holds, and each answers a
 * different question: it is working (watch it), it has speech you have not seen
 * (read it), you pinned it (you chose it), or it spoke inside the retention
 * window (it is part of today). Bots then order working-before-the-rest so the
 * ones that will change on their own sit first; groups keep the caller's order
 * (`projectGroupStore` already sorts them by activity).
 *
 * The grid draws cards for exactly this list, which is why it lives here rather
 * than inline in the sidebar: the two lists are one fact, and a second copy of
 * the rule is precisely how "the cards show bots the sidebar does not" happens.
 */
export function selectChatInbox<
    A extends ChatInboxAgent,
    G extends ChatInboxGroup,
>(input: {
    agents: readonly A[];
    groups: readonly G[];
    busyIds: ReadonlySet<string>;
    unreadIds: Readonly<Record<string, true>>;
    pinnedAgentIds: ReadonlySet<string>;
    pinnedGroupIds: ReadonlySet<string>;
    selfUserId: string;
    nowMs: number;
}): { bots: A[]; groups: G[] } {
    const { agents, groups, busyIds, unreadIds, pinnedAgentIds, pinnedGroupIds, selfUserId, nowMs } = input;
    const shown = agents.filter(
        (a) =>
            busyIds.has(a.instance_id) ||
            unreadIds[a.instance_id] === true ||
            pinnedAgentIds.has(a.instance_id),
    );
    return {
        bots: [
            ...shown.filter((a) => busyIds.has(a.instance_id)),
            ...shown.filter((a) => !busyIds.has(a.instance_id)),
        ],
        groups: groups.filter(
            (g) =>
                (!!selfUserId && (g.unread?.[selfUserId] ?? 0) > 0) ||
                pinnedGroupIds.has(g.session_id) ||
                activeRecently(g.last_active_at, nowMs),
        ),
    };
}

export interface TreePalette {
    open: boolean;
    mode: PaletteMode;
}

const DOCKED_APPS_KEY = "acowork.dockedAppIds";
const CONVERSATION_PINS_KEY = "acowork.conversationPins";

/** Concurrent keep-alive hosted webviews (each holds a large Wasm + fonts).
 *  Apps workbench tabs keep one iframe per open app (singleton); raise the
 *  cap so several Craft apps can stay mounted behind the tab strip. */
export const MAX_ALIVE_HOSTED_APPS = 6;

/**
 * Open / focus `id` in the keep-alive pool.
 *
 * - `alive` stays in **mount order** (append if new) so React never moves
 *   iframe DOM nodes on a pure focus switch.
 * - `mru` tracks recency; when over cap, evict the least-recently-used id
 *   that is not the one just opened.
 */
export function openAlivePool(
    alive: readonly string[],
    mru: readonly string[],
    id: string,
): { alive: string[]; mru: string[]; evicted: string[] } {
    const mruNext = [...mru.filter((x) => x !== id), id];
    let aliveNext = alive.includes(id) ? alive.slice() : [...alive, id];
    const evicted: string[] = [];
    while (aliveNext.length > MAX_ALIVE_HOSTED_APPS) {
        const victim = mruNext.find((x) => x !== id && aliveNext.includes(x));
        if (!victim) break;
        aliveNext = aliveNext.filter((x) => x !== victim);
        evicted.push(victim);
    }
    const aliveSet = new Set(aliveNext);
    return {
        alive: aliveNext,
        mru: mruNext.filter((x) => aliveSet.has(x)),
        evicted,
    };
}

function sameIdList(a: readonly string[], b: readonly string[]): boolean {
    return a.length === b.length && a.every((id, i) => id === b[i]);
}

/** Read the docked app ids under the current account scope (ADR-076: which
 *  apps are in *my* rail is a user-level preference, so the next person to
 *  sign in on this machine gets their own). A missing, hand-edited or
 *  unparsable value degrades to "nothing docked" — never a boot failure. */
function loadDockedAppIds(): string[] {
    const raw = readPref(DOCKED_APPS_KEY);
    if (!raw) return [];
    try {
        const parsed: unknown = JSON.parse(raw);
        return Array.isArray(parsed)
            ? parsed.filter((id): id is string => typeof id === "string")
            : [];
    } catch {
        return [];
    }
}

/** The pins still inside the TTL at `now`. One rule for both doors into the
 *  map — read at boot (a pin whose 24h ran out while the app was closed is
 *  gone, not resurrected) and rewrite on every pin (the map cannot grow for
 *  the lifetime of the window). */
function livePins(pins: Record<string, number>, now: number): Record<string, number> {
    const out: Record<string, number> = {};
    for (const [k, at] of Object.entries(pins)) {
        if (now - at < CONVERSATION_PIN_MS) out[k] = at;
    }
    return out;
}

/** Read this account's conversation pins. Same degradation contract as
 *  {@link loadDockedAppIds}: an unreadable or hand-edited value means "no
 *  pins", never a boot failure. */
export function loadConversationPins(): Record<string, number> {
    const raw = readPref(CONVERSATION_PINS_KEY);
    if (!raw) return {};
    try {
        const parsed: unknown = JSON.parse(raw);
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
        const pins: Record<string, number> = {};
        for (const [k, at] of Object.entries(parsed as Record<string, unknown>)) {
            if (typeof at === "number" && Number.isFinite(at)) pins[k] = at;
        }
        return livePins(pins, Date.now());
    } catch {
        return {};
    }
}

/**
 * Alt+F → the palette's search mode, Alt+N → create.
 * `null` for every other key, so the caller can bail without repeating the
 * modifier test. Pure and exported: `AppLayout` owns the listener, and a
 * keydown handler is the one thing a component test cannot reach cheaply.
 */
export function paletteModeForShortcut(e: KeyboardEvent): TreePalette["mode"] | null {
    if (!e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return null;
    // `code`, not `key`: macOS Option+F reports "ƒ", the physical key does not drift.
    if (e.code === "KeyF") return "search";
    if (e.code === "KeyN") return "create";
    return null;
}

export const useLayoutStore = create<LayoutState>((set) => ({
    activePanelTab: "workspace",
    setActivePanelTab: (tab) => set({ activePanelTab: tab }),

    explorerSource: "workspace",
    setExplorerSource: (source) => set({ explorerSource: source }),

    rightPanelCollapsed: false,
    chatGridOpen: false,
    setChatGridOpen: (open) => {
        if (open) {
            // The grid is a view of ALL sessions; a file tab belongs to ONE
            // session's workbench, and the pane squeezes the cards (the right
            // panel folds for the same reason). Entering the grid therefore
            // closes the file tabs. Which tabs may go is the file store's
            // call (`closeCleanFiles` — dirty tabs are never closed silently);
            // a surviving dirty tab still cannot break the layout, because
            // AppLayout gates the pane on `!chatGridOpen`.
            useFileEditorStore.getState().closeCleanFiles();
        }
        set({ chatGridOpen: open });
    },
    setRightPanelCollapsed: (collapsed) =>
        set((state) => ({
            rightPanelCollapsed:
                typeof collapsed === "function"
                    ? (collapsed as (prev: boolean) => boolean)(state.rightPanelCollapsed)
                    : collapsed,
        })),

    hoverPanelTab: null,
    setHoverPanelTab: (tab) => set({ hoverPanelTab: tab }),

    pmPanelOpen: false,
    setPmPanelOpen: (open) =>
        set((state) => ({
            pmPanelOpen:
                typeof open === "function"
                    ? (open as (prev: boolean) => boolean)(state.pmPanelOpen)
                    : open,
        })),

    docPanelOpen: false,
    setDocPanelOpen: (open) =>
        set((state) => ({
            docPanelOpen:
                typeof open === "function"
                    ? (open as (prev: boolean) => boolean)(state.docPanelOpen)
                    : open,
        })),

    panelsDialogOpen: false,
    setPanelsDialogOpen: (open) => set({ panelsDialogOpen: open }),

    setupResetSeq: 0,
    requestSetupReset: () => set((st) => ({ setupResetSeq: st.setupResetSeq + 1 })),

    workspaceSearchFocusSeq: 0,
    requestFocusWorkspaceSearch: () =>
        set((state) => ({ workspaceSearchFocusSeq: state.workspaceSearchFocusSeq + 1 })),

    navViewRequestSeq: 0,
    navViewRequest: null,
    requestNavView: (view) =>
        set((state) => ({
            navViewRequest: view,
            navViewRequestSeq: state.navViewRequestSeq + 1,
        })),

    hostedAppId: null,
    setHostedAppId: (id) => set({ hostedAppId: id }),
    aliveHostedAppIds: [],
    aliveHostedAppMru: [],
    quitHostedApp: (id) => {
        useHostedAppDocumentStore.getState().clear(id);
        set((state) => {
            if (!state.aliveHostedAppIds.includes(id) && state.hostedAppId !== id) {
                return {};
            }
            const alive = state.aliveHostedAppIds.filter((x) => x !== id);
            const mru = state.aliveHostedAppMru.filter((x) => x !== id);
            const wasFocused = state.hostedAppId === id;
            // Prefer the most-recently focused remaining app (MRU end).
            const nextFocus = wasFocused
                ? (mru[mru.length - 1] ?? alive[alive.length - 1] ?? null)
                : state.hostedAppId;
            return {
                aliveHostedAppIds: alive,
                aliveHostedAppMru: mru,
                hostedAppId: nextFocus,
                // Quit while viewing this app and nothing left → leave the slot.
                ...(wasFocused && !nextFocus
                    ? {
                          navViewRequest: "extensions" as const,
                          navViewRequestSeq: state.navViewRequestSeq + 1,
                      }
                    : {}),
            };
        });
    },
    openHostedAppRequestSeq: 0,
    openHostedAppRequestId: null,
    requestOpenHostedApp: (id) =>
        set((state) => {
            const { alive, mru, evicted } = openAlivePool(
                state.aliveHostedAppIds,
                state.aliveHostedAppMru,
                id,
            );
            for (const victim of evicted) {
                useHostedAppDocumentStore.getState().clear(victim);
            }
            // Identity-preserving: pure focus switches keep the same mount
            // array so AppLayout's pool effect does not rebuild / reorder.
            const aliveIds = sameIdList(alive, state.aliveHostedAppIds)
                ? state.aliveHostedAppIds
                : alive;
            const mruIds = sameIdList(mru, state.aliveHostedAppMru)
                ? state.aliveHostedAppMru
                : mru;
            return {
                openHostedAppRequestId: id,
                openHostedAppRequestSeq: state.openHostedAppRequestSeq + 1,
                hostedAppId: id,
                aliveHostedAppIds: aliveIds,
                aliveHostedAppMru: mruIds,
                navViewRequest: "app",
                navViewRequestSeq: state.navViewRequestSeq + 1,
            };
        }),
    hostedAppsEpoch: 0,
    bumpHostedAppsEpoch: () =>
        set((state) => ({ hostedAppsEpoch: state.hostedAppsEpoch + 1 })),

    dockedAppIds: loadDockedAppIds(),
    setAppDocked: (id, docked) =>
        set((state) => {
            if (docked === state.dockedAppIds.includes(id)) return {};
            const next = docked
                ? [...state.dockedAppIds, id]
                : state.dockedAppIds.filter((x) => x !== id);
            writePref(DOCKED_APPS_KEY, JSON.stringify(next));
            return { dockedAppIds: next };
        }),

    settingsTabRequestSeq: 0,
    settingsTabRequest: null,
    requestSettingsTab: (tab) =>
        set((state) => ({
            settingsTabRequest: tab,
            settingsTabRequestSeq: state.settingsTabRequestSeq + 1,
        })),

    treePalette: { open: false, mode: "search" },
    setTreePalette: (next) => set({ treePalette: next }),

    conversationPins: loadConversationPins(),
    pinConversation: (key) =>
        set((state) => {
            const now = Date.now();
            // Pruned on the way in (see `livePins`), then written through to
            // storage: the pin is the only Chat-section input that has to
            // survive a restart.
            //
            // ponytail: ceiling — the whole map is rewritten on every pin, so
            // two webviews (this window + a secondary Tauri window) would
            // clobber each other's newest entry, last writer wins. Upgrade
            // path if that ever matters: merge on `storage`, or keep the pins
            // on the Gateway per account.
            const next = livePins(state.conversationPins, now);
            next[key] = now;
            writePref(CONVERSATION_PINS_KEY, JSON.stringify(next));
            return { conversationPins: next };
        }),
}));

// The scope is resolved from the token at import, but sign-in happens later and
// does not reload the page: re-read the rail under the account that just signed
// in (same contract as settingsStore's user-level prefs). The conversation
// pins are account-scoped for the same reason — they belong to whoever did the
// talking — so the Chat strip swaps to the new account's set on sign-in.
onScopeChange(() => {
    useLayoutStore.setState({
        dockedAppIds: loadDockedAppIds(),
        conversationPins: {},
    });
});
