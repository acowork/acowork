/**
 * App-card chrome — the badge tone, the status dot and their labels.
 *
 * Three surfaces draw the same card: the left list, the detail pane and the
 * two Apps-home capsules. Tone and wording therefore live here and nowhere
 * else — copying them per surface is how the list and the home drifted apart
 * on the surface ladder (see `components/common/capsule.ts` for that story),
 * and a status that says "运行中" in one place and "启动中" in another is the
 * same failure in words.
 *
 * Pure mappers only: no JSX, no hooks. The label mapper takes `t`, so this
 * module stays testable without an i18n provider and the caller keeps owning
 * the translation hook.
 */
import type { AppDto } from "../../lib/apps-api";
import type { InstallBadge } from "../../lib/appGallery";

/** The `t` a component hands down; matches `useTranslation().t`'s shape. */
export type Translate = (key: string, options?: Record<string, unknown>) => string;

/** Chip tone for a catalog badge. */
export function badgeClass(badge: InstallBadge): string {
    switch (badge) {
        case "installed":
        case "builtin":
            return "bg-ok-solid/15 text-ok-text";
        case "update":
            return "bg-warning-solid/15 text-warning-text";
        case "available":
            return "bg-accent-strong/15 text-accent-text";
        case "unsupported":
            return "bg-warning-solid/15 text-warning-text";
        default:
            return "bg-nav-surface text-text-tertiary border border-border-divider";
    }
}

/** Chip text for a catalog badge. */
export function installBadgeLabel(badge: InstallBadge, t: Translate): string {
    switch (badge) {
        case "installed":
            return t("extensions.badgeInstalled");
        case "update":
            return t("extensions.badgeUpdate");
        case "available":
            return t("extensions.badgeAvailable");
        case "unsupported":
            return t("extensions.badgeUnsupported");
        case "builtin":
            return t("extensions.badgeBuiltin");
        default:
            return t("extensions.badgeCatalogOnly");
    }
}

/**
 * The status dot. Colour is the whole signal here, so every caller must also
 * render `statusLabelKey(app)` — as an accessible name where the dot stands
 * alone, as visible text where the row has room for words.
 */
export function statusDot(app: AppDto | null): string {
    if (!app) return "bg-text-tertiary";
    if (app.status === "ready") return "bg-ok-solid";
    if (app.status === "disabled") return "bg-text-tertiary";
    return "bg-warning-solid";
}

/** `app_status` in the Gateway is exactly these three plus "not installed". */
export function statusLabelKey(app: AppDto | null): string {
    if (!app) return "extensions.statusNotInstalled";
    if (app.status === "ready") return "extensions.statusReady";
    if (app.status === "disabled") return "extensions.statusDisabled";
    return "extensions.statusStarting";
}