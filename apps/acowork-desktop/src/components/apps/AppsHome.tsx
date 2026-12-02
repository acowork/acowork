/**
 * Apps home — the two capsule shelves.
 *
 * "Nothing selected" in the Apps workbench means "what can I get, and what do
 * I already have". The pane used to answer only the first half: a recommended
 * grid floating on the page plane, with every installed app reachable only by
 * scrolling the left column — a full-catalog browser, not an answer to "what
 * do I have". The home now splits top-to-bottom:
 *
 *   推荐 (recommended) — the curated four document apps + one batch install;
 *   已安装 (installed) — every locally present app, its status and its verb.
 *
 * Both are one capsule each (`components/common/capsule.ts`): panel shell,
 * head band, content rows. Same family as the pm list and the chat panes, so
 * the pane reads as part of the app rather than a page with boxes drawn on it.
 *
 * Layering: this module is presentation only. The card model arrives already
 * merged and projected (`installedCards` / `recommendedCards` in
 * `lib/appGallery.ts`), and every action is a callback — the view keeps
 * owning selection, installs and polling.
 */
import type { ReactNode } from "react";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN, SURFACE_CONTENT_CN, SURFACE_HEAD_CN, SURFACE_PANEL_CN } from "../common/capsule";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { RemoteArtwork } from "../common/RemoteArtwork";
import { useTranslation } from "../../i18n/useTranslation";
import type { AppDto, InstallJobDto } from "../../lib/apps-api";
import type { GalleryCard } from "../../lib/appGallery";
import { badgeClass, installBadgeLabel, statusDot, statusLabelKey } from "./appBadge";
import { InstallProgress } from "./InstallProgress";

/**
 * The shelf grid: two tiles per row on wide panes, one when the pane is
 * narrow. Both shelves read it, because "推荐 above, 已安装 below" must not
 * also mean "推荐 in two columns, 已安装 in one" — a single-column installed
 * list spends half the pane on whitespace and shows a third of the apps the
 * pane could hold.
 */
const SHELF_GRID_CN = "grid grid-cols-1 gap-2 xl:grid-cols-2";

/** Open / select / install — the three verbs the home offers. */
export interface AppsHomeActions {
    /** Show a card's detail page (same target the left list selects). */
    onSelect: (cardId: string) => void;
    /** Launch an installed app; built-ins route to their own nav view. */
    onOpen: (app: AppDto) => void;
    /** Install every recommended app that is missing and downloadable. */
    onInstallMissing: () => void;
}

export interface AppsHomeProps {
    /** The curated shelf, in catalog order. */
    recommended: GalleryCard[];
    /** Every locally installed card (`installedCards`), built-ins first. */
    installed: GalleryCard[];
    /** In-flight install jobs keyed by card id, so a tile shows its download. */
    jobsByCard: Map<string, InstallJobDto>;
    /** Missing AND downloadable recommended apps — what the batch would start. */
    missingCount: number;
    /** All recommended ids are installed: the batch button turns into copy. */
    allRecommendedInstalled: boolean;
    /** The catalog is shorter than the curated list (offline, retired id). */
    catalogIncomplete: boolean;
    /** Any install is running — every action is disabled. */
    busy: boolean;
    /** The batch itself is running, so the button reads "installing". */
    batchActive: boolean;
    /** Last action error, shown where the batch button lives. */
    error: string | null;
    actions: AppsHomeActions;
}

/**
 * One shelf: the shared capsule shell plus a head band, a content-sized body
 * and an optional footer. Local to this module — the two shelves here are the
 * only consumers, and a third would need a say in the shape rather than a
 * copy of it.
 *
 * The body deliberately does NOT scroll and does NOT stretch: a capsule that
 * fills the pane keeps its border and fill down to the bottom of an empty
 * area, which reads as "there is more here, keep scrolling" when there is
 * nothing below the last app. Scrolling belongs to the home as a whole (see
 * the viewport in `AppsHome`), so each capsule is exactly as tall as its
 * content.
 */
function CapsuleShelf({
    label,
    title,
    subtitle,
    footer,
    children,
}: {
    label: string;
    title: string;
    subtitle: string;
    footer?: ReactNode;
    children: ReactNode;
}) {
    return (
        <section
            aria-label={label}
            className={cn(CAPSULE_PANE_CN, SURFACE_PANEL_CN, "min-w-0")}
        >
            <header
                className={cn(
                    "shrink-0 border-b border-border-divider px-4 py-3",
                    SURFACE_HEAD_CN,
                )}
            >
                <h2 className="text-base font-medium text-text-primary">{title}</h2>
                <p className="mt-0.5 text-xs text-text-tertiary">{subtitle}</p>
            </header>
            <div className="px-3 py-3">{children}</div>
            {footer && (
                <div
                    className={cn(
                        "shrink-0 border-t border-border-divider px-4 py-2.5",
                        SURFACE_HEAD_CN,
                    )}
                >
                    {footer}
                </div>
            )}
        </section>
    );
}

/** The app's icon tile, with the catalog's own artwork or its initial. */
function AppIcon({ card, size }: { card: GalleryCard; size: "sm" | "lg" }) {
    const box = size === "lg" ? "h-10 w-10" : "h-8 w-8";
    const glyph = size === "lg" ? "text-sm" : "text-xs";
    return (
        <div
            className={cn(
                "flex shrink-0 items-center justify-center overflow-hidden rounded-md border border-border-divider bg-nav-surface",
                box,
            )}
        >
            {card.icon ? (
                <RemoteArtwork
                    src={card.icon}
                    className="h-full w-full object-cover"
                    fallback={
                        <span className={cn("font-medium text-text-tertiary", glyph)}>
                            {card.name.slice(0, 1).toUpperCase()}
                        </span>
                    }
                />
            ) : (
                <span className={cn("font-medium text-text-tertiary", glyph)}>
                    {card.name.slice(0, 1).toUpperCase()}
                </span>
            )}
        </div>
    );
}

export function AppsHome({
    recommended,
    installed,
    jobsByCard,
    missingCount,
    allRecommendedInstalled,
    catalogIncomplete,
    busy,
    batchActive,
    error,
    actions,
}: AppsHomeProps) {
    const { t } = useTranslation();

    const recommendedFooter = (
        <>
            {missingCount > 0 ? (
                <button
                    type="button"
                    disabled={busy || batchActive}
                    onClick={() => actions.onInstallMissing()}
                    className="rounded-md btn-accent px-3 py-1.5 text-xs text-white disabled:opacity-50"
                >
                    {batchActive
                        ? t("extensions.installing")
                        : t("extensions.recommendedInstallAll", { count: missingCount })}
                </button>
            ) : allRecommendedInstalled ? (
                <div className="text-xs text-text-tertiary">
                    {t("extensions.recommendedAllInstalled")}
                </div>
            ) : catalogIncomplete ? (
                /* Part of the catalog is missing (offline, or an id was
                   retired): say so instead of leaving the shelf with no action
                   and no reason. */
                <div className="text-xs text-text-tertiary">
                    {t("extensions.galleryUnavailable")}
                </div>
            ) : null}
            {/* The detail pane's error line only renders once a card is
                selected; a batch started from here has no selection, so it
                needs its own. */}
            {error && <div className="mt-2 text-xs text-danger-text">{error}</div>}
        </>
    );

    return (
        /* One scroll surface for the whole home: the two capsules plus their
           gaps, so a short list leaves no bordered empty box and a long one
           scrolls the page rather than fighting a nested scroller. */
        <div className="flex h-full min-h-0 flex-col">
            <OverlayScrollbar fill="flex" className="p-3">
                <div className="space-y-3">
                    <CapsuleShelf
                        label={t("extensions.recommendedTitle")}
                        title={t("extensions.recommendedTitle")}
                        subtitle={t("extensions.recommendedSubtitle")}
                        footer={recommendedFooter}
                    >
                        <div className={SHELF_GRID_CN}>
                            {recommended.map((card) => {
                                const job = jobsByCard.get(card.id);
                                const installedApp = card.installed;
                                const downloadable = !!card.package;
                                return (
                                    <div
                                        key={card.id}
                                        className={cn(
                                            "rounded-lg border border-border-divider p-3",
                                            SURFACE_CONTENT_CN,
                                        )}
                                    >
                                        <div className="flex gap-3">
                                            <AppIcon card={card} size="lg" />
                                            <div className="min-w-0 flex-1">
                                                <div className="flex items-center gap-2">
                                                    <span className="truncate text-xs font-medium text-text-primary">
                                                        {card.name}
                                                    </span>
                                                    <span
                                                        role="img"
                                                        title={t(statusLabelKey(installedApp))}
                                                        aria-label={t(statusLabelKey(installedApp))}
                                                        className={cn(
                                                            "h-1.5 w-1.5 shrink-0 rounded-full",
                                                            statusDot(installedApp),
                                                        )}
                                                    />
                                                </div>
                                                <div className="mt-0.5 line-clamp-2 text-11 text-text-tertiary">
                                                    {card.summary}
                                                </div>
                                            </div>
                                        </div>

                                        <div className="mt-2 flex items-center gap-2">
                                            {job ? (
                                                <InstallProgress job={job} />
                                            ) : installedApp ? (
                                                <>
                                                    <span
                                                        className={cn(
                                                            "rounded px-1.5 py-0.5 text-10",
                                                            badgeClass(card.badge),
                                                        )}
                                                    >
                                                        {installBadgeLabel(card.badge, t)}
                                                    </span>
                                                    <button
                                                        type="button"
                                                        disabled={
                                                            !installedApp.enabled ||
                                                            installedApp.status !== "ready"
                                                        }
                                                        onClick={() => actions.onOpen(installedApp)}
                                                        className="rounded-md btn-accent px-2.5 py-1 text-11 text-white disabled:opacity-50"
                                                    >
                                                        {t("extensions.open")}
                                                    </button>
                                                </>
                                            ) : (
                                                <span
                                                    className={cn(
                                                        "rounded px-1.5 py-0.5 text-10",
                                                        badgeClass(
                                                            downloadable ? "available" : "catalog_only",
                                                        ),
                                                    )}
                                                >
                                                    {downloadable
                                                        ? t("extensions.statusNotInstalled")
                                                        : t("extensions.recommendedNoPackage")}
                                                </span>
                                            )}
                                        </div>
                                    </div>
                                );
                            })}
                        </div>
                    </CapsuleShelf>

                    <CapsuleShelf
                        label={t("extensions.installedTitle")}
                        title={t("extensions.installedTitle")}
                        subtitle={t("extensions.installedSubtitle")}
                    >
                        {installed.length === 0 ? (
                            <div className="px-1 py-6 text-center text-xs text-text-tertiary">
                                {t("extensions.installedEmpty")}
                            </div>
                        ) : (
                            <ul className={SHELF_GRID_CN}>
                                {installed.map((card) => {
                                    const app = card.installed!;
                                    return (
                                        <li
                                            key={card.id}
                                            className={cn(
                                                "flex items-center gap-2 rounded-lg border border-border-divider p-2",
                                                SURFACE_CONTENT_CN,
                                            )}
                                        >
                                            {/* The row body selects (the detail page
                                                carries versions, permissions and
                                                uninstall); the verb on the right acts.
                                                Two buttons, never nested. */}
                                            <button
                                                type="button"
                                                onClick={() => actions.onSelect(card.id)}
                                                className="flex min-w-0 flex-1 items-center gap-3 rounded-md px-1 py-1 text-left transition-colors duration-150 hover:bg-page-bg/60"
                                            >
                                                <AppIcon card={card} size="sm" />
                                                <span className="min-w-0 flex-1">
                                                    <span className="flex items-center gap-2">
                                                        <span className="truncate text-xs font-medium text-text-primary">
                                                            {card.name}
                                                        </span>
                                                        <span
                                                            aria-hidden="true"
                                                            className={cn(
                                                                "h-1.5 w-1.5 shrink-0 rounded-full",
                                                                statusDot(app),
                                                            )}
                                                        />
                                                        <span className="shrink-0 text-10 text-text-tertiary">
                                                            {t(statusLabelKey(app))}
                                                        </span>
                                                    </span>
                                                    <span className="mt-0.5 block truncate text-11 text-text-tertiary">
                                                        {card.publisherLabel}
                                                        {card.versionLabel && card.versionLabel !== "—"
                                                            ? ` · ${card.versionLabel}`
                                                            : ""}
                                                    </span>
                                                </span>
                                            </button>
                                            <button
                                                type="button"
                                                disabled={!app.enabled || app.status !== "ready"}
                                                onClick={() => actions.onOpen(app)}
                                                className="shrink-0 rounded-md btn-accent px-2.5 py-1 text-11 text-white disabled:opacity-50"
                                            >
                                                {t("extensions.open")}
                                            </button>
                                        </li>
                                    );
                                })}
                            </ul>
                        )}
                    </CapsuleShelf>
                </div>
            </OverlayScrollbar>
        </div>
    );
}
