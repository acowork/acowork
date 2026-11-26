import { invoke } from "@tauri-apps/api/core";

let platformTokenRequest: Promise<string | null> | null = null;

/** Load the local host token once; remote Gateways must not use this value. */
export function loadCurrentPlatformToken(): Promise<string | null> {
    if (!platformTokenRequest) {
        platformTokenRequest = invoke<string>("get_current_platform_token").catch(() => null);
    }
    return platformTokenRequest;
}

/** Missing platform metadata stays compatible for older Gallery entries. */
export function isPackageCompatible(
    platforms: readonly string[] | null | undefined,
    platformToken: string | null,
): boolean {
    if (!platformToken || !platforms?.length) return true;
    return platforms.includes(platformToken);
}

const PLATFORM_LABELS: Record<string, string> = {
    "windows-x86_64": "Windows (x64)",
    "macos-aarch64": "macOS (Apple Silicon)",
    "macos-x86_64": "macOS (Intel)",
    "linux-x86_64": "Linux (x64)",
    "linux-aarch64": "Linux (ARM64)",
};

export function formatPlatformTokens(platforms: readonly string[] | null | undefined): string {
    const known = (platforms ?? []).map((token) => PLATFORM_LABELS[token] ?? token);
    return known.length > 0 ? known.join(", ") : "—";
}
