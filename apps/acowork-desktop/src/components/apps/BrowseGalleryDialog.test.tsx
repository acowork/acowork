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
  installErrorText: (_code: string | null, message: string | null) => message ?? "",
  installJobActive: (job: { phase: string }) =>
    job.phase !== "done" && job.phase !== "failed",
  installJobPct: (job: { received_bytes: number; total_bytes: number }) =>
    job.total_bytes ? Math.round((job.received_bytes / job.total_bytes) * 100) : null,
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
import { listInstallJobs } from "../../lib/apps-api";

const LOCAL_INSTALL = "\0local";

function job(phase: string, error: string | null = null) {
  return {
    job_id: `job-${phase}`,
    hint_id: LOCAL_INSTALL,
    phase,
    received_bytes: 10,
    total_bytes: 10,
    started_at: 0,
    error,
  };
}

describe("BrowseGalleryDialog", () => {
  it("renders the gallery sheet without navigating away", async () => {
    render(<BrowseGalleryDialog onClose={vi.fn()} />);
    expect(screen.getByTestId("browse-gallery-dialog")).toBeTruthy();
    expect(screen.getByText("extensions.galleryTitle")).toBeTruthy();
    expect(await screen.findByText("Demo App")).toBeTruthy();
    expect(screen.getByText("extensions.install")).toBeTruthy();
  });

  it("drops a failed local install and states why, instead of a stuck progress row", async () => {
    vi.mocked(listInstallJobs).mockResolvedValue([job("failed", "missing app.toml")] as never);
    render(<BrowseGalleryDialog onClose={vi.fn()} />);
    expect(await screen.findByText("missing app.toml")).toBeTruthy();
    expect(screen.queryByText("extensions.installing")).toBeNull();
  });

  it("keeps showing progress while the job is still active", async () => {
    vi.mocked(listInstallJobs).mockResolvedValue([job("install")] as never);
    render(<BrowseGalleryDialog onClose={vi.fn()} />);
    expect(await screen.findByText("extensions.installing")).toBeTruthy();
  });
});
