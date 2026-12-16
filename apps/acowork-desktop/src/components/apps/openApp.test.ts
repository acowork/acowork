/**
 * Opening a built-in app must land on its native left-rail view, not on the
 * app's raw hosted canvas (a JSON debug page for pm, an empty doc panel for
 * doc). This is the shared opener every "Open app" surface calls.
 */
import { describe, expect, it, vi, beforeEach } from "vitest";

vi.mock("../../lib/ensureAppUi", () => ({
    openHostedAppGuarded: vi.fn(async () => {}),
}));

import { openApp, openDocsHome, openProjectsHome } from "./openApp";
import { openHostedAppGuarded } from "../../lib/ensureAppUi";
import { useLayoutStore } from "../../stores/layoutStore";
import { usePmProjectStore } from "../../stores/pm/projectStore";
import { usePmWorkflowStore } from "../../stores/pm/workflowStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import type { AppDto } from "../../lib/apps-api";

function app(id: string): AppDto {
    return {
        id,
        name: id,
        version: "1.0.0",
        description: "",
        icon: "",
        builtin: true,
        enabled: true,
        status: "running",
        port: null,
        runtime: "legacy",
        mcp_path: "/mcp",
        mcp_gateway_path: `/api/${id}/mcp`,
        mcp_url: null,
        ui_path: "/ui/",
        ui_mode: "webview",
        nav_label: id,
        nav_order: 0,
        nav_icon: null,
        icon_url: null,
        canvas_kind: "",
        canvas_extensions: [],
        installed_version: "1.0.0",
        installed_at: "",
        enabled_host: true,
    } as unknown as AppDto;
}

describe("openApp", () => {
    beforeEach(() => {
        vi.clearAllMocks();
    });

    it("opens 项目管理 as the projects home, never as a hosted canvas", async () => {
        await openApp(app("pm"));
        expect(openHostedAppGuarded).not.toHaveBeenCalled();
        expect(useLayoutStore.getState().navViewRequest).toBe("projects");
        expect(usePmWorkflowStore.getState().activePane).toBe("projects");
        expect(usePmProjectStore.getState().selected).toBe(null);
    });

    it("opens 文档库 as the docs home, never as a hosted canvas", async () => {
        await openApp(app("doc"));
        expect(openHostedAppGuarded).not.toHaveBeenCalled();
        expect(useLayoutStore.getState().navViewRequest).toBe("docs");
        expect(useDocTreeStore.getState().focusedLibraryId).toBe(null);
        expect(useDocTreeStore.getState().focusedDirId).toBe(null);
    });

    it("leaves a normal app on the hosted canvas", async () => {
        await openApp(app("wordcraft"));
        expect(openHostedAppGuarded).toHaveBeenCalledTimes(1);
    });

    it("home helpers reset the selection they own", () => {
        openProjectsHome();
        expect(usePmWorkflowStore.getState().activePane).toBe("projects");
        openDocsHome();
        expect(useDocEditorStore.getState().activeTabId).toBe(null);
    });
});
