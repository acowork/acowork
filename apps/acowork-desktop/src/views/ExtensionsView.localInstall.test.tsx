/**
 * Local `.app` install opens the detail page the moment the file is picked.
 *
 * Reading the package and uploading it to the Gateway takes seconds (longer
 * still when the Gateway is remote), and during all of it the home used to
 * show one disabled button — nothing said the click had done anything. The
 * detail pane must be up with the upload already showing, before the Gateway
 * has answered a job or named the app.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";

const h = vi.hoisted(() => ({
    listApps: vi.fn(),
    listInstallJobs: vi.fn(),
    fetchGalleryIndex: vi.fn(),
    readLocalAppPackage: vi.fn(),
    startAppInstallFromPackage: vi.fn(),
    loadCurrentPlatformToken: vi.fn(),
    loadHostPlatformToken: vi.fn(),
    open: vi.fn(),
}));

vi.mock("../lib/apps-api", async (importActual) => ({
    ...(await importActual<Record<string, unknown>>()),
    listApps: h.listApps,
    listInstallJobs: h.listInstallJobs,
    startAppInstallFromPackage: h.startAppInstallFromPackage,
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
vi.mock("../lib/appUiCache", async (importActual) => ({
    ...(await importActual<Record<string, unknown>>()),
    fetchAppUiCacheReport: vi.fn(async () => ({ apps: [] })),
    getAppUiStatus: vi.fn(async () => ({ installed: false })),
    hasAppUiVersion: vi.fn(async () => true),
    readLocalAppPackage: h.readLocalAppPackage,
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: h.open }));
vi.mock("../stores/settingsStore", () => ({
    useSettingsStore: (selector: (state: { gatewayMode: string }) => unknown) =>
        selector({ gatewayMode: "local" }),
}));
vi.mock("../i18n/useTranslation", () => ({
    useTranslation: () => ({ t: (key: string) => key }),
}));

import { ExtensionsView } from "./ExtensionsView";

beforeEach(() => {
    localStorage.clear();
    h.loadCurrentPlatformToken.mockReset().mockResolvedValue(null);
    h.loadHostPlatformToken.mockReset().mockResolvedValue(null);
    h.listApps.mockReset().mockResolvedValue([]);
    h.listInstallJobs.mockReset().mockResolvedValue([]);
    h.fetchGalleryIndex.mockReset().mockResolvedValue({
        schema_version: 1,
        base_url: "https://gallery.acowork.ai/data",
        apps: [],
    });
    h.open.mockReset().mockResolvedValue("C:/tmp/demo.app");
    h.readLocalAppPackage.mockReset().mockResolvedValue(new ArrayBuffer(8));
    // The upload is the slow half: it must not be what reveals the page.
    h.startAppInstallFromPackage.mockReset().mockReturnValue(new Promise(() => {}));
});

describe("ExtensionsView local install", () => {
    it("opens the detail page with an upload state before the Gateway answers", async () => {
        render(<ExtensionsView />);
        await waitFor(() => expect(screen.queryByRole("status")).toBeNull());

        const shelf = screen.getByRole("region", { name: "extensions.galleryTitle" });
        fireEvent.click(
            within(shelf).getByRole("button", { name: /extensions.installLocal/ }),
        );

        // The detail pane, not the home: the placeholder card is the picked file.
        expect(await screen.findByText("demo.app")).toBeTruthy();
        expect(screen.getByRole("tabpanel", { name: "extensions.detail" })).toBeTruthy();
        expect(screen.queryByRole("region", { name: "extensions.galleryTitle" })).toBeNull();
        expect(screen.getByText("extensions.uploading")).toBeTruthy();
    });
});
