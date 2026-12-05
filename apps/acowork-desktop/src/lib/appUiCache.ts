/**
 * Client-side hosted-app UI cache (ADR-127).
 *
 * Host `install` / `uninstall` stay on the Gateway. This module owns the
 * Desktop half: download the same complete `.app`, keep only `ui/`, key by
 * `installed_version`, expose local `hidden`, and feed AppFrame a local origin.
 */
import { invoke } from "@tauri-apps/api/core";
import type { AppDto } from "./apps-api";
import { getGatewayUrl } from "./config";

export type HostedUiState = "not_installed" | "backend_only" | "ready" | "ui_stale" | "hidden";

export interface AppUiStatus {
    appId: string;
    versions: string[];
    hidden: boolean;
    bytes: number;
}

export interface AppUiCacheReport {
    bytes: number;
    apps: AppUiStatus[];
}

export function hostVersion(app: Pick<AppDto, "installed_version" | "version">): string {
    return (app.installed_version ?? app.version ?? "").trim();
}

/** Gateway base the local-origin bridge uses for `/fonts/*` (no `/ui/` in path). */
export function appFontsBase(appId: string): string {
    return `${getGatewayUrl()}/api/apps/${encodeURIComponent(appId)}`;
}

/** ADR-127 §3.2 derived state — never reported back to the Gateway. */
export function deriveHostedUiState(
    app: AppDto | null | undefined,
    local: Pick<AppUiStatus, "versions" | "hidden"> | null | undefined,
): HostedUiState {
    if (!app) return "not_installed";
    if (local?.hidden) return "hidden";
    const version = hostVersion(app);
    if (!version) return "not_installed";
    const versions = local?.versions ?? [];
    if (versions.includes(version)) return "ready";
    if (versions.length > 0) return "ui_stale";
    return "backend_only";
}

export async function getAppUiStatus(appId: string): Promise<AppUiStatus> {
    return invoke<AppUiStatus>("app_ui_status", { appId });
}

export async function hasAppUiVersion(appId: string, version: string): Promise<boolean> {
    return invoke<boolean>("app_ui_has_version", { appId, version });
}

/** Newest bridged local version, if any (for `ui_stale` keep-old). */
export async function getAppUiLatestVersion(appId: string): Promise<string | null> {
    return invoke<string | null>("app_ui_latest_version", { appId });
}

export async function getAppUiEntryUrl(appId: string, version: string): Promise<string | null> {
    // Loopback static server (not convertFileSrc): asset protocol loses the
    // directory base for relative `./foo.wasm` imports and 404s the Craft bundle.
    return invoke<string | null>("app_ui_entry_url", { appId, version });
}

export async function installAppUiFromUrl(
    appId: string,
    version: string,
    url: string,
    sha256: string,
    fontsBase: string = appFontsBase(appId),
): Promise<string> {
    return invoke<string>("app_ui_install_from_url", {
        appId,
        version,
        url,
        sha256,
        fontsBase,
    });
}

export async function installAppUiFromPath(
    appId: string,
    version: string,
    path: string,
    fontsBase: string = appFontsBase(appId),
    sha256?: string,
): Promise<string> {
    return invoke<string>("app_ui_install_from_path", {
        appId,
        version,
        path,
        fontsBase,
        sha256: sha256 ?? null,
    });
}

/** Native file picker → `ui_install` via filesystem path (no plugin-fs write). */
export async function pickAndInstallAppUi(
    appId: string,
    version: string,
    fontsBase: string = appFontsBase(appId),
): Promise<string | null> {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const selected = await open({
        multiple: false,
        filters: [{ name: "App package", extensions: ["app"] }],
    });
    if (!selected || Array.isArray(selected)) return null;
    return installAppUiFromPath(appId, version, selected, fontsBase);
}

/** Read a dialog-picked `.app` into an `ArrayBuffer` for Gateway host upload. */
export async function readLocalAppPackage(path: string): Promise<ArrayBuffer> {
    return invoke<ArrayBuffer>("app_ui_read_package", { path });
}

export async function uninstallAppUi(appId: string, version?: string): Promise<void> {
    await invoke("app_ui_uninstall", { appId, version: version ?? null });
}

export async function setAppUiHidden(appId: string, hidden: boolean): Promise<void> {
    await invoke("app_ui_set_hidden", { appId, hidden });
}

export async function listHiddenAppIds(): Promise<string[]> {
    return invoke<string[]>("app_ui_list_hidden");
}

export async function fetchAppUiCacheReport(): Promise<AppUiCacheReport> {
    return invoke<AppUiCacheReport>("app_ui_cache_report");
}

/** Host-package `assets/icon.*` as a data URL (null when missing). */
export async function fetchHostedAppIconDataUrl(appId: string): Promise<string | null> {
    return invoke<string | null>("app_host_icon_data_url", { appId });
}

export async function clearAllAppUiCache(): Promise<number> {
    return invoke<number>("app_ui_clear_all");
}
