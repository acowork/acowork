import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";

vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock("../../lib/apps-api", () => ({
  listApps: vi.fn(async () => []),
  listInstallJobs: vi.fn(async () => []),
  startAppInstallFromUrl: vi.fn(),
  startAppInstallFromPackage: vi.fn(),
  installErrorMessage: (e: unknown) => String(e),
  installJobActive: () => false,
}));

vi.mock("../../lib/appGallery", () => ({
  readCachedGalleryIndex: () => ({
    apps: [
      {
        id: "demo-app",
        name: "Demo App",
        summary: "A demo",
        package: { url: "https://example.com/a.app", sha256: "abc" },
      },
    ],
  }),
  fetchGalleryIndex: vi.fn(async () => ({
    apps: [
      {
        id: "demo-app",
        name: "Demo App",
        summary: "A demo",
        package: { url: "https://example.com/a.app", sha256: "abc" },
      },
    ],
  })),
  mergeGalleryCards: (
    gallery: Array<{ id: string; name: string; summary?: string; package?: unknown }>,
  ) =>
    gallery.map((g) => ({
      id: g.id,
      name: g.name,
      summary: g.summary ?? "",
      badge: "available" as const,
      package: g.package
        ? { url: "https://example.com/a.app", sha256: "abc" }
        : null,
      installed: null,
      gallery: g,
      icon: null,
      publisherLabel: null,
      versionLabel: null,
    })),
  filterGalleryCards: (cards: unknown[]) => cards,
  pickPackage: () => ({ url: "https://example.com/a.app", sha256: "abc" }),
  galleryPackages: () => [{ url: "https://example.com/a.app", sha256: "abc" }],
  declaredPlatforms: () => [],
}));

vi.mock("../../lib/appPlatform", () => ({
  formatPlatformTokens: () => "—",
  loadHostPlatformToken: vi.fn(async () => "windows-x86_64"),
  loadCurrentPlatformToken: vi.fn(async () => "windows-x86_64"),
}));

vi.mock("../../lib/ensureAppUi", () => ({
  openHostedAppGuarded: vi.fn(),
}));

vi.mock("../../stores/settingsStore", () => ({
  useSettingsStore: (sel: (s: { gatewayMode: string }) => unknown) =>
    sel({ gatewayMode: "local" }),
}));

vi.mock("../../hooks/useEscapeClose", () => ({
  useEscapeClose: () => {},
}));

import { BrowseGalleryDialog } from "./BrowseGalleryDialog";

describe("BrowseGalleryDialog", () => {
  it("renders the gallery sheet without navigating away", async () => {
    render(<BrowseGalleryDialog onClose={vi.fn()} />);
    expect(screen.getByTestId("browse-gallery-dialog")).toBeTruthy();
    expect(screen.getByText("extensions.galleryTitle")).toBeTruthy();
    expect(await screen.findByText("Demo App")).toBeTruthy();
    expect(screen.getByText("extensions.install")).toBeTruthy();
  });
});
