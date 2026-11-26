/**
 * Apps workbench optimistic first paint + sync strip (ExtensionsView).
 *
 * Two complaints, two pins:
 *   1. every entry into the panel used to be blank-then-pop — the cards are
 *      now seeded from the persistent catalog, so they exist on frame one;
 *   2. a seeded panel then revalidates SILENTLY, which reads as a frozen
 *      list — while that network pass is in flight a thin spinner strip
 *      (role=status, the chat history's load-more shape) sits above the
 *      cards, and it disappears when the data lands.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";

const h = vi.hoisted(() => ({
  listApps: vi.fn(),
  fetchGalleryIndex: vi.fn(),
  installAppFromUrl: vi.fn(),
  loadCurrentPlatformToken: vi.fn(),
  gatewayMode: "local",
}));

vi.mock("../lib/apps-api", async (importActual) => ({
  ...(await importActual<Record<string, unknown>>()),
  listApps: h.listApps,
  installAppFromUrl: h.installAppFromUrl,
}));
vi.mock("../lib/appGallery", async (importActual) => ({
  ...(await importActual<Record<string, unknown>>()),
  fetchGalleryIndex: h.fetchGalleryIndex,
}));
vi.mock("../lib/appPlatform", async (importActual) => ({
  ...(await importActual<Record<string, unknown>>()),
  loadCurrentPlatformToken: h.loadCurrentPlatformToken,
}));
vi.mock("../stores/settingsStore", () => ({
  useSettingsStore: (selector: (state: { gatewayMode: string }) => unknown) =>
    selector({ gatewayMode: h.gatewayMode }),
}));
// The key-echo convention: t() returns the key, so assertions pin keys.
vi.mock("../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { ExtensionsView } from "./ExtensionsView";
import { writeCatalog } from "../lib/catalogCache";
import { getGatewayUrl } from "../lib/config";
import { DEFAULT_APP_GALLERY_INDEX_URL } from "../lib/appGallery";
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

function galleryIndex(
  icon: string,
  pkg: { url: string; sha256: string; platforms?: string[] } | null = null,
) {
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
        icon,
        package: pkg,
        readme_md: "",
        source_path: "apps/acowork/figcraft",
      },
    ],
  };
}

function seedCache() {
  writeCatalog(`installedApps:${getGatewayUrl()}`, [FIGCRAFT]);
  writeCatalog(`appGallery:${DEFAULT_APP_GALLERY_INDEX_URL}`, galleryIndex("https://gallery/a.png"));
}

describe("ExtensionsView optimistic first paint", () => {
  beforeEach(() => {
    localStorage.clear();
    h.listApps.mockReturnValue(new Promise<AppDto[]>(() => {}));
    h.fetchGalleryIndex.mockReturnValue(new Promise<never>(() => {}));
    h.installAppFromUrl.mockReset();
    h.loadCurrentPlatformToken.mockReset().mockReturnValue(new Promise(() => {}));
    h.gatewayMode = "local";
  });

  it("paints the cards on the first frame from the cache", () => {
    seedCache();
    render(<ExtensionsView />);
    // Synchronous: the card name must already be in the listbox.
    expect(screen.getByRole("option", { name: /FigCraft/ })).toBeTruthy();
  });

  it("shows a sync strip while the revalidation is in flight", () => {
    seedCache();
    render(<ExtensionsView />);
    const strip = screen.getByRole("status");
    expect(strip.textContent).toContain("common.loading");
  });

  it("drops the strip when the network answers", async () => {
    seedCache();
    h.listApps.mockResolvedValue([FIGCRAFT]);
    h.fetchGalleryIndex.mockResolvedValue(galleryIndex("https://gallery/a.png") as never);
    render(<ExtensionsView />);
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
  });

  it("cold machine: no cards, no crash, strip says it is working", () => {
    render(<ExtensionsView />);
    expect(screen.queryByRole("option")).toBeNull();
    expect(screen.getByRole("status").textContent).toContain("common.loading");
  });

  it("does not offer Install for a Windows-only package on macOS", async () => {
    h.listApps.mockResolvedValue([]);
    h.loadCurrentPlatformToken.mockResolvedValue("macos-aarch64");
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-windows.app.zip",
        sha256: "a".repeat(64),
        platforms: ["windows-x86_64"],
      }),
    );
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));

    expect(await screen.findByText("extensions.badgeUnsupported")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "extensions.install" })).toBeNull();
    expect(screen.getByText(/extensions.platformUnsupported/)).toBeTruthy();
    expect(h.installAppFromUrl).not.toHaveBeenCalled();
  });

  it("keeps the platform verdict when the catalog arrives after the token", async () => {
    let resolveCatalog!: (index: ReturnType<typeof galleryIndex>) => void;
    h.listApps.mockResolvedValue([]);
    h.loadCurrentPlatformToken.mockResolvedValue("macos-aarch64");
    h.fetchGalleryIndex.mockReturnValue(
      new Promise((resolve) => {
        resolveCatalog = resolve;
      }),
    );
    render(<ExtensionsView />);
    await act(async () => {});
    await act(async () => {
      resolveCatalog(
        galleryIndex("https://gallery/a.png", {
          url: "https://example.com/figcraft-windows.app.zip",
          sha256: "a".repeat(64),
          platforms: ["windows-x86_64"],
        }),
      );
    });

    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));
    expect(await screen.findByText("extensions.badgeUnsupported")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "extensions.install" })).toBeNull();
  });

  it("rechecks the platform when Install is clicked before the token arrives", async () => {
    let resolveToken!: (token: string) => void;
    h.loadCurrentPlatformToken.mockReturnValue(
      new Promise<string>((resolve) => {
        resolveToken = resolve;
      }),
    );
    writeCatalog(`installedApps:${getGatewayUrl()}`, []);
    writeCatalog(
      `appGallery:${DEFAULT_APP_GALLERY_INDEX_URL}`,
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-windows.app.zip",
        sha256: "a".repeat(64),
        platforms: ["windows-x86_64"],
      }),
    );
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));
    fireEvent.click(await screen.findByRole("button", { name: "extensions.install" }));

    await act(async () => resolveToken("macos-aarch64"));

    expect((await screen.findAllByText(/extensions.platformUnsupported/)).length).toBeGreaterThan(0);
    expect(h.installAppFromUrl).not.toHaveBeenCalled();
  });

  it("leaves platform validation to a remote Gateway", async () => {
    h.gatewayMode = "remote";
    h.listApps.mockResolvedValue([]);
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-windows.app.zip",
        sha256: "a".repeat(64),
        platforms: ["windows-x86_64"],
      }),
    );
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));

    expect(await screen.findByRole("button", { name: "extensions.install" })).toBeTruthy();
    expect(h.loadCurrentPlatformToken).not.toHaveBeenCalled();
  });

  it("shows online install progress while the request is pending", async () => {
    h.listApps.mockResolvedValue([]);
    h.loadCurrentPlatformToken.mockResolvedValue("macos-aarch64");
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-macos.app.zip",
        sha256: "a".repeat(64),
        platforms: ["macos-aarch64"],
      }),
    );
    h.installAppFromUrl.mockReturnValue(new Promise(() => {}));
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));
    fireEvent.click(await screen.findByRole("button", { name: "extensions.install" }));

    const installing = await screen.findByRole("button", {
      name: "extensions.installingOnline",
    });
    expect(installing).toHaveProperty("disabled", true);
    expect(h.installAppFromUrl).toHaveBeenCalledWith(
      "https://example.com/figcraft-macos.app.zip",
      "a".repeat(64),
    );
  });

  it("restores Install and shows the error after an online install fails", async () => {
    h.listApps.mockResolvedValue([]);
    h.loadCurrentPlatformToken.mockResolvedValue("macos-aarch64");
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-macos.app.zip",
        sha256: "a".repeat(64),
        platforms: ["macos-aarch64"],
      }),
    );
    h.installAppFromUrl.mockRejectedValue(new Error("download failed"));
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));
    fireEvent.click(await screen.findByRole("button", { name: "extensions.install" }));

    await waitFor(() =>
      expect(screen.getByRole("button", { name: "extensions.install" })).toHaveProperty(
        "disabled",
        false,
      ),
    );
    expect(screen.getByText("download failed")).toBeTruthy();
  });
});
