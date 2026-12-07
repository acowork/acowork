/**
 * One installed set, many surfaces (ExtensionsView).
 *
 * An app can be installed from the Gallery sheet while the Apps panel is
 * already mounted. That panel holds its own `/api/apps` snapshot, so without a
 * shared invalidation signal it went on offering **Install** for an app the
 * left nav already listed and could open — the Apps home said "not installed"
 * for the same reason. `hostedAppsEpoch` is that signal (`layoutStore`); this
 * pins the dependency so the panel cannot quietly drop it again.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";

const h = vi.hoisted(() => ({
  listApps: vi.fn(),
  fetchGalleryIndex: vi.fn(),
  startAppInstallFromUrl: vi.fn(),
  listInstallJobs: vi.fn(),
  uninstallApp: vi.fn(),
  loadCurrentPlatformToken: vi.fn(),
  loadHostPlatformToken: vi.fn(),
}));

vi.mock("../lib/apps-api", async (importActual) => ({
  ...(await importActual<Record<string, unknown>>()),
  listApps: h.listApps,
  startAppInstallFromUrl: h.startAppInstallFromUrl,
  listInstallJobs: h.listInstallJobs,
  uninstallApp: h.uninstallApp,
}));
vi.mock("../lib/appGallery", async (importActual) => ({
  ...(await importActual<Record<string, unknown>>()),
  fetchGalleryIndex: h.fetchGalleryIndex,
}));
vi.mock("../lib/appPlatform", async (importActual) => ({
  ...(await importActual<Record<string, unknown>>()),
  loadCurrentPlatformToken: h.loadCurrentPlatformToken,
  loadHostPlatformToken: h.loadHostPlatformToken,
}));
vi.mock("../stores/settingsStore", () => ({
  useSettingsStore: (selector: (state: { gatewayMode: string }) => unknown) =>
    selector({ gatewayMode: "local" }),
}));
vi.mock("../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { ExtensionsView } from "./ExtensionsView";
import { useLayoutStore } from "../stores/layoutStore";
import type { AppDto } from "../lib/apps-api";

const FIGCRAFT: AppDto = {
    id: "com.acowork.figcraft",
    name: "FigCraft",
    version: "1.0.0",
    description: "",
    icon: "",
    builtin: false,
    enabled: true,
    status: "ready",
    port: 1,
    runtime: "generic",
    mcp_path: "/mcp",
    mcp_gateway_path: "/x",
    mcp_url: null,
    ui_path: "/ui/",
    ui_mode: "webview",
    nav_label: "FigCraft",
    nav_icon: "",
    nav_order: 0,
    health_path: "/health",
    permissions: [],
    installed_at: "1700000000",
};

function installableIndex() {
    return {
        schema_version: 1,
        base_url: "https://gallery.acowork.ai/data",
        apps: [
            {
                id: FIGCRAFT.id,
                name: "FigCraft",
                summary: "A diagram editor",
                publisher: { id: "acowork", display_name: "ACowork" },
                license: "MIT",
                repository: "https://github.com/acowork/figcraft",
                categories: [],
                icon: "",
                package: {
                    url: "https://github.com/acowork/figcraft/releases/download/v1/figcraft.app.zip",
                    sha256: "0".repeat(64),
                    size_bytes: 31_685_517,
                },
                readme_md: "",
                source_path: "apps/acowork/figcraft",
            },
        ],
    };
}

beforeEach(() => {
    localStorage.clear();
    h.loadCurrentPlatformToken.mockReset().mockResolvedValue(null);
    h.loadHostPlatformToken.mockReset().mockResolvedValue(null);
    h.listInstallJobs.mockResolvedValue([]);
    h.fetchGalleryIndex.mockResolvedValue(installableIndex() as never);
    h.startAppInstallFromUrl.mockReset();
});

describe("ExtensionsView installed-set invalidation", () => {
    it("stops offering Install once another surface reports the install", async () => {
        h.listApps.mockResolvedValue([]);
        render(<ExtensionsView />);
        await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
        fireEvent.click(screen.getByRole("option", { name: /FigCraft/ }));
        expect(await screen.findByRole("button", { name: "extensions.install" })).toBeTruthy();
        const readsBefore = h.listApps.mock.calls.length;

        // The Gallery sheet finished the install: the Gateway now lists the app.
        h.listApps.mockResolvedValue([FIGCRAFT]);
        act(() => useLayoutStore.getState().bumpHostedAppsEpoch());

        await waitFor(() =>
            expect(screen.queryByRole("button", { name: "extensions.install" })).toBeNull(),
        );
        expect(h.listApps.mock.calls.length).toBeGreaterThan(readsBefore);
    });

    it("does not re-read while nobody reports a change", async () => {
        h.listApps.mockResolvedValue([]);
        render(<ExtensionsView />);
        await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
        fireEvent.click(screen.getByRole("option", { name: /FigCraft/ }));
        expect(await screen.findByRole("button", { name: "extensions.install" })).toBeTruthy();
        // Settled: from here only a reported change may cost another read.
        const reads = h.listApps.mock.calls.length;
        await act(async () => {
            await new Promise((resolve) => setTimeout(resolve, 60));
        });
        expect(h.listApps.mock.calls.length).toBe(reads);
    });
});