import { invoke } from "@tauri-apps/api/core";
import { getGatewayUrl } from "./config";
import type { SystemStatusResponse } from "./types";

let platformTokenRequest: Promise<string | null> | null = null;

/** The platform of the machine this Desktop runs on. */
export function loadCurrentPlatformToken(): Promise<string | null> {
    if (!platformTokenRequest) {
        platformTokenRequest = invoke<string>("get_current_platform_token").catch(() => null);
    }
    return platformTokenRequest;
}

let hostToken: { url: string; value: string } | null = null;

/**
 * The platform of the machine the Gateway will install and run an app on.
 *
 * That is the only host the install gate cares about: `POST /api/apps/install*`
 * unpacks the package and spawns the binary inside the Gateway process, and the
 * client just streams the resulting webview — so on a remote connection the
 * Gateway's machine, not this one, decides whether a package runs. Reading it
 * from `GET /api/status` puts the catalog badge on the same source as the
 * `platform_unsupported` error the install would otherwise fail with 77 MB
 * later.
 *
 * `null` when the Gateway says nothing (older build, offline, non-2xx) — which
 * means "no verdict", never "incompatible". Only a real verdict is cached, and
 * per Gateway URL: a server that was merely not up yet must not leave the
 * catalog without a verdict for the rest of the session.
 */
export async function loadHostPlatformToken(): Promise<string | null> {
    const url = getGatewayUrl();
    if (hostToken && hostToken.url === url) return hostToken.value;
    const value = await readHostPlatformToken(url);
    if (value) hostToken = { url, value };
    return value;
}

async function readHostPlatformToken(url: string): Promise<string | null> {
    try {
        const res = await fetch(`${url}/api/status`);
        if (!res.ok) return null;
        const body = (await res.json()) as SystemStatusResponse;
        const token = (body.platform_token ?? "").trim();
        return token || null;
    } catch {
        return null;
    }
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
