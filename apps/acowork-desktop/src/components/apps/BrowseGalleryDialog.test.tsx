import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";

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

const GALLERY_APP = {
  id: "demo-app",
  name: "Demo App",
  summary: "A demo",
  package: { url: "https://example.com/a.app", sha256: "abc" },
};

vi.mock("../../lib/appGallery", () => ({
  readCachedGalleryIndex: () => ({ apps: [GALLERY_APP] }),
  fetchGalleryIndex: vi.fn(async () => ({ apps: [GALLERY_APP] })),
  mergeGalleryCards: (
    gallery: Array<{ id: string; name: string; summary?: string; package?: unknown }>,
    installed: Array<{ id: string }> = [],
  ) =>
    gallery.map((g) => ({
      id: g.id,
      name: g.name,
      summary: g.summary ?? "",
      badge: "available" as const,
      package: g.package
        ? { url: "https://example.com/a.app", sha256: "abc" }
        : null,
      installed: installed.find((a) => a.id === g.id) ?? null,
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
  openHostedAppGuarded: vi.fn(async () => {}),
  installAppUiFromSource: vi.fn(async () => {}),
}));

vi.mock("../../lib/appUiCache", () => ({
  readLocalAppPackage: vi.fn(async () => new ArrayBuffer(8)),
}));

vi.mock("../../stores/settingsStore", () => ({
  useSettingsStore: (sel: (s: { gatewayMode: string }) => unknown) =>
    sel({ gatewayMode: "local" }),
}));

vi.mock("../../hooks/useEscapeClose", () => ({
  useEscapeClose: () => {},
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(async () => "C:/tmp/pdfcraft.app"),
}));

import { listApps, listInstallJobs, startAppInstallFromPackage } from "../../lib/apps-api";
import { installAppUiFromSource } from "../../lib/ensureAppUi";
import { useLayoutStore } from "../../stores/layoutStore";
import { BrowseGalleryDialog } from "./BrowseGalleryDialog";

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

function installedApp(status: string) {
  return {
    id: "demo-app",
    name: "Demo App",
    version: "0.23.1",
    installed_version: "0.23.1",
    description: "",
    icon: "",
    builtin: false,
    status,
  };
}

describe("BrowseGalleryDialog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(listApps).mockResolvedValue([]);
    vi.mocked(listInstallJobs).mockResolvedValue([]);
  });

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

  // ADR-127: "Local .app" installs the interface from the package the user just
  // picked, so Open app is usable without a detour through the app's detail page.
  it("unpacks the picked package's interface when the local install lands", async () => {
    const epochBefore = useLayoutStore.getState().hostedAppsEpoch;
    vi.mocked(startAppInstallFromPackage).mockResolvedValue({
      ...job("done"),
      app_id: "demo-app",
      installed_version: "0.23.1",
    } as never);
    render(<BrowseGalleryDialog onClose={vi.fn()} />);
    fireEvent.click(await screen.findByText("extensions.installLocal"));
    await waitFor(() =>
      expect(installAppUiFromSource).toHaveBeenCalledWith("demo-app", "0.23.1", {
        kind: "path",
        path: "C:/tmp/pdfcraft.app",
      }),
    );
    // The nav and the Apps panel hold their own `/api/apps` snapshots; this
    // signal is how they hear about an install finished here.
    await waitFor(() =>
      expect(useLayoutStore.getState().hostedAppsEpoch).toBeGreaterThan(epochBefore),
    );
  });

  // The card's status is the Gateway's live process state: the snapshot taken as
  // the job settles says "starting" for a second or two, and freezing it left
  // Open app disabled for good.
  it("re-reads the app status so Open app is enabled once the Gateway says ready", async () => {
    // Mount reads see the app "starting" (its process is coming up); the reads
    // after the install lands see "ready" — exactly the Gateway sequence.
    let processUp = false;
    vi.mocked(listApps).mockImplementation(async () => {
      return [installedApp(processUp ? "ready" : "starting")] as never;
    });
    vi.mocked(startAppInstallFromPackage).mockResolvedValue({
      ...job("done"),
      app_id: "demo-app",
      installed_version: "0.23.1",
    } as never);
    render(<BrowseGalleryDialog onClose={vi.fn()} />);
    const open = await screen.findByText("extensions.open");
    expect((open as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(screen.getByText("extensions.installLocal"));
    processUp = true;
    await waitFor(() =>
      expect((screen.getByText("extensions.open") as HTMLButtonElement).disabled).toBe(false),
    );
  });
});