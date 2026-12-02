// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// Gate for opening Office workspace files that need a craft app
// (wordcraft / gridcraft / deckcraft). Without the app, Desktop prompts to
// install it and only opens the preview after a successful install — there
// is no Office→PDF convert path.

import { pickVisualApp } from "../components/editor/visualCanvas";
import { requiredCraftAppId } from "../components/editor/filePreview";
import {
    fetchGalleryIndex,
    pickPackage,
    readCachedGalleryIndex,
    type GalleryApp,
} from "./appGallery";
import { loadHostPlatformToken } from "./appPlatform";
import {
    AppApiError,
    installErrorMessage,
    installErrorText,
    installJobActive,
    listApps,
    listInstallJobs,
    startAppInstallFromUrl,
    type InstallJobDto,
} from "./apps-api";
import { useCraftInstallPromptStore } from "../stores/craftInstallPromptStore";
import { useLayoutStore } from "../stores/layoutStore";

export { requiredCraftAppId };

const INSTALL_POLL_MS = 600;
const INSTALL_POLL_TIMEOUT_MS = 10 * 60 * 1000;
/** Same cadence as ExtensionsView: job `done` only means the supervisor was
 *  spawned — UI proxy 503s until `status === "ready"`. */
const READY_POLL_MS = 1500;
const READY_POLL_MAX = 20;

const CRAFT_DISPLAY_NAMES: Readonly<Record<string, string>> = {
    wordcraft: "WordCraft",
    gridcraft: "GridCraft",
    deckcraft: "DeckCraft",
};

/** Fallback display name when the gallery catalog is unavailable. */
export function craftAppDisplayName(appId: string): string {
    return CRAFT_DISPLAY_NAMES[appId] ?? appId;
}

/** True when an enabled visual app already claims this file. */
export async function hasCraftForFile(fileName: string): Promise<boolean> {
    if (!requiredCraftAppId(fileName)) return true;
    const apps = await listApps();
    return pickVisualApp(apps, fileName) !== null;
}

/**
 * Resolve the gallery package for a recommended craft app on this host.
 * Prefers a fresh catalog fetch; falls back to the last cached index.
 */
export async function resolveCraftGalleryPackage(
    appId: string,
): Promise<{ app: GalleryApp; url: string; sha256: string }> {
    let index = readCachedGalleryIndex();
    try {
        index = await fetchGalleryIndex();
    } catch {
        if (!index) throw new Error("gallery unavailable");
    }
    const app = index.apps.find((a) => a.id === appId);
    if (!app) throw new Error(`gallery missing ${appId}`);
    const token = await loadHostPlatformToken();
    const pkg = pickPackage(app, token);
    if (!pkg?.url || !pkg.sha256) {
        throw new Error(`no installable package for ${appId}`);
    }
    return { app, url: pkg.url, sha256: pkg.sha256 };
}

export interface InstallCraftOptions {
    /** Fired on each poll with the live job (download % / phase). */
    onProgress?: (job: InstallJobDto) => void;
    /** Abort mid-wait (dialog Cancel). Gateway job may keep running. */
    signal?: AbortSignal;
}

/** Start a gallery install and wait until the job finishes AND the app is ready. */
export async function installCraftApp(
    appId: string,
    opts: InstallCraftOptions = {},
): Promise<void> {
    throwIfAborted(opts.signal);
    const { url, sha256 } = await resolveCraftGalleryPackage(appId);
    throwIfAborted(opts.signal);
    const started = await startAppInstallFromUrl(url, sha256, appId);
    opts.onProgress?.(started);
    const finished = await waitForInstallJob(started.job_id, opts);
    if (finished.phase === "failed") {
        throw new AppApiError(
            500,
            installErrorText(finished.error_code, finished.error) ||
                finished.error ||
                "install failed",
            finished.error_code ?? undefined,
        );
    }
    // Job `done` only kicked the supervisor — wait until the UI proxy can
    // answer before the caller opens the file (otherwise AppFrame loads a
    // 503 and the first open looks permanently broken).
    await waitForAppReady(appId, opts);
}

/**
 * Poll `/api/apps` until `appId` is enabled and `status === "ready"`.
 * Mirrors ExtensionsView's launch poll so Open and craft-open agree.
 */
export async function waitForAppReady(
    appId: string,
    opts: InstallCraftOptions = {},
): Promise<void> {
    for (let tick = 0; tick < READY_POLL_MAX; tick++) {
        throwIfAborted(opts.signal);
        const apps = await listApps();
        const app = apps.find((a) => a.id === appId);
        if (app?.enabled && (app.status || "").toLowerCase() === "ready") {
            return;
        }
        // Keep the dialog on the "starting" phase while we wait.
        opts.onProgress?.({
            job_id: `ready:${appId}`,
            phase: "start",
            received_bytes: 0,
            total_bytes: 0,
            started_at: Date.now(),
            hint_id: appId,
            app_id: appId,
        });
        await sleep(READY_POLL_MS, opts.signal);
    }
    throw new Error(`app ${appId} did not become ready`);
}

async function waitForInstallJob(
    jobId: string,
    opts: InstallCraftOptions,
): Promise<InstallJobDto> {
    const deadline = Date.now() + INSTALL_POLL_TIMEOUT_MS;
    while (Date.now() < deadline) {
        throwIfAborted(opts.signal);
        const jobs = await listInstallJobs();
        const job = jobs.find((j) => j.job_id === jobId);
        if (job) {
            opts.onProgress?.(job);
            if (!installJobActive(job)) return job;
        }
        await sleep(INSTALL_POLL_MS, opts.signal);
    }
    throw new Error("install timed out");
}

function throwIfAborted(signal?: AbortSignal): void {
    if (signal?.aborted) {
        throw new DOMException("Install cancelled", "AbortError");
    }
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
    return new Promise((resolve, reject) => {
        if (signal?.aborted) {
            reject(new DOMException("Install cancelled", "AbortError"));
            return;
        }
        const timer = setTimeout(() => {
            signal?.removeEventListener("abort", onAbort);
            resolve();
        }, ms);
        const onAbort = () => {
            clearTimeout(timer);
            reject(new DOMException("Install cancelled", "AbortError"));
        };
        signal?.addEventListener("abort", onAbort, { once: true });
    });
}

function isAbortError(err: unknown): boolean {
    return err instanceof DOMException && err.name === "AbortError";
}

/**
 * Ensure the craft app for `fileName` is installed, then call `open`.
 *
 * - No gate (pdf / non-office) → open immediately.
 * - Matching visual app already enabled → open immediately.
 * - Otherwise show the install confirm dialog; on accept install, bump the
 *   hosted-apps epoch, then open. Cancel / failed install never opens.
 */
export async function ensureCraftThenOpen(
    fileName: string,
    open: () => void | Promise<void>,
): Promise<void> {
    const appId = requiredCraftAppId(fileName);
    if (!appId) {
        await open();
        return;
    }

    const apps = await listApps();
    if (pickVisualApp(apps, fileName)) {
        await open();
        return;
    }

    let appName = craftAppDisplayName(appId);
    try {
        const resolved = await resolveCraftGalleryPackage(appId);
        if (resolved.app.name?.trim()) appName = resolved.app.name.trim();
    } catch {
        // Confirm still works with the fallback display name; install will
        // re-resolve the package and surface a real error if the catalog is down.
    }

    const prompt = useCraftInstallPromptStore.getState();
    const sessionId = prompt.show({ appId, appName, fileName });

    // Retry loop: a failed install keeps the session for another attempt.
    for (;;) {
        const accepted = await prompt.waitDecision(sessionId);
        if (!accepted) return;

        // Another concurrent open may have finished installing this app.
        const already = await listApps();
        if (pickVisualApp(already, fileName)) {
            prompt.dismiss(sessionId);
            useLayoutStore.getState().bumpHostedAppsEpoch();
            await open();
            return;
        }

        const ac = new AbortController();
        prompt.bindAbort(sessionId, () => ac.abort());
        prompt.setProgress(sessionId, { installing: true, error: null, job: null });
        try {
            await installCraftApp(appId, {
                signal: ac.signal,
                onProgress: (job) => {
                    useCraftInstallPromptStore.getState().setJob(sessionId, {
                        phase: job.phase,
                        received_bytes: job.received_bytes,
                        total_bytes: job.total_bytes,
                    });
                },
            });
            prompt.dismiss(sessionId);
            useLayoutStore.getState().bumpHostedAppsEpoch();
            await open();
            return;
        } catch (err) {
            prompt.bindAbort(sessionId, null);
            if (isAbortError(err)) {
                // User cancelled; Gateway may still finish the job.
                return;
            }
            const session = useCraftInstallPromptStore.getState().sessions[sessionId];
            // Cancel removes the session; Background keeps it for retry.
            if (!session) return;
            prompt.setProgress(sessionId, {
                installing: false,
                error: installErrorMessage(err),
                job: null,
            });
        }
    }
}
