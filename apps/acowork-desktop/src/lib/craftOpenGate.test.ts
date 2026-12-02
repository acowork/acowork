import { describe, it, expect, vi, beforeEach } from "vitest";

const h = vi.hoisted(() => ({
    listApps: vi.fn(),
    listInstallJobs: vi.fn(),
    startAppInstallFromUrl: vi.fn(),
    fetchGalleryIndex: vi.fn(),
    readCachedGalleryIndex: vi.fn(),
    loadHostPlatformToken: vi.fn(),
    bumpHostedAppsEpoch: vi.fn(),
    prompt: {
        show: vi.fn(() => "sess-1"),
        waitDecision: vi.fn(),
        setProgress: vi.fn(),
        setJob: vi.fn(),
        bindAbort: vi.fn(),
        dismiss: vi.fn(),
        sessions: {} as Record<string, { backgrounded?: boolean }>,
    },
}));

vi.mock("./apps-api", () => ({
    listApps: h.listApps,
    listInstallJobs: h.listInstallJobs,
    startAppInstallFromUrl: h.startAppInstallFromUrl,
    installErrorMessage: (err: unknown) =>
        err instanceof Error ? err.message : String(err),
    installErrorText: (_code?: string | null, message?: string | null) => message || "",
    installJobActive: (job: { phase: string }) =>
        job.phase !== "done" && job.phase !== "failed",
    AppApiError: class AppApiError extends Error {
        code?: string;
        status: number;
        constructor(status: number, message: string, code?: string) {
            super(message);
            this.status = status;
            this.code = code;
        }
    },
}));

vi.mock("./appGallery", async () => {
    const actual = await vi.importActual<typeof import("./appGallery")>("./appGallery");
    return {
        ...actual,
        fetchGalleryIndex: h.fetchGalleryIndex,
        readCachedGalleryIndex: h.readCachedGalleryIndex,
    };
});

vi.mock("./appPlatform", () => ({
    loadHostPlatformToken: h.loadHostPlatformToken,
}));

vi.mock("../stores/craftInstallPromptStore", () => ({
    useCraftInstallPromptStore: {
        getState: () => h.prompt,
    },
}));

vi.mock("../stores/layoutStore", () => ({
    useLayoutStore: {
        getState: () => ({ bumpHostedAppsEpoch: h.bumpHostedAppsEpoch }),
    },
}));

import { ensureCraftThenOpen, hasCraftForFile } from "./craftOpenGate";

const WORDCRAFT = {
    id: "wordcraft",
    name: "WordCraft",
    enabled: true,
    canvas_kind: "visual",
    canvas_extensions: ["docx", "doc"],
    nav_order: 1,
};

beforeEach(() => {
    h.listApps.mockReset();
    h.listInstallJobs.mockReset();
    h.startAppInstallFromUrl.mockReset();
    h.fetchGalleryIndex.mockReset();
    h.readCachedGalleryIndex.mockReset();
    h.loadHostPlatformToken.mockReset().mockResolvedValue("windows-x86_64");
    h.bumpHostedAppsEpoch.mockReset();
    h.prompt.show.mockReset().mockReturnValue("sess-1");
    h.prompt.waitDecision.mockReset();
    h.prompt.setProgress.mockReset();
    h.prompt.setJob.mockReset();
    h.prompt.bindAbort.mockReset();
    h.prompt.dismiss.mockReset();
    h.prompt.sessions = { "sess-1": { backgrounded: false } };
});

describe("hasCraftForFile", () => {
    it("is true for ungated formats without asking /apps", async () => {
        expect(await hasCraftForFile("a.pdf")).toBe(true);
        expect(h.listApps).not.toHaveBeenCalled();
    });

    it("is true when an enabled visual app claims the extension", async () => {
        h.listApps.mockResolvedValue([WORDCRAFT]);
        expect(await hasCraftForFile("paper.docx")).toBe(true);
    });

    it("is false when no app claims the Office format", async () => {
        h.listApps.mockResolvedValue([]);
        expect(await hasCraftForFile("paper.docx")).toBe(false);
    });
});

describe("ensureCraftThenOpen", () => {
    it("opens immediately when no craft gate applies", async () => {
        const open = vi.fn();
        await ensureCraftThenOpen("report.pdf", open);
        expect(open).toHaveBeenCalledTimes(1);
        expect(h.prompt.show).not.toHaveBeenCalled();
    });

    it("opens immediately when the matching craft app is already enabled", async () => {
        h.listApps.mockResolvedValue([WORDCRAFT]);
        const open = vi.fn();
        await ensureCraftThenOpen("paper.docx", open);
        expect(open).toHaveBeenCalledTimes(1);
        expect(h.prompt.show).not.toHaveBeenCalled();
    });

    it("does not open when the user cancels the install prompt", async () => {
        h.listApps.mockResolvedValue([]);
        h.fetchGalleryIndex.mockResolvedValue({
            schema_version: 1,
            apps: [
                {
                    id: "wordcraft",
                    name: "WordCraft",
                    summary: "",
                    publisher: { id: "acowork", display_name: "ACowork" },
                    license: "Apache-2.0",
                    repository: "",
                    categories: [],
                    package: { url: "https://x/w.app", sha256: "a".repeat(64) },
                    readme_md: "",
                    source_path: "",
                },
            ],
            base_url: "https://x",
        });
        h.prompt.waitDecision.mockResolvedValue(false);
        const open = vi.fn();
        await ensureCraftThenOpen("paper.docx", open);
        expect(h.prompt.show).toHaveBeenCalled();
        expect(open).not.toHaveBeenCalled();
        expect(h.startAppInstallFromUrl).not.toHaveBeenCalled();
    });

    it("installs then opens after the user confirms", async () => {
        // Gate → still missing after accept → ready after job.
        h.listApps
            .mockResolvedValueOnce([])
            .mockResolvedValueOnce([])
            .mockResolvedValue([{ ...WORDCRAFT, status: "ready" }]);
        h.fetchGalleryIndex.mockResolvedValue({
            schema_version: 1,
            apps: [
                {
                    id: "wordcraft",
                    name: "WordCraft",
                    summary: "",
                    publisher: { id: "acowork", display_name: "ACowork" },
                    license: "Apache-2.0",
                    repository: "",
                    categories: [],
                    package: { url: "https://x/w.app", sha256: "b".repeat(64) },
                    readme_md: "",
                    source_path: "",
                },
            ],
            base_url: "https://x",
        });
        h.prompt.waitDecision.mockResolvedValue(true);
        h.startAppInstallFromUrl.mockResolvedValue({
            job_id: "job-1",
            phase: "download",
            received_bytes: 0,
            total_bytes: 1,
            started_at: 1,
            hint_id: "wordcraft",
        });
        h.listInstallJobs.mockResolvedValue([
            {
                job_id: "job-1",
                phase: "done",
                received_bytes: 1,
                total_bytes: 1,
                started_at: 1,
                app_id: "wordcraft",
            },
        ]);
        const open = vi.fn();
        await ensureCraftThenOpen("paper.docx", open);
        expect(h.startAppInstallFromUrl).toHaveBeenCalledWith(
            "https://x/w.app",
            "b".repeat(64),
            "wordcraft",
        );
        expect(h.bumpHostedAppsEpoch).toHaveBeenCalled();
        expect(h.prompt.dismiss).toHaveBeenCalled();
        expect(open).toHaveBeenCalledTimes(1);
    });

    it("waits for status ready after the install job finishes", async () => {
        h.listApps
            .mockResolvedValueOnce([]) // gate: not installed
            .mockResolvedValueOnce([]) // re-check after accept
            .mockResolvedValueOnce([{ ...WORDCRAFT, status: "starting" }])
            .mockResolvedValue([{ ...WORDCRAFT, status: "ready" }]);
        h.fetchGalleryIndex.mockResolvedValue({
            schema_version: 1,
            apps: [
                {
                    id: "wordcraft",
                    name: "WordCraft",
                    summary: "",
                    publisher: { id: "acowork", display_name: "ACowork" },
                    license: "Apache-2.0",
                    repository: "",
                    categories: [],
                    package: { url: "https://x/w.app", sha256: "c".repeat(64) },
                    readme_md: "",
                    source_path: "",
                },
            ],
            base_url: "https://x",
        });
        h.prompt.waitDecision.mockResolvedValue(true);
        h.startAppInstallFromUrl.mockResolvedValue({
            job_id: "job-2",
            phase: "download",
            received_bytes: 0,
            total_bytes: 1,
            started_at: 1,
            hint_id: "wordcraft",
        });
        h.listInstallJobs.mockResolvedValue([
            {
                job_id: "job-2",
                phase: "done",
                received_bytes: 1,
                total_bytes: 1,
                started_at: 1,
                app_id: "wordcraft",
            },
        ]);
        const open = vi.fn();
        await ensureCraftThenOpen("paper.docx", open);
        expect(open).toHaveBeenCalledTimes(1);
        // Gate + starting + ready
        expect(h.listApps.mock.calls.length).toBeGreaterThanOrEqual(3);
    });
});
