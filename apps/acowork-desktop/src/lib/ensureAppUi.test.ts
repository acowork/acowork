import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./appUiCache", () => ({
    hasAppUiVersion: vi.fn(async () => false),
    installAppUiFromPath: vi.fn(async () => "0.23.1"),
    installAppUiFromUrl: vi.fn(async () => "0.23.1"),
    deriveHostedUiState: () => "backend_only",
    getAppUiStatus: vi.fn(async () => ({ appId: "x", versions: [], hidden: false, bytes: 0 })),
    hostVersion: () => "0.23.1",
}));

import { installAppUiFromSource } from "./ensureAppUi";
import { hasAppUiVersion, installAppUiFromPath, installAppUiFromUrl } from "./appUiCache";
import { appUiAllowsOpen } from "./ensureAppUi";
import { useLayoutStore } from "../stores/layoutStore";

describe("appUiAllowsOpen", () => {
    it("allows ready and ui_stale only", () => {
        expect(appUiAllowsOpen("ready")).toBe(true);
        expect(appUiAllowsOpen("ui_stale")).toBe(true);
        expect(appUiAllowsOpen("backend_only")).toBe(false);
        expect(appUiAllowsOpen("hidden")).toBe(false);
        expect(appUiAllowsOpen("not_installed")).toBe(false);
    });
});

/**
 * ADR-127: the post-install interface step is one function, so Gallery installs
 * and "Local .app" installs cannot disagree about when it runs.
 */
describe("installAppUiFromSource", () => {
    beforeEach(() => {
        vi.clearAllMocks();
        vi.mocked(hasAppUiVersion).mockResolvedValue(false);
    });

    it("unpacks the picked package's ui/ from its path", async () => {
        await installAppUiFromSource("pdfcraft", "0.23.1", {
            kind: "path",
            path: "C:/tmp/pdfcraft.app",
        });
        expect(installAppUiFromPath).toHaveBeenCalledWith(
            "pdfcraft",
            "0.23.1",
            "C:/tmp/pdfcraft.app",
        );
        expect(installAppUiFromUrl).not.toHaveBeenCalled();
    });

    it("unpacks from the gallery package when that is where the install came from", async () => {
        await installAppUiFromSource("pdfcraft", "0.23.1", {
            kind: "url",
            url: "https://example.com/pdfcraft.app",
            sha256: "abc",
        });
        expect(installAppUiFromUrl).toHaveBeenCalledWith(
            "pdfcraft",
            "0.23.1",
            "https://example.com/pdfcraft.app",
            "abc",
        );
        expect(installAppUiFromPath).not.toHaveBeenCalled();
    });

    it("does not re-unpack a version that is already cached", async () => {
        vi.mocked(hasAppUiVersion).mockResolvedValue(true);
        await installAppUiFromSource("pdfcraft", "0.23.1", {
            kind: "path",
            path: "C:/tmp/pdfcraft.app",
        });
        expect(installAppUiFromPath).not.toHaveBeenCalled();
    });

    it("bumps the hosted-apps epoch so every surface re-derives ui_state", async () => {
        const before = useLayoutStore.getState().hostedAppsEpoch;
        await installAppUiFromSource("pdfcraft", "0.23.1", {
            kind: "path",
            path: "C:/tmp/pdfcraft.app",
        });
        expect(useLayoutStore.getState().hostedAppsEpoch).toBe(before + 1);
    });

    it("treats an unreadable cache probe as unknown and still installs", async () => {
        vi.mocked(hasAppUiVersion).mockRejectedValue(new Error("command not found"));
        await installAppUiFromSource("pdfcraft", "0.23.1", {
            kind: "path",
            path: "C:/tmp/pdfcraft.app",
        });
        expect(installAppUiFromPath).toHaveBeenCalledTimes(1);
    });
});