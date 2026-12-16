import { describe, expect, it } from "vitest";
import type { AppDto } from "./apps-api";
import {
    hostedAppIconSrc,
    hostedAppLetter,
    hostedNavApps,
    isTreeShellNativeApp,
} from "./hostedNavApps";

function app(partial: Partial<AppDto> & Pick<AppDto, "id">): AppDto {
    return {
        name: partial.id,
        version: "1.0.0",
        description: "",
        icon: "",
        builtin: false,
        enabled: true,
        status: "ready",
        port: 18090,
        runtime: "generic",
        mcp_path: "/mcp",
        mcp_gateway_path: `/api/apps/${partial.id}/mcp`,
        mcp_url: null,
        ui_path: "/ui/",
        ui_mode: "webview",
        nav_label: partial.id,
        nav_icon: "",
        nav_order: 40,
        health_path: "/health",
        permissions: [],
        ...partial,
    };
}

describe("isTreeShellNativeApp", () => {
    it("flags pm and doc (dedicated Projects / Docs L1)", () => {
        expect(isTreeShellNativeApp("pm")).toBe(true);
        expect(isTreeShellNativeApp("doc")).toBe(true);
        expect(isTreeShellNativeApp("figcraft")).toBe(false);
    });
});

describe("hostedNavApps", () => {
    /** Dock every id in the list — what the old implicit behaviour was. */
    const dockAll = (apps: AppDto[]) => apps.map((a) => a.id);

    it("keeps non-builtin webview apps and sorts by nav_order", () => {
        const apps = [
            app({ id: "zed", nav_order: 50 }),
            app({ id: "figcraft", nav_order: 40, nav_label: "FigCraft" }),
            app({ id: "pm", builtin: true, nav_order: 10 }),
            app({ id: "native", ui_mode: "native", nav_order: 1 }),
        ];
        const slots = hostedNavApps(apps, dockAll(apps));
        expect(slots.map((a) => a.id)).toEqual(["figcraft", "zed"]);
    });

    it("drops locally hidden apps (ADR-127)", () => {
        const apps = [app({ id: "x" })];
        expect(hostedNavApps(apps, dockAll(apps), null, ["x"])).toEqual([]);
    });

    it("orders by install time so a new install is appended last", () => {
        const apps = [
            app({ id: "new", installed_at: "1700000002" }),
            app({ id: "old", installed_at: "1700000001" }),
        ];
        const slots = hostedNavApps(apps, dockAll(apps));
        expect(slots.map((a) => a.id)).toEqual(["old", "new"]);
    });

    it("keeps undated apps last and falls back to nav_order", () => {
        const apps = [
            app({ id: "undated", nav_order: 41 }),
            app({ id: "dated", installed_at: "1700000001" }),
        ];
        const slots = hostedNavApps(apps, dockAll(apps));
        expect(slots.map((a) => a.id)).toEqual(["dated", "undated"]);
    });

    it("gives an installed app no slot until the user docks it", () => {
        const apps = [app({ id: "figcraft" })];
        expect(hostedNavApps(apps, [])).toEqual([]);
        expect(hostedNavApps(apps, ["figcraft"]).map((a) => a.id)).toEqual(["figcraft"]);
    });

    it("keeps the app on screen in the rail even when it is not docked", () => {
        const apps = [
            app({ id: "figcraft", installed_at: "1700000001" }),
            app({ id: "deckcraft", installed_at: "1700000002" }),
        ];
        expect(hostedNavApps(apps, ["deckcraft"], "figcraft").map((a) => a.id)).toEqual([
            "figcraft",
            "deckcraft",
        ]);
    });

    it("keeps every keep-alive session on the rail even when undocked", () => {
        const apps = [
            app({ id: "figcraft", installed_at: "1700000001" }),
            app({ id: "wordcraft", installed_at: "1700000002" }),
            app({ id: "deckcraft", installed_at: "1700000003" }),
        ];
        expect(
            hostedNavApps(apps, ["deckcraft"], ["figcraft", "wordcraft"]).map((a) => a.id),
        ).toEqual(["figcraft", "wordcraft", "deckcraft"]);
    });

    it("does not resurrect a docked-but-hidden app", () => {
        const apps = [app({ id: "off" })];
        expect(hostedNavApps(apps, ["off"], "off", ["off"])).toEqual([]);
    });
});

describe("hosted app icon helpers", () => {
    it("uses http(s) icons as img src", () => {
        expect(
            hostedAppIconSrc(app({ id: "a", icon: "https://gallery.acowork.ai/x.png" })),
        ).toBe("https://gallery.acowork.ai/x.png");
        expect(hostedAppIconSrc(app({ id: "a", icon: "figcraft" }))).toBeNull();
    });

    it("falls back to the gallery catalog icon when the manifest stores a name", () => {
        expect(
            hostedAppIconSrc(app({ id: "figcraft", icon: "figcraft", nav_icon: "figcraft" }), {
                figcraft: "https://gallery.acowork.ai/apps/acowork/figcraft/assets/icon.png",
            }),
        ).toBe("https://gallery.acowork.ai/apps/acowork/figcraft/assets/icon.png");
    });

    it("prefers an absolute nav_icon over the gallery catalog", () => {
        expect(
            hostedAppIconSrc(
                app({ id: "figcraft", icon: "figcraft", nav_icon: "https://example.com/a.png" }),
                { figcraft: "https://gallery.acowork.ai/apps/acowork/figcraft/assets/icon.png" },
            ),
        ).toBe("https://example.com/a.png");
    });

    it("prefers a local host-package data URL over the gallery catalog", () => {
        expect(
            hostedAppIconSrc(
                app({ id: "figcraft", icon: "figcraft" }),
                { figcraft: "https://gallery.acowork.ai/apps/acowork/figcraft/assets/icon.png" },
                { figcraft: "data:image/png;base64,aaa" },
            ),
        ).toBe("data:image/png;base64,aaa");
    });

    it("letter comes from nav_label", () => {
        expect(hostedAppLetter(app({ id: "figcraft", nav_label: "FigCraft (ACowork)" }))).toBe("F");
    });

    it("falls back to the bundled nav artwork for the built-in apps", () => {
        // Built-ins have no catalog entry, so without this they render a
        // one-letter tile instead of their real icon.
        expect(hostedAppIconSrc(app({ id: "pm", icon: "kanban" }))).toBeTruthy();
        expect(hostedAppIconSrc(app({ id: "doc", icon: "file-text" }))).toBeTruthy();
        // A non-built-in without any icon still has no src → letter tile.
        expect(hostedAppIconSrc(app({ id: "figcraft" }))).toBeNull();
    });
});
