/**
 * ADR-101 P4: the right-panel memory gate.
 *
 * The memory tab needs TWO facts now — a running agent (it always did) and a
 * ready memory service (it is no longer Runtime-internal). Both `RightNavBar`
 * (tile drawing) and `AppLayout` (tab fall-back) read these helpers, so a
 * hidden tile and an orphaned active tab cannot disagree.
 */

import { describe, it, expect } from "vitest";

import {
    memoryTabAvailable,
    memoryTabFallback,
    panelsDialogTab,
    panelsDialogTabs,
    panelsDialogTabsForTarget,
    PRIMARY_ONLY_SETUP_TABS,
    PINNED_PANEL_TABS,
    workspacePanelVisible,
} from "./rightPanelGate";
import { SETUP_SECTION_TABS } from "../../stores/layoutStore";

const ON = { agentRunning: true, memoryServiceReady: true, memoryMcpActive: true };

describe("memoryTabAvailable", () => {
    it("needs the agent AND the service", () => {
        expect(memoryTabAvailable(ON)).toBe(true);
    });

    it("is false while the service is not ready, even with a running agent", () => {
        expect(memoryTabAvailable({ ...ON, memoryServiceReady: false })).toBe(false);
    });

    it("is false while the agent is stopped, even with a ready service", () => {
        expect(memoryTabAvailable({ ...ON, agentRunning: false })).toBe(false);
    });

    it("is false when neither holds", () => {
        expect(memoryTabAvailable({ agentRunning: false, memoryServiceReady: false, memoryMcpActive: false })).toBe(false);
    });

    it("is false while the agent's memory MCP is switched off", () => {
        // The panel renders what the memory tools write; with the switch off
        // there is nothing to look at, so the tile is not drawn at all.
        expect(memoryTabAvailable({ ...ON, memoryMcpActive: false })).toBe(false);
    });

    it("draws the tile when the switch has not been read yet", () => {
        // `null` is "no answer", not "off": hiding on it would blink the tile
        // out on every agent switch, before `/tools` answers.
        expect(memoryTabAvailable({ ...ON, memoryMcpActive: null })).toBe(true);
    });
});

describe("memoryTabFallback", () => {
    it("leaves every other tab alone", () => {
        for (const tab of ["status", "workspace", "setup", "debug"] as const) {
            expect(memoryTabFallback(tab, { agentRunning: false, memoryServiceReady: false })).toBeNull();
        }
    });

    it("keeps the memory tab when it is still available", () => {
        expect(memoryTabFallback("memory", ON)).toBeNull();
    });

    it("bounces an active memory tab to status when the service goes away", () => {
        expect(memoryTabFallback("memory", { ...ON, memoryServiceReady: false })).toBe("status");
    });

    it("bounces it to status when the agent stops (same landing tab as the agent-stop rule)", () => {
        expect(memoryTabFallback("memory", { ...ON, agentRunning: false })).toBe("status");
    });

    it("bounces it to status when the memory MCP switch goes off under it", () => {
        expect(memoryTabFallback("memory", { ...ON, memoryMcpActive: false })).toBe("status");
    });
});


describe("panelsDialogTabs", () => {
    it("offers the Setup pages and the agent panels, never the pinned one", () => {
        expect(panelsDialogTabs(false)).toEqual([
            ...SETUP_SECTION_TABS,
            "status",
            "memory",
        ]);
        for (const tab of PINNED_PANEL_TABS) {
            expect(panelsDialogTabs(false)).not.toContain(tab);
            expect(panelsDialogTabs(true)).not.toContain(tab);
        }
    });

    it("hides debug until the agent is in DevMode, then closes the list with it", () => {
        // A debug session inspector is not a setting: it stays out of the nav
        // until there is a session to inspect, and when it shows it is last.
        expect(panelsDialogTabs(false)).not.toContain("debug");
        const debugTabs = panelsDialogTabs(true);
        expect(debugTabs[debugTabs.length - 1]).toBe("debug");
        // Nothing else moves when it appears.
        expect(debugTabs.slice(0, -1)).toEqual([...panelsDialogTabs(false)]);
    });

    it("hands back the same array per mode (hook dependency arrays)", () => {
        expect(panelsDialogTabs(false)).toBe(panelsDialogTabs(false));
        expect(panelsDialogTabs(true)).toBe(panelsDialogTabs(true));
        // The memory gate adds a second axis; all four combinations stay stable.
        expect(panelsDialogTabs(false, { memoryAvailable: false })).toBe(panelsDialogTabs(false, { memoryAvailable: false }));
        expect(panelsDialogTabs(true, { memoryAvailable: false })).toBe(panelsDialogTabs(true, { memoryAvailable: false }));
        expect(panelsDialogTabs(false, { memoryAvailable: true })).toBe(panelsDialogTabs(false));
    });

    it("hides the memory page when the gate is closed", () => {
        // The nav must not offer a page that falls back the moment it is
        // selected — that is what made the Memory row look dead.
        expect(panelsDialogTabs(false, { memoryAvailable: false })).toEqual([...SETUP_SECTION_TABS, "status"]);
        const debugTabs = panelsDialogTabs(true, { memoryAvailable: false });
        expect(debugTabs).not.toContain("memory");
        expect(debugTabs[debugTabs.length - 1]).toBe("debug");
    });

    it("hides Host product tabs for external-track agents until surfaces land", () => {
        const tabs = panelsDialogTabs(false, { externalTrack: true, memoryAvailable: true });
        expect(tabs).not.toContain("modelParams");
        expect(tabs).not.toContain("sessionParams");
        expect(tabs).not.toContain("chatRouter");
        expect(tabs).not.toContain("mcpServers");
        expect(tabs).not.toContain("builtinTools");
        expect(tabs).not.toContain("schedules");
        expect(tabs).not.toContain("promptsSkills");
        expect(tabs).not.toContain("memory");
        expect(tabs).toContain("setup");
        expect(tabs).toContain("status");
        expect(tabs).toContain("permissions");
    });

    it("filters Bot Setup tabs from Profile surfaces (no engine hardcode)", () => {
        const tabs = panelsDialogTabs(false, {
            externalTrack: true,
            surfaces: {
                skills: false,
                mcp: true,
                builtinTools: false,
                shellApproval: true,
                attachments: false,
                usage: true,
                schedules: false,
                hostLlm: false,
                promptsSkills: false,
            },
        });
        expect(tabs).toContain("mcpServers");
        expect(tabs).not.toContain("builtinTools");
        expect(tabs).not.toContain("modelParams");
        expect(tabs).not.toContain("schedules");
        expect(tabs).toContain("setup");
    });
});

describe("panelsDialogTab", () => {
    const open = {
        activePanelTab: "memory" as const,
        rightPanelCollapsed: false,
        hoverPanelTab: null,
        panelsDialogOpen: true,
    };

    it("is the selected tab while the dialog is open", () => {
        expect(panelsDialogTab(open)).toBe("memory");
    });

    it("is nothing while the dialog is closed", () => {
        expect(panelsDialogTab({ ...open, panelsDialogOpen: false })).toBeNull();
    });

    it("ignores the pinned pane — a collapsed layout does not hide the dialog", () => {
        expect(panelsDialogTab({ ...open, rightPanelCollapsed: true })).toBe("memory");
    });
});

describe("workspacePanelVisible", () => {
    it("is true for a pinned workspace tab", () => {
        expect(workspacePanelVisible({ activePanelTab: "workspace", rightPanelCollapsed: false })).toBe(true);
    });

    it("is true for a workspace tab the drawer is only previewing", () => {
        // The whole reason this helper exists: a tree the user is looking at
        // has to keep refreshing, or the peek shows a snapshot and the file
        // they hovered for is missing from it.
        expect(workspacePanelVisible({ activePanelTab: "status", rightPanelCollapsed: true, hoverPanelTab: "workspace" }))
            .toBe(true);
    });

    it("is false while a different tab is peeked", () => {
        expect(workspacePanelVisible({ activePanelTab: "workspace", rightPanelCollapsed: true, hoverPanelTab: "memory" }))
            .toBe(false);
    });

    it("is true for an expanded pane whatever tab the dialog remembers", () => {
        expect(workspacePanelVisible({ activePanelTab: "status", rightPanelCollapsed: false })).toBe(true);
    });

    it("is false when nothing is on screen", () => {
        expect(workspacePanelVisible({ activePanelTab: "workspace", rightPanelCollapsed: true, hoverPanelTab: null }))
            .toBe(false);
    });
});

describe("panelsDialogTabsForTarget (ADR-135 D15)", () => {
    it("primary target keeps memory / permissions / schedules", () => {
        const tabs = panelsDialogTabsForTarget(false, null);
        for (const id of PRIMARY_ONLY_SETUP_TABS) {
            expect(tabs).toContain(id);
        }
        expect(tabs).toEqual(panelsDialogTabs(false));
    });

    it("subagent target hides primary-only sections", () => {
        const tabs = panelsDialogTabsForTarget(false, "researcher");
        for (const id of PRIMARY_ONLY_SETUP_TABS) {
            expect(tabs).not.toContain(id);
        }
        expect(tabs).toContain("setup");
        expect(tabs).toContain("sessionParams");
        expect(tabs).toContain("modelParams");
        expect(tabs).toContain("promptsSkills");
        expect(tabs).toContain("builtinTools");
        expect(tabs).toContain("mcpServers");
        expect(tabs).toContain("status");
    });

    it("forwards external-track surfaces before primary-only filter", () => {
        const tabs = panelsDialogTabsForTarget(false, "researcher", {
            externalTrack: true,
            surfaces: null,
            memoryAvailable: true,
        });
        expect(tabs).not.toContain("modelParams");
        expect(tabs).not.toContain("mcpServers");
        expect(tabs).not.toContain("memory");
        expect(tabs).toContain("setup");
        expect(tabs).toContain("status");
    });
});
