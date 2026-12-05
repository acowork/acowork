import { create } from "zustand";

import { onScopeChange, readPref, writePref } from "../lib/prefsScope";
import type { NavView } from "../lib/types";
import { useHostedAppDocumentStore } from "./hostedAppDocumentStore";

/**
 * Right panel tabs — THE definition. `RightNavBar` (which tiles to draw),
 * `RightPanel` (which tab to render), `rightPanelDrawerState` (which peeks are
 * tab-shaped) and `AppLayout` (the persisted active tab) all import this one
 * type; a second copy of the union is how the rail and the panel drift apart.
 *
 * The `tools` tab is gone: its Builtin Tools / MCP cards moved into the
 * `setup` panel (see `components/right-panel/agentSetupCards.ts`), so there
 * is no longer a rail entry that could become the active tab.
 *
 * `tasks` is the odd one out on purpose: it is the only tab whose data does
 * NOT come from the selected agent's Runtime but from the PM service (the
 * tasks dispatched to that agent), so it stays available while the agent is
 * stopped — see `RightNavBar`'s `show` flags.
 */
export type PanelTab = "debug" | "status" | "setup" | "memory" | "workspace" | "tasks";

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

interface LayoutState {
    /** Currently active tab in the right panel. */
    activePanelTab: PanelTab;
    setActivePanelTab: (tab: PanelTab) => void;

    /** Whether the right panel is collapsed. */
    rightPanelCollapsed: boolean;
    /**
     * Update the collapsed state. Accepts either a boolean or an updater
     * function (mirrors React's `setState(prev => !prev)` API) so call sites
     * can avoid stale-closure bugs.
     */
    setRightPanelCollapsed: (collapsed: boolean | ((prev: boolean) => boolean)) => void;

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
     * Monotonically-increasing counter for "show me the workspace panel" requests.
     * AppLayout consumes each new value once (via a local ref) to expand the
     * right panel and switch the active tab to "workspace", even when the
     * user clicks the trigger repeatedly for the same file.
     */
    workspacePanelRequestSeq: number;
    requestShowWorkspacePanel: () => void;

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
     * `workspacePanelRequestSeq`. Read `navViewRequest` for the payload.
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
    /** Bump so NavBar re-fetches `/api/apps` after install / uninstall. */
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
}

const DOCKED_APPS_KEY = "acowork.dockedAppIds";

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

export const useLayoutStore = create<LayoutState>((set) => ({
    activePanelTab: "workspace",
    setActivePanelTab: (tab) => set({ activePanelTab: tab }),

    rightPanelCollapsed: false,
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

    workspacePanelRequestSeq: 0,
    requestShowWorkspacePanel: () =>
        set((state) => ({ workspacePanelRequestSeq: state.workspacePanelRequestSeq + 1 })),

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
}));

// The scope is resolved from the token at import, but sign-in happens later and
// does not reload the page: re-read the rail under the account that just signed
// in (same contract as settingsStore's user-level prefs).
onScopeChange(() => {
    useLayoutStore.setState({ dockedAppIds: loadDockedAppIds() });
});
