/**
 * Apps home — Recommended, Installed, then an inline Gallery (2 rows,
 * search + paging). Local `.app` install sits on the Gallery header.
 */
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { ChevronLeft, ChevronRight, FolderOpen, Search } from "lucide-react";
import { cn } from "../../lib/utils";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { RemoteArtwork } from "../common/RemoteArtwork";
import { StyledInput } from "../common/StyledInput";
import { useTranslation } from "../../i18n/useTranslation";
import type { AppDto, InstallJobDto } from "../../lib/apps-api";
import { filterGalleryCards, type GalleryCard } from "../../lib/appGallery";
import { cardSurface, interactiveHover } from "../../lib/ui-styles";
import { badgeClass, installBadgeLabel, statusDot, statusLabelKey } from "./appBadge";
import { InstallProgress } from "./InstallProgress";

/** Card grid — room for 2-line summaries; Gallery pages 2 rows. */
const SHELF_GRID_CN =
  "grid grid-cols-2 gap-2.5 sm:grid-cols-3 md:grid-cols-4 xl:grid-cols-5";

/** Gallery page size: 2 rows × 5 cols at xl (matches SHELF_GRID). */
export const GALLERY_PAGE_COLS = 5;
export const GALLERY_PAGE_ROWS = 2;
export const GALLERY_PAGE_SIZE = GALLERY_PAGE_COLS * GALLERY_PAGE_ROWS;

/**
 * The shelf is a GROUP, not a surface.
 *
 * It used to wrap its tiles in `cardSurface` — but the tiles are `cardSurface`
 * too, so a white card sat inside a white capsule and neither had an edge.
 * The title above and the footer below already say "these belong together";
 * the other homes (Projects / Workflows / Docs) group exactly that way, so the
 * shelf now carries no fill and no lift, and only the payload floats.
 */
const SHELF_BODY_CN = "px-0.5";

/** Open / select / install / local — verbs the home offers. */
export interface AppsHomeActions {
  onSelect: (cardId: string) => void;
  onOpen: (app: AppDto) => void;
  onInstallMissing: () => void;
  /** Pick a local `.app` package and start install. */
  onInstallLocal: () => void;
}

export interface AppsHomeProps {
  recommended: GalleryCard[];
  installed: GalleryCard[];
  /** Full catalog (gallery merged with installs) for the bottom Gallery shelf. */
  catalog: GalleryCard[];
  jobsByCard: Map<string, InstallJobDto>;
  missingCount: number;
  allRecommendedInstalled: boolean;
  catalogIncomplete: boolean;
  busy: boolean;
  batchActive: boolean;
  error: string | null;
  actions: AppsHomeActions;
}

function CapsuleShelf({
  label,
  title,
  subtitle,
  headerRight,
  footer,
  children,
}: {
  label: string;
  title: string;
  subtitle?: string;
  headerRight?: ReactNode;
  footer?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section aria-label={label} className="flex min-h-0 min-w-0 flex-col">
      {/* SettingsSection title grammar — title outside the soft body. */}
      <header className="mb-2 flex items-center gap-2 px-0.5">
        <div className="min-w-0 flex-1">
          <h2 className="text-[length:var(--ui-text-size)] font-semibold text-text-tertiary">
            {title}
          </h2>
          {subtitle ? <p className="mt-0.5 text-xs text-text-tertiary/80">{subtitle}</p> : null}
        </div>
        {headerRight ? <div className="flex shrink-0 items-center gap-2">{headerRight}</div> : null}
      </header>
      <div className={SHELF_BODY_CN}>{children}</div>
      {footer ? (
        <div className="mt-2 px-0.5">{footer}</div>
      ) : null}
    </section>
  );
}

function AppIcon({ card }: { card: GalleryCard }) {
  return (
    <div className="flex h-9 w-9 shrink-0 items-center justify-center overflow-hidden rounded-[10px] bg-black/[0.06] dark:bg-white/10">
      {card.icon ? (
        <RemoteArtwork
          src={card.icon}
          className="h-full w-full object-cover"
          fallback={
            <span className="text-xs font-medium text-text-tertiary">
              {card.name.slice(0, 1).toUpperCase()}
            </span>
          }
        />
      ) : (
        <span className="text-xs font-medium text-text-tertiary">
          {card.name.slice(0, 1).toUpperCase()}
        </span>
      )}
    </div>
  );
}

const TILE_CN = cn(
  cardSurface,
  "flex min-h-[108px] flex-col gap-2 p-3 transition-colors " + interactiveHover,
);

function CompactAppTile({
  card,
  job,
  busy,
  onSelect,
  onOpen,
}: {
  card: GalleryCard;
  job?: InstallJobDto;
  busy: boolean;
  onSelect: () => void;
  onOpen?: (app: AppDto) => void;
}) {
  const { t } = useTranslation();
  const installedApp = card.installed;
  const downloadable = !!card.package;
  const meta =
    card.summary ||
    (card.publisherLabel
      ? `${card.publisherLabel}${
          card.versionLabel && card.versionLabel !== "—" ? ` · ${card.versionLabel}` : ""
        }`
      : "");

  return (
    <div className={TILE_CN}>
      <button
        type="button"
        onClick={onSelect}
        className="flex w-full items-start gap-2 text-left"
      >
        <AppIcon card={card} />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5">
            <span className="truncate text-xs font-medium text-text-primary">{card.name}</span>
            <span
              role="img"
              title={t(statusLabelKey(installedApp))}
              aria-label={t(statusLabelKey(installedApp))}
              className={cn("h-1.5 w-1.5 shrink-0 rounded-full", statusDot(installedApp))}
            />
          </div>
          <div className="mt-0.5 line-clamp-2 min-h-[2.5em] text-11 leading-snug text-text-tertiary">
            {meta || "\u00a0"}
          </div>
        </div>
      </button>

      <div className="flex items-center gap-1.5">
        {job ? (
          <InstallProgress job={job} />
        ) : installedApp ? (
          <>
            <span className={cn("rounded-full px-2 py-0.5 text-10", badgeClass(card.badge))}>
              {installBadgeLabel(card.badge, t)}
            </span>
            {onOpen && (
              <button
                type="button"
                disabled={busy || installedApp.status !== "ready"}
                onClick={() => onOpen(installedApp)}
                className="ml-auto rounded-full btn-accent px-2.5 py-1 text-11 text-white disabled:opacity-50"
              >
                {t("extensions.open")}
              </button>
            )}
          </>
        ) : (
          <span
            className={cn(
              "rounded-full px-2 py-0.5 text-10",
              badgeClass(downloadable ? "available" : "catalog_only"),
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
}

/** Pure page slice — exported for tests. */
export function galleryPageSlice(
  cards: readonly GalleryCard[],
  page: number,
  pageSize: number = GALLERY_PAGE_SIZE,
): { pageCards: GalleryCard[]; pageCount: number; pageIndex: number } {
  const pageCount = Math.max(1, Math.ceil(cards.length / pageSize) || 1);
  const pageIndex = Math.min(Math.max(0, page), pageCount - 1);
  const start = pageIndex * pageSize;
  return {
    pageCards: cards.slice(start, start + pageSize),
    pageCount,
    pageIndex,
  };
}

function GalleryShelf({
  catalog,
  jobsByCard,
  busy,
  onSelect,
  onOpen,
  onInstallLocal,
}: {
  catalog: GalleryCard[];
  jobsByCard: Map<string, InstallJobDto>;
  busy: boolean;
  onSelect: (cardId: string) => void;
  onOpen: (app: AppDto) => void;
  onInstallLocal: () => void;
}) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(0);

  const filtered = useMemo(() => filterGalleryCards(catalog, query), [catalog, query]);

  useEffect(() => {
    setPage(0);
  }, [query]);

  const { pageCards, pageCount, pageIndex } = galleryPageSlice(filtered, page);

  useEffect(() => {
    if (page !== pageIndex) setPage(pageIndex);
  }, [page, pageIndex]);

  const headerRight = (
    <>
      <div className="relative min-w-[140px] max-w-[220px] flex-1">
        <Search
          className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-text-tertiary"
          aria-hidden="true"
        />
        <StyledInput
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("extensions.search")}
          aria-label={t("extensions.search")}
          className="rounded-full bg-input-bg py-1.5 pl-7 pr-3 text-xs"
        />
      </div>
      <button
        type="button"
        disabled={busy}
        onClick={onInstallLocal}
        title={t("extensions.installLocalHint")}
        className="inline-flex shrink-0 items-center gap-1 rounded-full bg-black/[0.06] px-3 py-1.5 text-11 font-medium hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 disabled:opacity-50 dark:bg-white/10"
      >
        <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
        {t("extensions.installLocal")}
      </button>
    </>
  );

  // Always reserve the pager strip so 1-page and N-page layouts share height.
  const footer = (
    <div
      className="flex items-center justify-between gap-3"
      data-testid="gallery-pager"
    >
      <span className="text-11 text-text-tertiary">
        {t("extensions.galleryCount", { count: filtered.length })}
      </span>
      <div className="flex items-center gap-1.5">
        <button
          type="button"
          disabled={pageIndex <= 0}
          aria-label={t("extensions.galleryPrev")}
          onClick={() => setPage((p) => Math.max(0, p - 1))}
          className="inline-flex h-7 w-7 items-center justify-center rounded-full bg-black/[0.06] hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 disabled:opacity-40 dark:bg-white/10"
        >
          <ChevronLeft className="h-4 w-4" />
        </button>
        <span className="min-w-[4.5rem] text-center text-11 text-text-tertiary" data-testid="gallery-page-label">
          {t("extensions.galleryPage", { page: pageIndex + 1, total: pageCount })}
        </span>
        <button
          type="button"
          disabled={pageIndex >= pageCount - 1}
          aria-label={t("extensions.galleryNext")}
          onClick={() => setPage((p) => Math.min(pageCount - 1, p + 1))}
          className="inline-flex h-7 w-7 items-center justify-center rounded-full bg-black/[0.06] hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 disabled:opacity-40 dark:bg-white/10"
        >
          <ChevronRight className="h-4 w-4" />
        </button>
      </div>
    </div>
  );

  return (
    <CapsuleShelf
      label={t("extensions.galleryTitle")}
      title={t("extensions.galleryTitle")}
      headerRight={headerRight}
      footer={footer}
    >
      {pageCards.length === 0 ? (
        <div className="px-1 py-6 text-center text-xs text-text-tertiary">
          {t("extensions.empty")}
        </div>
      ) : (
        <div
          className={SHELF_GRID_CN}
          data-testid="gallery-page-grid"
          /* Two-row page: keep height stable when the last page is short. */
          style={{ minHeight: "calc(2 * 108px + 0.5rem)" }}
        >
          {pageCards.map((card) => (
            <CompactAppTile
              key={card.id}
              card={card}
              job={jobsByCard.get(card.id)}
              busy={busy}
              onSelect={() => onSelect(card.id)}
              onOpen={card.installed ? onOpen : undefined}
            />
          ))}
        </div>
      )}
    </CapsuleShelf>
  );
}

export function AppsHome({
  recommended,
  installed,
  catalog,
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
          className="rounded-full btn-accent px-3.5 py-1.5 text-xs text-white disabled:opacity-50"
        >
          {batchActive
            ? t("extensions.installing")
            : t("extensions.recommendedInstallAll", { count: missingCount })}
        </button>
      ) : allRecommendedInstalled ? (
        <div className="text-xs text-text-tertiary">{t("extensions.recommendedAllInstalled")}</div>
      ) : catalogIncomplete ? (
        <div className="text-xs text-text-tertiary">{t("extensions.galleryUnavailable")}</div>
      ) : null}
      {error && <div className="mt-2 text-xs text-danger-text">{error}</div>}
    </>
  );

  return (
    <div className="flex h-full min-h-0 flex-col">
      <OverlayScrollbar fill="flex" className="p-4">
        <div className="space-y-10">
          <CapsuleShelf
            label={t("extensions.recommendedTitle")}
            title={t("extensions.recommendedTitle")}
            footer={recommendedFooter}
          >
            <div className={SHELF_GRID_CN}>
              {recommended.map((card) => (
                <CompactAppTile
                  key={card.id}
                  card={card}
                  job={jobsByCard.get(card.id)}
                  busy={busy}
                  onSelect={() => actions.onSelect(card.id)}
                  onOpen={card.installed ? actions.onOpen : undefined}
                />
              ))}
            </div>
          </CapsuleShelf>

          <CapsuleShelf
            label={t("extensions.installedTitle")}
            title={t("extensions.installedTitle")}
          >
            {installed.length === 0 ? (
              <div className="px-1 py-6 text-center text-xs text-text-tertiary">
                {t("extensions.installedEmpty")}
              </div>
            ) : (
              <div className={SHELF_GRID_CN}>
                {installed.map((card) => (
                  <CompactAppTile
                    key={card.id}
                    card={card}
                    busy={busy}
                    onSelect={() => actions.onSelect(card.id)}
                    onOpen={actions.onOpen}
                  />
                ))}
              </div>
            )}
          </CapsuleShelf>

          <GalleryShelf
            catalog={catalog}
            jobsByCard={jobsByCard}
            busy={busy}
            onSelect={actions.onSelect}
            onOpen={actions.onOpen}
            onInstallLocal={actions.onInstallLocal}
          />
        </div>
      </OverlayScrollbar>
    </div>
  );
}
