/**
 * ADR-127: opening a hosted webview (left-nav canvas or file preview) needs a
 * local `ui/` cache. Host install alone is `backend_only` — reuse the craft
 * install dialog + title-bar capsule (`craftInstallPromptStore`) for confirm,
 * progress, Background, and retry.
 */
import { installErrorMessage, listApps, type AppDto, type InstallJobPhase } from "./apps-api";
import {
    fetchGalleryIndex,
    pickPackage,
    type GalleryIndex,
} from "./appGallery";
import {
    deriveHostedUiState,
    getAppUiStatus,
    hasAppUiVersion,
    hostVersion,
    installAppUiFromPath,
    installAppUiFromUrl,
    type HostedUiState,
} from "./appUiCache";
import { loadCurrentPlatformToken, loadHostPlatformToken } from "./appPlatform";
import { useCraftInstallPromptStore } from "../stores/craftInstallPromptStore";
import { useLayoutStore } from "../stores/layoutStore";

export function appUiAllowsOpen(state: HostedUiState): boolean {
    return state === "ready" || state === "ui_stale";
}

export async function readAppUiState(app: AppDto): Promise<HostedUiState> {
    const local = await getAppUiStatus(app.id);
    return deriveHostedUiState(app, local);
}

/**
 * Resolve true when the local UI cache can feed AppFrame. If the host is up
 * but UI is missing, shows the shared install dialog (progress + capsule);
 * confirm runs gallery (or local `.app`) `ui_install`. Cancel → false.
 */
export async function ensureAppUiReady(app: AppDto): Promise<boolean> {
    const state = await readAppUiState(app);
    if (appUiAllowsOpen(state)) return true;
    if (state === "hidden" || state === "not_installed") return false;

    const appName = (app.nav_label || app.name || app.id).trim() || app.id;
    const galleryPackageAvailable = (await resolveGalleryPackage(app.id)) !== null;
    const prompt = useCraftInstallPromptStore.getState();
    const sessionId = prompt.show({
        appId: app.id,
        appName,
        fileName: "",
        purpose: "ui",
        galleryPackageAvailable,
    });

    for (;;) {
        const accepted = await prompt.waitDecision(sessionId);
        if (!accepted) return false;

        // Concurrent open may have finished ui_install already.
        if (appUiAllowsOpen(await readAppUiState(app))) {
            prompt.dismiss(sessionId);
            useLayoutStore.getState().bumpHostedAppsEpoch();
            return true;
        }

        const source =
            useCraftInstallPromptStore.getState().sessions[sessionId]?.uiSource ??
            "gallery";
        const ac = new AbortController();
        prompt.bindAbort(sessionId, () => ac.abort());
        prompt.setProgress(sessionId, { installing: true, error: null, job: null });
        try {
            await installAppUiForHostedApp(app, {
                source,
                signal: ac.signal,
                onProgress: (job) => {
                    useCraftInstallPromptStore.getState().setJob(sessionId, job);
                },
            });
            prompt.dismiss(sessionId);
            return true;
        } catch (err) {
            prompt.bindAbort(sessionId, null);
            if (isAbortError(err) || isCancelled(err)) {
                return false;
            }
            const session = useCraftInstallPromptStore.getState().sessions[sessionId];
            if (!session) return false;
            prompt.setProgress(sessionId, {
                installing: false,
                error: installErrorMessage(err),
                job: null,
            });
        }
    }
}

/** Left-nav / Apps home open — refuse until UI is cached. */
export async function openHostedAppGuarded(app: AppDto): Promise<void> {
    if (app.builtin || app.ui_mode !== "webview") {
        useLayoutStore.getState().requestOpenHostedApp(app.id);
        return;
    }
    const ok = await ensureAppUiReady(app);
    if (!ok) return;
    useLayoutStore.getState().requestOpenHostedApp(app.id);
}

export async function resolveAppById(appId: string): Promise<AppDto | null> {
    try {
        const apps = await listApps();
        return apps.find((a) => a.id === appId) ?? null;
    } catch {
        return null;
    }
}

/** Where an installed app's `ui/` comes from: a picked `.app`, or its package URL. */
export type AppUiSource =
    | { kind: "path"; path: string }
    | { kind: "url"; url: string; sha256: string };

/**
 * ADR-127: unpack `ui/` for an app the host has just installed, from a source
 * the caller already holds — the picked `.app` it uploaded, or the gallery
 * package it downloaded. No dialog, no second gallery round-trip.
 *
 * This is the shared step every install surface owes: whether the package came
 * from Gallery or from "Local .app", the half that makes Open app possible is
 * the same, and only this function decides that it is done (a cached version is
 * a no-op, and a successful unpack bumps the hosted-apps epoch so every surface
 * re-derives `ui_state`).
 */
export async function installAppUiFromSource(
    appId: string,
    version: string,
    source: AppUiSource,
): Promise<void> {
    // A throwing probe means "unknown" (browser-dev has no Tauri commands), not
    // "cached" — the install attempt that follows reports the real problem.
    let cached = false;
    try {
        cached = await hasAppUiVersion(appId, version);
    } catch {
        cached = false;
    }
    if (cached) return;
    if (source.kind === "path") {
        await installAppUiFromPath(appId, version, source.path);
    } else {
        await installAppUiFromUrl(appId, version, source.url, source.sha256);
    }
    useLayoutStore.getState().bumpHostedAppsEpoch();
}

export interface InstallAppUiOptions {
    /** Explicit source — do not silently fall through gallery → local. */
    source?: "gallery" | "local";
    onProgress?: (job: {
        phase: InstallJobPhase;
        received_bytes: number;
        total_bytes: number;
    }) => void;
    signal?: AbortSignal;
}

/** Install UI from gallery URL or a local `.app` — caller picks `source`. */
export async function installAppUiForHostedApp(
    app: AppDto,
    opts: InstallAppUiOptions = {},
): Promise<void> {
    throwIfAborted(opts.signal);
    const version = hostVersion(app);
    if (!version) {
        throw new Error("ui-install: missing installed_version");
    }
    const source = opts.source ?? "gallery";
    if (source === "local") {
        opts.onProgress?.({
            phase: "install",
            received_bytes: 0,
            total_bytes: 0,
        });
        const { open } = await import("@tauri-apps/plugin-dialog");
        const picked = await open({
            multiple: false,
            filters: [{ name: "App package", extensions: ["app"] }],
        });
        throwIfAborted(opts.signal);
        if (!picked || Array.isArray(picked)) {
            throw new Error("ui-install:cancelled");
        }
        await installAppUiFromPath(app.id, version, picked);
        useLayoutStore.getState().bumpHostedAppsEpoch();
        return;
    }

    const pkg = await resolveGalleryPackage(app.id);
    throwIfAborted(opts.signal);
    if (!pkg) {
        // Surface the same copy as Extensions — user can still pick local.
        throw new Error("No package URL available to install the interface.");
    }
    opts.onProgress?.({
        phase: "download",
        received_bytes: 0,
        total_bytes: 0,
    });
    // Pulse while Tauri downloads + extracts (no byte stream from the cmd).
    const pulse = window.setInterval(() => {
        opts.onProgress?.({
            phase: "download",
            received_bytes: 0,
            total_bytes: 0,
        });
    }, 800);
    try {
        await installAppUiFromUrl(app.id, version, pkg.url, pkg.sha256);
    } finally {
        window.clearInterval(pulse);
    }
    throwIfAborted(opts.signal);
    opts.onProgress?.({
        phase: "install",
        received_bytes: 0,
        total_bytes: 0,
    });
    useLayoutStore.getState().bumpHostedAppsEpoch();
}

async function resolveGalleryPackage(
    appId: string,
): Promise<{ url: string; sha256: string } | null> {
    let index: GalleryIndex;
    try {
        index = await fetchGalleryIndex();
    } catch {
        return null;
    }
    const entry = index.apps.find((a) => a.id === appId);
    if (!entry) return null;
    const token =
        (await loadHostPlatformToken()) ?? (await loadCurrentPlatformToken());
    const pkg = pickPackage(entry, token);
    return pkg ? { url: pkg.url, sha256: pkg.sha256 } : null;
}

function throwIfAborted(signal?: AbortSignal): void {
    if (signal?.aborted) {
        throw new DOMException("Install cancelled", "AbortError");
    }
}

function isAbortError(err: unknown): boolean {
    return err instanceof DOMException && err.name === "AbortError";
}

function isCancelled(err: unknown): boolean {
    const msg = err instanceof Error ? err.message : String(err);
    return msg.includes("cancelled") || msg.includes("canceled");
}
