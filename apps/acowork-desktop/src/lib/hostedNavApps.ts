/**
 * Which installed apps earn a left-nav slot (ADR-116).
 *
 * Built-in PM/DOC keep their dedicated `projects` / `docs` views; only
 * non-builtin webview apps (e.g. FigCraft (ACowork)) can become dynamic nav
 * icons — and only once the user docks them from the app detail page
 * (`dockedAppIds`, persisted per device). Installing an app no longer takes a
 * slot on its own: the rail is user-owned.
 *
 * `sessionAppIds` are keep-alive / focused sessions (may be a single open id).
 * They keep a rail slot even when not docked, so opening an app from the
 * gallery — or leaving it alive in the background — never strands the user
 * without a way back until they quit.
 *
 * Order is install time (oldest first) so a freshly docked app is appended
 * at the bottom of the list and never reshuffles the existing icons. Apps
 * without an install stamp (legacy ledgers) fall back to the manifest
 * `nav_order`, then id, to stay deterministic.
 */
import type { AppDto } from "./apps-api";

function installStamp(app: AppDto): number {
    const raw = (app.installed_at ?? "").trim();
    const secs = Number(raw);
    return Number.isFinite(secs) && secs > 0 ? secs : 0;
}

export function hostedNavApps(
    apps: AppDto[],
    dockedAppIds: readonly string[],
    /** Focused id, or all keep-alive session ids. */
    sessionAppIds: string | readonly string[] | null = null,
    /** ADR-127: local `hidden` ids — never the host `enabled` flag. */
    hiddenAppIds: ReadonlySet<string> | readonly string[] = [],
): AppDto[] {
    const hidden = hiddenAppIds instanceof Set ? hiddenAppIds : new Set(hiddenAppIds);
    const sessions = new Set(
        sessionAppIds == null
            ? []
            : typeof sessionAppIds === "string"
              ? [sessionAppIds]
              : sessionAppIds,
    );
    return apps
        .filter(
            (a) =>
                !hidden.has(a.id) &&
                !a.builtin &&
                a.ui_mode === "webview" &&
                (sessions.has(a.id) || dockedAppIds.includes(a.id)),
        )
        .slice()
        .sort((a, b) => {
            const sa = installStamp(a);
            const sb = installStamp(b);
            if (sa !== sb) {
                // Undated apps (0) sort last; two dated apps by install time.
                if (sa === 0 || sb === 0) return sa === 0 ? 1 : -1;
                return sa - sb;
            }
            return a.nav_order - b.nav_order || a.id.localeCompare(b.id);
        });
}

/**
 * Resolve a nav glyph.
 *
 * Manifest `icon` / `nav_icon` win when they are absolute URLs. Otherwise the
 * gallery catalog icon (keyed by app id) is the published artwork — local
 * installs often store only a short name such as `"figcraft"`.
 */
export function hostedAppIconSrc(
    app: AppDto,
    galleryIcons?: Readonly<Record<string, string | null | undefined>>,
): string | null {
    for (const raw of [app.nav_icon, app.icon]) {
        const icon = (raw || "").trim();
        if (/^https?:\/\//i.test(icon)) return icon;
    }
    const fromGallery = (galleryIcons?.[app.id] || "").trim();
    if (/^https?:\/\//i.test(fromGallery)) return fromGallery;
    return null;
}

export function hostedAppLetter(app: AppDto): string {
    const label = (app.nav_label || app.name || app.id).trim();
    return (label.charAt(0) || "?").toUpperCase();
}
