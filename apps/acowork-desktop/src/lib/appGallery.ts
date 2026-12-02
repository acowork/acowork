/**
 * ACowork App Gallery catalog — browse/install metadata for hosted apps.
 *
 * Sister of Agent Hub (`agentHub.ts`), but Apps ≠ Agents (PRD F7). The gallery
 * repo (acowork/ACoworkAppGallery) publishes `dist/index.json` with README
 * text embedded; this module merges that catalog with local `GET /api/apps`.
 */

import type { AppDto } from "./apps-api";
import { readCatalog, writeCatalog } from "./catalogCache";
import pmAppIcon from "../assets/nav-icons/projects.png";
import docAppIcon from "../assets/nav-icons/docs.png";

/**
 * Artwork for the built-in apps.
 *
 * The gallery catalog only carries icons for published gallery entries. The
 * built-in PM/DOC apps are local-only, so they had no icon at all and fell
 * back to a one-letter tile ("项" / "文"). These are the SAME files the left
 * nav uses, so the two surfaces cannot drift apart.
 */
const BUILTIN_APP_ICONS: Record<string, string> = {
    pm: pmAppIcon,
    doc: docAppIcon,
};

/**
 * The four document apps the Apps home recommends — preview + edit for
 * docx / sheet / pptx / pdf, the most-used set. Order is display order.
 */
export const RECOMMENDED_APP_IDS = ["wordcraft", "gridcraft", "deckcraft", "pdfcraft"];

/** Recommended cards in catalog order, skipping ids the catalog does not have. */
export function recommendedCards(cards: GalleryCard[]): GalleryCard[] {
    const byId = new Map(cards.map((c) => [c.id, c]));
    return RECOMMENDED_APP_IDS.map((id) => byId.get(id)).filter(
        (c): c is GalleryCard => !!c,
    );
}

/** Cloudflare Pages site (see ACoworkAppGallery docs/deploy.md). */
export const DEFAULT_APP_GALLERY_INDEX_URL =
    "https://gallery.acowork.ai/data/index.json";

export interface GalleryPublisher {
    id: string;
    display_name: string;
    homepage?: string | null;
}

export interface GalleryPackage {
    url: string;
    sha256: string;
    size_bytes?: number | null;
    platforms?: string[];
}

export interface GalleryApp {
    id: string;
    name: string;
    summary: string;
    publisher: GalleryPublisher;
    license: string;
    repository: string;
    homepage?: string | null;
    upstream?: string | null;
    categories: string[];
    icon?: string | null;
    latest_version?: string | null;
    package: GalleryPackage | null;
    /**
     * Per-platform builds, keyed by the platform token they are for
     * (`macos-aarch64`, `windows-x86_64`, …).
     *
     * One publisher, one app, several binaries is the normal case, and a
     * single `package` cannot express it — a Windows build published next to a
     * macOS one would have to be dropped or made to look incompatible. The map
     * is additive: a catalog without it resolves through `package` exactly as
     * before. A key counts as a platform declaration, so an entry with no
     * `platforms` of its own is not read as an unrestricted build.
     */
    packages?: Record<string, GalleryPackage> | null;
    readme_md: string;
    source_path: string;
}

export interface GalleryIndex {
    schema_version: number;
    generated_at?: string;
    apps: GalleryApp[];
    /** Injected after fetch — origin used to resolve relative assets if needed. */
    base_url: string;
}

export type InstallBadge =
    | "installed"
    | "update"
    | "available"
    | "unsupported"
    | "catalog_only"
    | "builtin";

export type GalleryAttributionKind = "repository" | "homepage" | "upstream";

export interface GalleryAttributionLink {
    kind: GalleryAttributionKind;
    href: string;
}

/**
 * Distinct origin links for a catalog card. Homepage that repeats the
 * repository is omitted so a fork is not presented as the upstream product.
 */
export function galleryAttributionLinks(
    app: Pick<GalleryApp, "repository" | "homepage" | "upstream">,
): GalleryAttributionLink[] {
    const seen = new Set<string>();
    const links: GalleryAttributionLink[] = [];
    const push = (kind: GalleryAttributionKind, href?: string | null) => {
        const url = (href || "").trim();
        if (!url || seen.has(url)) return;
        seen.add(url);
        links.push({ kind, href: url });
    };
    push("repository", app.repository);
    push("homepage", app.homepage);
    push("upstream", app.upstream);
    return links;
}

export interface GalleryCard {
    /** Catalog id, or local-only app id. */
    id: string;
    name: string;
    summary: string;
    icon?: string | null;
    publisherLabel: string;
    versionLabel: string;
    badge: InstallBadge;
    gallery: GalleryApp | null;
    installed: AppDto | null;
    /**
     * The build to install on this host, resolved once at merge time from
     * `gallery`'s published builds and the Gateway's platform token. Every
     * install path reads this instead of `gallery.package`, so the badge, the
     * button and the POST can never disagree about which file was picked.
     * `null` = nothing publishable runs here (or the entry has no package).
     */
    package: GalleryPackage | null;
}

export function galleryIndexUrl(): string {
    try {
        const fromEnv =
            typeof import.meta !== "undefined" &&
            (import.meta as ImportMeta & { env?: Record<string, string> }).env
                ?.VITE_ACOWORK_APP_GALLERY_URL;
        if (fromEnv && fromEnv.trim()) return fromEnv.trim();
    } catch {
        // ignore
    }
    if (typeof window !== "undefined") {
        const override = window.localStorage?.getItem("acowork.appGalleryUrl");
        if (override && override.trim()) return override.trim();
    }
    return DEFAULT_APP_GALLERY_INDEX_URL;
}

export async function fetchGalleryIndex(url = galleryIndexUrl()): Promise<GalleryIndex> {
    const res = await fetch(url, { method: "GET" });
    if (!res.ok) {
        throw new Error(`gallery index HTTP ${res.status}`);
    }
    const ctype = (res.headers.get("content-type") || "").toLowerCase();
    // GitHub raw often serves text/plain; reject HTML SPA fallbacks.
    if (ctype.includes("text/html")) {
        throw new Error("gallery index returned HTML, not JSON");
    }
    const body = (await res.json()) as GalleryIndex;
    if (!body || !Array.isArray(body.apps)) {
        throw new Error("gallery index missing apps[]");
    }
    const base = url.replace(/\/[^/]*$/, "");
    const index: GalleryIndex = { ...body, base_url: base };
    // Persist the last good catalog so the next entry into a surface can
    // paint real artwork on the first frame (see catalogCache.ts). Keyed by
    // URL: a staging override must not seed the production gallery.
    writeCatalog(galleryCacheKey(url), index);
    return index;
}

/** Key for the gallery cache. One entry per index URL, not across origins. */
function galleryCacheKey(url: string): string {
    return `appGallery:${url}`;
}

/**
 * The last successfully fetched catalog for `url`, or `null`.
 *
 * Synchronous by design: surfaces call this inside a `useState` initializer
 * so the FIRST render already carries the real icons — that is the whole
 * point of the optimistic seed. A malformed entry is dropped, never trusted.
 */
export function readCachedGalleryIndex(url = galleryIndexUrl()): GalleryIndex | null {
    return readCatalog<GalleryIndex>(
        galleryCacheKey(url),
        (v) => !!v && typeof v === "object" && Array.isArray((v as GalleryIndex).apps),
    );
}

/**
 * The `app id → icon URL` map the nav rail and cards resolve against.
 *
 * One derivation for both the cached seed and the fresh fetch, so the two
 * paths cannot disagree about which entries carry usable artwork.
 */
export function galleryIconMap(index: GalleryIndex | null): Record<string, string> {
    const icons: Record<string, string> = {};
    if (!index) return icons;
    for (const app of index.apps) {
        if (app.icon) icons[app.id] = app.icon;
    }
    return icons;
}

/** Numeric dotted version, ignoring a leading `v` and any `-` / `+` suffix. */
function versionParts(v: string): number[] {
    const core = v.trim().replace(/^v/i, "").split(/[-+]/)[0] ?? "";
    return core.split(".").map((p) => {
        const n = Number.parseInt(p, 10);
        return Number.isFinite(n) ? n : 0;
    });
}

/** True only when the catalog version is strictly newer than the install. */
export function catalogVersionIsNewer(
    catalog: string | null | undefined,
    installed: string | null | undefined,
): boolean {
    if (!catalog?.trim() || !installed?.trim()) return false;
    const a = versionParts(catalog);
    const b = versionParts(installed);
    const n = Math.max(a.length, b.length);
    for (let i = 0; i < n; i++) {
        const av = a[i] ?? 0;
        const bv = b[i] ?? 0;
        if (av > bv) return true;
        if (av < bv) return false;
    }
    return false;
}

/** A build is installable only if the Gateway can fetch and verify it. */
function isDownloadable(pkg: GalleryPackage | null | undefined): pkg is GalleryPackage {
    return !!pkg?.url && !!pkg.sha256;
}

/**
 * Every build a catalog entry publishes, primary `package` first.
 *
 * Map keys are normalized into `platforms` so the rest of this module has one
 * shape to reason about instead of two ways of spelling "this file is for
 * macOS".
 */
export function galleryPackages(
    app: Pick<GalleryApp, "package" | "packages">,
): GalleryPackage[] {
    const builds: GalleryPackage[] = [];
    if (isDownloadable(app.package)) builds.push(app.package);
    for (const [token, pkg] of Object.entries(app.packages ?? {})) {
        if (!isDownloadable(pkg)) continue;
        builds.push(pkg.platforms?.length ? pkg : { ...pkg, platforms: [token] });
    }
    return builds;
}

/**
 * The build that would actually be installed on `platformToken`.
 *
 * Preference order is exact, then legacy, then nothing:
 * 1. a build declaring this platform;
 * 2. a build declaring no platform at all — the pre-multi-build catalog shape,
 *    which must stay installable rather than vanish from a host that can use it;
 * 3. `null`, i.e. this entry has nothing this machine can run.
 *
 * With no token there is no verdict to make, so the primary build is returned
 * and the Gateway's own `platform_unsupported` gate stays the authority — the
 * same way an unknown host has always been handled.
 */
export function pickPackage(
    app: Pick<GalleryApp, "package" | "packages">,
    platformToken: string | null = null,
): GalleryPackage | null {
    const builds = galleryPackages(app);
    if (builds.length === 0) return null;
    if (!platformToken) return builds[0];
    return (
        builds.find((b) => b.platforms?.includes(platformToken)) ??
        builds.find((b) => !b.platforms?.length) ??
        null
    );
}

/** Every platform token the entry declares, for the "not built for this host" hint. */
export function declaredPlatforms(app: Pick<GalleryApp, "package" | "packages">): string[] {
    const tokens = new Set<string>();
    for (const build of galleryPackages(app)) {
        for (const token of build.platforms ?? []) tokens.add(token);
    }
    return [...tokens];
}

export function mergeGalleryCards(
    gallery: GalleryApp[],
    installed: AppDto[],
    platformToken: string | null = null,
): GalleryCard[] {
    const byId = new Map(installed.map((a) => [a.id, a]));
    const cards: GalleryCard[] = [];
    const seen = new Set<string>();

    for (const g of gallery) {
        seen.add(g.id);
        const local = byId.get(g.id) ?? null;
        const builds = galleryPackages(g);
        const picked = pickPackage(g, platformToken);
        const hasPackage = builds.length > 0;
        const canInstall = !hasPackage || !!picked;
        let badge: InstallBadge = "catalog_only";
        if (local?.builtin) badge = "builtin";
        else if (local?.installed_version || (local && !local.builtin)) {
            const updateAvailable = catalogVersionIsNewer(
                g.latest_version,
                local.installed_version || local.version,
            );
            badge = updateAvailable ? (canInstall ? "update" : "unsupported") : "installed";
        } else if (hasPackage) {
            badge = canInstall ? "available" : "unsupported";
        }
        cards.push({
            id: g.id,
            name: g.name,
            summary: g.summary,
            icon: BUILTIN_APP_ICONS[g.id] ?? g.icon,
            publisherLabel: g.publisher.display_name,
            versionLabel: local?.installed_version || g.latest_version || picked?.url || "—",
            badge,
            gallery: g,
            installed: local,
            package: picked,
        });
    }

    // Local-only (builtins, sideloaded) that are not in the gallery yet.
    for (const app of installed) {
        if (seen.has(app.id)) continue;
        cards.push({
            id: app.id,
            name: app.name,
            summary: app.description || app.id,
            icon: BUILTIN_APP_ICONS[app.id] ?? null,
            publisherLabel: app.builtin ? "ACowork" : app.origin || "local",
            versionLabel: app.installed_version || app.version,
            badge: app.builtin ? "builtin" : "installed",
            gallery: null,
            installed: app,
            package: null,
        });
    }

    return cards;
}

/**
 * The Apps home's "Installed" shelf: every card that has a local install.
 *
 * A projection of the same merged card list the left column and the
 * recommended shelf read, not a second source of truth — an app that is
 * installed and recommended is genuinely on both shelves.
 *
 * Order: built-ins first, then display name. Built-ins ship with the runtime,
 * so a fresh machine has exactly those; burying them under a sideloaded app
 * alphabetically would hide the two surfaces the user already lives in. The
 * rest sort by name instead of catalog order, because the catalog's order is
 * the publisher's and would reshuffle the user's own shelf between polls.
 */
export function installedCards(cards: GalleryCard[]): GalleryCard[] {
    return cards
        .filter((c) => !!c.installed)
        .sort((a, b) => {
            const aBuiltin = a.installed!.builtin ? 0 : 1;
            const bBuiltin = b.installed!.builtin ? 0 : 1;
            if (aBuiltin !== bBuiltin) return aBuiltin - bBuiltin;
            return a.name.localeCompare(b.name);
        });
}

export function filterGalleryCards(cards: GalleryCard[], query: string): GalleryCard[] {
    const q = query.trim().toLowerCase();
    if (!q) return cards;
    return cards.filter((c) =>
        `${c.name} ${c.id} ${c.summary} ${c.publisherLabel}`.toLowerCase().includes(q),
    );
}
