/**
 * Apps workbench first paint, sync strip and install feedback (ExtensionsView).
 *
 * Three complaints, three pins:
 *   1. every entry into the panel used to be blank-then-pop — the cards are
 *      now seeded from the persistent catalog, so they exist on frame one;
 *   2. a seeded panel then revalidates SILENTLY, which reads as a frozen
 *      list — while that network pass is in flight a thin spinner strip
 *      (role=status, the chat history's load-more shape) sits above the
 *      cards, and it disappears when the data lands.
 *   3. installs are Gateway-owned jobs: `POST /api/apps/install-url` answers
 *      `202 {job_id}` and the panel polls `/api/apps/install-jobs`. The job is
 *      what carries real byte progress, and refetching it on mount is what
 *      makes a running install survive switching panels.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";

const h = vi.hoisted(() => ({
  listApps: vi.fn(),
  fetchGalleryIndex: vi.fn(),
  startAppInstallFromUrl: vi.fn(),
  listInstallJobs: vi.fn(),
  uninstallApp: vi.fn(),
  loadCurrentPlatformToken: vi.fn(),
  loadHostPlatformToken: vi.fn(),
  gatewayMode: "local",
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
    selector({ gatewayMode: h.gatewayMode }),
}));
// The key-echo convention: t() returns the key, so assertions pin keys.
vi.mock("../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

import { ExtensionsView } from "./ExtensionsView";
import { writeCatalog } from "../lib/catalogCache";
import { getGatewayUrl } from "../lib/config";
import { DEFAULT_APP_GALLERY_INDEX_URL, RECOMMENDED_APP_IDS } from "../lib/appGallery";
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
  packages?: Record<string, { url: string; sha256: string; platforms?: string[] }>,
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
        ...(packages ? { packages } : {}),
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

// The platform gate reads the host token on mount and rechecks it when Install
// is clicked, so every test starts from a clean spy: a value resolved by one
// test must not decide another's verdict. The Gateway answers first (it is the
// machine the app runs on); "unknown" (null) means it is too old to report and
// only a local connection may then fall back to this machine. "Unknown" from
// both means no verdict — the card stays installable.
beforeEach(() => {
  h.loadCurrentPlatformToken.mockReset().mockResolvedValue(null);
  h.loadHostPlatformToken.mockReset().mockResolvedValue(null);
  h.gatewayMode = "local";
});

describe("ExtensionsView optimistic first paint", () => {
  beforeEach(() => {
    localStorage.clear();
    h.listApps.mockReturnValue(new Promise<AppDto[]>(() => {}));
    h.fetchGalleryIndex.mockReturnValue(new Promise<never>(() => {}));
    h.listInstallJobs.mockResolvedValue([]);
    h.startAppInstallFromUrl.mockReset();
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
});

describe("ExtensionsView install jobs", () => {
  /** A catalog card that is installable: package present, nothing installed. */
  function installableIndex() {
    const index = galleryIndex("");
    index.apps[0].package = {
      url: "https://github.com/acowork/figcraft/releases/download/v1/figcraft.app.zip",
      sha256: "0".repeat(64),
      size_bytes: 31_685_517,
    };
    return index;
  }

  /** A job as the Gateway reports one mid-download (4 MB of 31.6 MB ≈ 13 %). */
  const RUNNING = {
    job_id: "job-1",
    hint_id: FIGCRAFT.id,
    phase: "download" as const,
    received_bytes: 4_000_000,
    total_bytes: 31_685_517,
    started_at: 1_700_000_000,
  };

  beforeEach(() => {
    localStorage.clear();
    h.listApps.mockResolvedValue([]);
    h.fetchGalleryIndex.mockResolvedValue(installableIndex() as never);
    h.listInstallJobs.mockResolvedValue([]);
    h.startAppInstallFromUrl.mockResolvedValue({
      job_id: "job-1",
      hint_id: FIGCRAFT.id,
      phase: "download",
      received_bytes: 0,
      total_bytes: 31_685_517,
      started_at: 1_700_000_000,
    });
  });

  it("reattaches to a running install on entry — the job is the Gateway's, not this view's", async () => {
    // Coming back to the panel with a download already running: the old
    // view-local state had nothing to show and offered Install again, which
    // started a SECOND download of the same package.
    h.listInstallJobs.mockResolvedValue([RUNNING]);
    render(<ExtensionsView />);

    // The same phase line is rendered on the card AND in the detail pane;
    // either one proves the view reattached to the Gateway's job.
    const progress = await screen.findAllByText("extensions.downloading");
    expect(progress.length).toBeGreaterThan(0);
    // Card AND detail pane both draw the bar for the same job.
    expect(screen.getAllByText("13%").length).toBeGreaterThan(0);
    // The card is still offering its install action, but the button is busy
    // and reads as progress rather than "Install".
    fireEvent.click(screen.getByRole("option", { name: /FigCraft/ }));
    const button = await screen.findByRole("button", { name: /extensions\.downloading/ });
    expect(button.getAttribute("aria-busy")).toBe("true");
    expect((button as HTMLButtonElement).disabled).toBe(true);
  });

  it("a download with no known size starts the bar at 0 %, not full", async () => {
    // Before the first bytes land the Gateway has no Content-Length yet. A
    // full-width bar here reads as "finished" and then visibly drops back to
    // 0 once the size arrives.
    const job = { ...RUNNING, received_bytes: 0, total_bytes: null };
    h.listInstallJobs.mockResolvedValue([job]);
    h.startAppInstallFromUrl.mockResolvedValue(job);
    render(<ExtensionsView />);

    await screen.findAllByText("extensions.downloading");
    const [, , fill] = screen.getAllByRole("status")[0].querySelectorAll("div");
    expect((fill as HTMLElement).style.width).toBe("0%");
  });

  it("starting an install shows the job's progress instead of a dead button", async () => {
    render(<ExtensionsView />);
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull());

    fireEvent.click(screen.getByRole("option", { name: /FigCraft/ }));
    fireEvent.click(screen.getByRole("button", { name: "extensions.install" }));

    // The POST only ACCEPTED the work; the job it answered with is what the
    // panel renders, and the Gateway's own id is sent back as the hint.
    await waitFor(() => expect(h.startAppInstallFromUrl).toHaveBeenCalledTimes(1));
    expect(h.startAppInstallFromUrl.mock.calls[0][2]).toBe(FIGCRAFT.id);
    const button = await screen.findByRole("button", { name: /extensions\.downloading/ });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    // Same job on the card and in the detail pane: 0 % just started.
    expect(screen.getAllByText("0%").length).toBeGreaterThan(0);
  });

  it("a failed job surfaces the gateway's code and detail", async () => {
    h.listInstallJobs.mockResolvedValue([
      {
        ...RUNNING,
        phase: "failed",
        error_code: "package_malformed",
        error: "download body: connection reset",
        finished_at: 1_700_000_030,
      },
    ]);
    render(<ExtensionsView />);

    // A failed job's copy lives in the detail pane, so the card has to be
    // selected first — the list row only carries a status dot.
    await waitFor(() => expect(screen.queryByText(/应用包格式无效/)).toBeTruthy());
    const line = await screen.findByText(/应用包格式无效/);
    expect(line.textContent).toContain("connection reset");
  });

  it("uninstalling keeps the card selected and flips it to Install", async () => {
    // The card did not disappear from the catalog, only its installed copy
    // did: clearing the selection left the detail pane blank.
    h.listApps.mockResolvedValueOnce([FIGCRAFT]).mockResolvedValue([]);
    h.fetchGalleryIndex.mockResolvedValue(installableIndex() as never);
    render(<ExtensionsView />);

    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));
    // The row's Uninstall opens the confirm bar (and is replaced by it), so
    // the second click is again the only button with that name.
    fireEvent.click(screen.getByRole("button", { name: "extensions.uninstall" }));
    fireEvent.click(screen.getByRole("button", { name: "extensions.uninstall" }));

    await waitFor(() => expect(h.uninstallApp).toHaveBeenCalledTimes(1));
    await waitFor(() =>
        expect(screen.getByRole("button", { name: "extensions.install" })).toBeTruthy(),
    );
    expect(screen.getByRole("option", { name: /FigCraft/ }).getAttribute("aria-selected")).toBe("true");
    expect(screen.queryByText("extensions.selectHint")).toBeNull();
  });
});

describe("ExtensionsView app status", () => {
  beforeEach(() => {
    localStorage.clear();
    h.listInstallJobs.mockResolvedValue([]);
  });

  it("a starting app flips to running without a remount, and the dot says what it means", async () => {
    // The install job's single reloadAll() lands before the spawned process
    // answers: the dot used to sit amber until the panel was re-entered.
    h.listApps
      .mockResolvedValueOnce([{ ...FIGCRAFT, status: "starting" }])
      .mockResolvedValue([FIGCRAFT]);
    h.fetchGalleryIndex.mockResolvedValue(galleryIndex("") as never);
    render(<ExtensionsView />);

    // Colour alone says nothing: the dot carries the status as a label.
    // The dot is rendered per surface (card + detail), so match the set.
    expect((await screen.findAllByLabelText("extensions.statusStarting")).length).toBeGreaterThan(0);
    await waitFor(
      () => expect(screen.getAllByLabelText("extensions.statusReady").length).toBeGreaterThan(0),
      { timeout: 4000 },
    );
  });
});

describe("ExtensionsView recommendations (the Apps home state)", () => {
  /** An installed app with a real id — the `installed` half of the fixture. */
  function installed(id: string): AppDto {
    return { ...FIGCRAFT, id, name: id };
  }

  /** Every recommended id in the catalog, all with a downloadable package. */
  function recommendedIndex() {
    return {
      schema_version: 1,
      base_url: "https://gallery.acowork.ai/data",
      apps: RECOMMENDED_APP_IDS.map((id) => ({
        id,
        name: id,
        summary: `${id} summary`,
        publisher: { id: "acowork", display_name: "ACowork" },
        license: "MIT",
        repository: `https://github.com/acowork/${id}-app`,
        categories: [],
        icon: "",
        latest_version: "1.0.0",
        package: {
          url: `https://github.com/acowork/${id}-app/releases/download/v1/${id}.app.zip`,
          sha256: "0".repeat(64),
          size_bytes: 20_000_000,
        },
        readme_md: "",
        source_path: `apps/acowork/${id}-app`,
      })),
    };
  }

  function mount(installedIds: string[]) {
    h.listApps.mockResolvedValue(installedIds.map(installed));
    h.fetchGalleryIndex.mockResolvedValue(recommendedIndex() as never);
    h.listInstallJobs.mockResolvedValue([]);
    // Echo the hint id the way the Gateway does, so the batch's own jobs map
    // back onto the tiles they came from.
    h.startAppInstallFromUrl.mockImplementation(
      async (_url: string, _sha: string, hint: string) => ({
        job_id: `job-${hint}`,
        hint_id: hint,
        phase: "download",
        received_bytes: 0,
        total_bytes: 20_000_000,
        started_at: 1_700_000_000,
      }),
    );
    return render(<ExtensionsView />);
  }

  beforeEach(() => {
    localStorage.clear();
    h.startAppInstallFromUrl.mockClear();
  });

  it("one click installs the missing ones only — never what is already there", async () => {
    mount(["wordcraft", "pdfcraft"]);

    fireEvent.click(
      await screen.findByRole("button", { name: "extensions.recommendedInstallAll" }),
    );
    await waitFor(() => expect(h.startAppInstallFromUrl).toHaveBeenCalledTimes(2));
    // Catalog order, and the two installed apps are not re-downloaded.
    expect(h.startAppInstallFromUrl.mock.calls.map((c) => c[2])).toEqual([
      "gridcraft",
      "deckcraft",
    ]);
  });

  it("all four installed: the install button is gone, both shelves open instead", async () => {
    mount([...RECOMMENDED_APP_IDS]);

    expect(await screen.findByText("extensions.recommendedAllInstalled")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "extensions.recommendedInstallAll" })).toBeNull();
    // The home carries two shelves (推荐 / 已安装), and an app that is both
    // recommended and installed really is on both — so it has one Open on
    // its tile and one on its installed row. The left list has none while
    // nothing is selected.
    const recommended = within(
      screen.getByRole("region", { name: "extensions.recommendedTitle" }),
    );
    const installed = within(
      screen.getByRole("region", { name: "extensions.installedTitle" }),
    );
    expect(recommended.getAllByRole("button", { name: "extensions.open" })).toHaveLength(4);
    expect(installed.getAllByRole("button", { name: "extensions.open" })).toHaveLength(4);
  });

  it("a selected card hands the pane back to the home shelves", async () => {
    mount([...RECOMMENDED_APP_IDS]);

    // Entry state is the home: 推荐 above, 已安装 below.
    expect(await screen.findByRole("region", { name: "extensions.installedTitle" })).toBeTruthy();

    fireEvent.click(await screen.findByRole("option", { name: /wordcraft/ }));
    // Selecting a card replaces the home…
    expect(screen.queryByRole("region", { name: "extensions.installedTitle" })).toBeNull();
    // …and the detail page hands it back. It used to be a one-way door: no
    // back and no close, so the only route home was leaving the view.
    fireEvent.click(screen.getByRole("button", { name: "extensions.back" }));
    expect(screen.getByRole("region", { name: "extensions.installedTitle" })).toBeTruthy();
  });

  it("a batch in flight disables the button instead of starting the downloads twice", async () => {
    mount(["wordcraft", "pdfcraft"]);

    fireEvent.click(
      await screen.findByRole("button", { name: "extensions.recommendedInstallAll" }),
    );
    const busy = await screen.findByRole("button", { name: "extensions.installing" });
    expect((busy as HTMLButtonElement).disabled).toBe(true);
    expect(h.startAppInstallFromUrl).toHaveBeenCalledTimes(2);
  });

  // The one thing knowable before a byte is downloaded: a package built for
  // another platform cannot run here. Every gallery entry today ships
  // windows-x86_64 only, so on a Mac this is the difference between a card that
  // installs and one that fails 77 MB later.
  it("does not offer Install for a Windows-only package on macOS", async () => {
    h.listApps.mockResolvedValue([]);
    h.loadCurrentPlatformToken.mockResolvedValue("macos-aarch64");
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-windows.app.zip",
        sha256: "a".repeat(64),
        platforms: ["windows-x86_64"],
      }) as never,
    );
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));

    expect(await screen.findByText("extensions.badgeUnsupported")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "extensions.install" })).toBeNull();
    expect(screen.getByText(/extensions.platformUnsupported/)).toBeTruthy();
    expect(h.startAppInstallFromUrl).not.toHaveBeenCalled();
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
    await waitFor(() => expect(h.loadCurrentPlatformToken).toHaveBeenCalled());
    await waitFor(() => {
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

    await waitFor(() => resolveToken("macos-aarch64"));

    expect(
      (await screen.findAllByText(/extensions.platformUnsupported/)).length,
    ).toBeGreaterThan(0);
    expect(h.startAppInstallFromUrl).not.toHaveBeenCalled();
  });

  it("leaves platform validation to a Gateway too old to report its platform", async () => {
    h.gatewayMode = "remote";
    h.listApps.mockResolvedValue([]);
    h.loadCurrentPlatformToken.mockResolvedValue("macos-aarch64");
    h.loadHostPlatformToken.mockResolvedValue(null);
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-windows.app.zip",
        sha256: "a".repeat(64),
        platforms: ["windows-x86_64"],
      }) as never,
    );
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));

    // This machine's token describes the screen, not the server that would run
    // the app, so it is never consulted: the card stays installable and the
    // Gateway's own gate decides.
    expect(await screen.findByRole("button", { name: "extensions.install" })).toBeTruthy();
    expect(h.loadCurrentPlatformToken).not.toHaveBeenCalled();
  });

  // The Gateway downloads, unpacks and spawns the app itself — only the UI is
  // streamed — so its platform is the verdict on a remote connection too, and
  // it overrides what this machine could run.
  it("judges a remote catalog by the Gateway's platform, not this machine's", async () => {
    h.gatewayMode = "remote";
    h.listApps.mockResolvedValue([]);
    h.loadCurrentPlatformToken.mockResolvedValue("macos-aarch64");
    h.loadHostPlatformToken.mockResolvedValue("windows-x86_64");
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", {
        url: "https://example.com/figcraft-macos.app.zip",
        sha256: "a".repeat(64),
        platforms: ["macos-aarch64"],
      }) as never,
    );
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));

    expect(await screen.findByText("extensions.badgeUnsupported")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "extensions.install" })).toBeNull();
    expect(h.loadCurrentPlatformToken).not.toHaveBeenCalled();
  });

  // One app, several builds: the catalog publishes a file per platform and the
  // host picks its own. The old single-`package` shape could only ever show one
  // of them, so every other platform saw the entry as unsupported.
  it("installs the build that matches the host out of a multi-platform catalog", async () => {
    h.listApps.mockResolvedValue([]);
    h.loadHostPlatformToken.mockResolvedValue("macos-aarch64");
    h.fetchGalleryIndex.mockResolvedValue(
      galleryIndex("https://gallery/a.png", null, {
        "windows-x86_64": {
          url: "https://example.com/figcraft-windows.app.zip",
          sha256: "w".repeat(64),
        },
        "macos-aarch64": {
          url: "https://example.com/figcraft-macos.app.zip",
          sha256: "m".repeat(64),
        },
      }),
    );
    h.startAppInstallFromUrl.mockResolvedValue({
      job_id: "job-1",
      hint_id: FIGCRAFT.id,
      phase: "download",
      received_bytes: 0,
      total_bytes: null,
    });
    render(<ExtensionsView />);
    fireEvent.click(await screen.findByRole("option", { name: /FigCraft/ }));

    fireEvent.click(await screen.findByRole("button", { name: "extensions.install" }));
    await waitFor(() => expect(h.startAppInstallFromUrl).toHaveBeenCalledTimes(1));
    expect(h.startAppInstallFromUrl.mock.calls[0][0]).toBe(
      "https://example.com/figcraft-macos.app.zip",
    );
    expect(h.startAppInstallFromUrl.mock.calls[0][1]).toBe("m".repeat(64));
  });
});
