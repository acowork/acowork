/**
 * Browse Gallery — install apps without leaving the current view.
 *
 * Palette "Browse Gallery" and the L1 Apps leaf used to `jump("extensions")`,
 * which dumped the user on Apps home with no create/browse affordance of its
 * own. This dialog is the install surface: searchable catalog, Install / Open,
 * local `.app`, progress polling — same Gateway jobs as ExtensionsView.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { FolderOpen, Loader2, Search, X } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  DIALOG_BACKDROP_CLASS,
  DIALOG_COMPACT_MAX_CLASS,
  DIALOG_SHEET_CLASS,
  DIALOG_ZONE_FOOTER_CLASS,
  DIALOG_ZONE_HEADER_CLASS,
} from "../../lib/dialogChrome";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import { RemoteArtwork } from "../common/RemoteArtwork";
import { StyledInput } from "../common/StyledInput";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import {
  installErrorMessage,
  installErrorText,
  installJobActive,
  listApps,
  listInstallJobs,
  startAppInstallFromPackage,
  startAppInstallFromUrl,
  type AppDto,
  type InstallJobDto,
} from "../../lib/apps-api";
import { readLocalAppPackage } from "../../lib/appUiCache";
import {
  declaredPlatforms,
  fetchGalleryIndex,
  filterGalleryCards,
  galleryPackages,
  mergeGalleryCards,
  pickPackage,
  readCachedGalleryIndex,
  type GalleryCard,
  type GalleryIndex,
} from "../../lib/appGallery";
import {
  formatPlatformTokens,
  loadCurrentPlatformToken,
  loadHostPlatformToken,
} from "../../lib/appPlatform";
import { installAppUiFromSource, type AppUiSource } from "../../lib/ensureAppUi";
import { openApp } from "./openApp";
import { waitForAppReady } from "../../lib/appStatusWait";
import { useLayoutStore } from "../../stores/layoutStore";
import { useSettingsStore } from "../../stores/settingsStore";
import { badgeClass, installBadgeLabel, statusDot, statusLabelKey } from "./appBadge";
import { InstallProgress } from "./InstallProgress";

const LOCAL_INSTALL = "\0local";

function upsertJob(jobs: InstallJobDto[], job: InstallJobDto): InstallJobDto[] {
  const i = jobs.findIndex((j) => j.job_id === job.job_id);
  if (i < 0) return [job, ...jobs];
  const next = jobs.slice();
  next[i] = job;
  return next;
}

export function BrowseGalleryDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const gatewayMode = useSettingsStore((s) => s.gatewayMode);

  const [query, setQuery] = useState("");
  const [cards, setCards] = useState<GalleryCard[]>(() =>
    mergeGalleryCards(readCachedGalleryIndex()?.apps ?? [], []),
  );
  // Last gallery index seen — lets a status refresh re-merge without a network round-trip.
  const indexRef = useRef<GalleryIndex | null>(readCachedGalleryIndex() ?? null);
  const [jobs, setJobs] = useState<InstallJobDto[]>([]);
  const [platformToken, setPlatformToken] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [syncing, setSyncing] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const bumpHostedAppsEpoch = useLayoutStore((s) => s.bumpHostedAppsEpoch);

  useEscapeClose(true, onClose);

  const jobsByCard = useMemo(() => {
    const map = new Map<string, InstallJobDto>();
    for (const job of jobs) {
      if (job.hint_id) map.set(job.hint_id, job);
    }
    return map;
  }, [jobs]);

  const filtered = useMemo(() => filterGalleryCards(cards, query), [cards, query]);

  const resolveHostToken = useCallback(async (): Promise<string | null> => {
    const reported = await loadHostPlatformToken();
    if (reported) return reported;
    return gatewayMode === "local" ? await loadCurrentPlatformToken() : null;
  }, [gatewayMode]);

  const reload = useCallback(async () => {
    setSyncing(true);
    let local: AppDto[] = [];
    try {
      local = await listApps();
    } catch {
      local = [];
    }
    try {
      const index = await fetchGalleryIndex();
      const token = platformToken ?? (await resolveHostToken());
      if (token && token !== platformToken) setPlatformToken(token);
      indexRef.current = index;
      setCards(mergeGalleryCards(index.apps, local, token));
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setCards((prev) =>
        prev.length > 0 ? prev : mergeGalleryCards([], local, platformToken),
      );
    } finally {
      setSyncing(false);
    }
  }, [platformToken, resolveHostToken]);

  // The gallery index rarely changes; an app's *status* does — it is the live
  // state of a process the Gateway just spawned. Cheap re-merge over the index
  // we already have, so a card can stop saying "starting".
  const refreshApps = useCallback(async () => {
    let local: AppDto[];
    try {
      local = await listApps();
    } catch {
      return;
    }
    setCards(mergeGalleryCards(indexRef.current?.apps ?? [], local, platformToken));
  }, [platformToken]);

  useEffect(() => {
    let active = true;
    void resolveHostToken().then((token) => {
      if (active) setPlatformToken(token);
    });
    return () => {
      active = false;
    };
  }, [resolveHostToken]);

  useEffect(() => {
    void reload();
  }, [reload]);

  useEffect(() => {
    void listInstallJobs()
      .then(setJobs)
      .catch(() => {});
  }, []);

  // Poll while any job is active.
  const activeJobs = jobs.some(installJobActive);
  useEffect(() => {
    if (!activeJobs) return;
    const timer = setInterval(() => {
      void listInstallJobs()
        .then((next) => {
          setJobs(next);
          if (!next.some(installJobActive)) void reload();
        })
        .catch(() => {});
    }, 1000);
    return () => clearInterval(timer);
  }, [activeJobs, reload]);

  // One place where a job's terminal state becomes a UI effect, mirroring
  // ExtensionsView: a rejected package reports its reason, and no settled job
  // keeps a progress row of its own. Without this the local-install row sat at
  // "Installing 100 %" for ever — the poll stops once no job is active, and
  // nothing dropped the settled one.
  const settledRef = useRef<Set<string>>(new Set());
  // ADR-127: the package the host just installed also carries the interface, so a
  // done job unpacks its own `ui/` instead of leaving Open app gated on a manual
  // Install interface. Keyed by job: a picked path and a gallery URL are both
  // valid sources.
  const uiSourceByJob = useRef<Map<string, AppUiSource>>(new Map());
  useEffect(() => {
    const settled = jobs.filter((job) => !installJobActive(job));
    const fresh = settled.filter((job) => !settledRef.current.has(job.job_id));
    if (fresh.length === 0) return;
    for (const job of fresh) settledRef.current.add(job.job_id);
    const failed = fresh.filter((job) => job.phase === "failed");
    if (failed.length > 0) {
      const last = failed[failed.length - 1];
      setError(installErrorText(last.error_code, last.error));
    }
    for (const job of fresh) {
      if (job.phase !== "done") continue;
      const source = uiSourceByJob.current.get(job.job_id);
      uiSourceByJob.current.delete(job.job_id);
      const { app_id: appId, installed_version: version } = job;
      void (async () => {
        try {
          if (appId && version && source) {
            await installAppUiFromSource(appId, version, source);
          }
        } catch (e) {
          setError(installErrorMessage(e));
        }
        // The install — host half or interface half — is not this dialog's state
        // to publish: the nav, the Apps panel and the app's own page keep their
        // own snapshots and re-read on this signal. Without it the panel went on
        // offering Install for an app the nav already listed.
        bumpHostedAppsEpoch();
        // A finished install leaves a live process behind, and its status is the
        // Gateway's: a snapshot read this instant says "starting". Wait it out,
        // then re-read — otherwise Open app stays disabled even though the app
        // is up (the Gateway logs `app process ready` a second or two later).
        if (appId) await waitForAppReady(appId);
        await refreshApps();
      })();
    }
    setJobs((prev) => prev.filter((job) => installJobActive(job)));
  }, [jobs, refreshApps, bumpHostedAppsEpoch]);

  const onInstall = async (card: GalleryCard) => {
    setError(null);
    const token = platformToken ?? (await resolveHostToken());
    const pkg = card.gallery ? pickPackage(card.gallery, token) : card.package;
    if (!pkg) {
      if (card.gallery && galleryPackages(card.gallery).length > 0) {
        setError(
          t("extensions.platformUnsupported", {
            platforms: formatPlatformTokens(declaredPlatforms(card.gallery)),
          }),
        );
      }
      return;
    }
    try {
      const job = await startAppInstallFromUrl(pkg.url, pkg.sha256, card.id);
      uiSourceByJob.current.set(job.job_id, { kind: "url", url: pkg.url, sha256: pkg.sha256 });
      setJobs((prev) => upsertJob(prev, job));
    } catch (e) {
      setError(installErrorMessage(e));
    }
  };

  const onInstallLocal = async () => {
    setError(null);
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const path = await open({
        multiple: false,
        filters: [{ name: "App package", extensions: ["app"] }],
      });
      if (!path || Array.isArray(path)) return;
      setBusy(true);
      const bytes = await readLocalAppPackage(path);
      const job = await startAppInstallFromPackage(new Blob([bytes]), LOCAL_INSTALL);
      // The same complete `.app` backs the interface half once the host job lands.
      uiSourceByJob.current.set(job.job_id, { kind: "path", path });
      setJobs((prev) => upsertJob(prev, job));
    } catch (e) {
      setError(installErrorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const onOpen = async (app: AppDto) => {
    try {
      await openApp(app);
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={onClose} />
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("extensions.browseGallery")}
        data-testid="browse-gallery-dialog"
        className={cn(
          DIALOG_SHEET_CLASS,
          DIALOG_COMPACT_MAX_CLASS,
          "flex w-full max-w-lg flex-col overflow-hidden",
        )}
      >
        <header className={cn(DIALOG_ZONE_HEADER_CLASS, "justify-between gap-2")}>
          <h2 className="truncate">{t("extensions.galleryTitle")}</h2>
          <button
            type="button"
            onClick={onClose}
            className="rounded px-1.5 text-text-tertiary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
            aria-label={t("common.close")}
          >
            <X className="h-4 w-4" />
          </button>
        </header>

        <div className="flex shrink-0 items-center gap-2 border-b border-border-divider px-5 py-3">
          <div className="relative min-w-0 flex-1">
            <Search
              className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-text-tertiary"
              aria-hidden
            />
            <StyledInput
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t("extensions.search")}
              aria-label={t("extensions.search")}
              className="rounded-full py-1.5 pl-8 pr-3"
              autoFocus
            />
          </div>
          <button
            type="button"
            disabled={busy}
            onClick={() => void onInstallLocal()}
            title={t("extensions.installLocalHint")}
            className="inline-flex shrink-0 items-center gap-1 rounded-full bg-black/[0.06] px-3 py-1.5 text-[length:var(--ui-text-chrome)] font-medium hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15 disabled:opacity-50 dark:bg-white/10"
          >
            <FolderOpen className="h-3.5 w-3.5" aria-hidden />
            {t("extensions.installLocal")}
          </button>
        </div>

        {error && (
          <p role="alert" className="shrink-0 px-5 py-2 text-[length:var(--ui-text-chrome)] text-danger-icon">
            {error}
          </p>
        )}

        <OverlayScrollbar maxHeight="min(360px, 50vh)" className="px-2 py-2">
          {syncing && filtered.length === 0 ? (
            <div className="flex items-center justify-center gap-2 py-10 text-xs text-text-tertiary">
              <Loader2 className="h-4 w-4 animate-spin" />
              {t("extensions.galleryTitle")}
            </div>
          ) : filtered.length === 0 ? (
            <p className="px-3 py-8 text-center text-xs text-text-tertiary">
              {t("extensions.empty")}
            </p>
          ) : (
            <ul className="space-y-0.5">
              {filtered.map((card) => {
                const showJob = jobsByCard.get(card.id);
                const installed = card.installed;
                const downloadable = !!card.package;
                const meta =
                  card.summary ||
                  (card.publisherLabel
                    ? `${card.publisherLabel}${
                        card.versionLabel && card.versionLabel !== "—"
                          ? ` · ${card.versionLabel}`
                          : ""
                      }`
                    : "");

                return (
                  <li key={card.id}>
                    <div className="flex items-center gap-2 rounded-md px-3 py-2 hover:bg-black/[0.04] dark:hover:bg-white/[0.06]">
                      <div className="flex h-9 w-9 shrink-0 items-center justify-center overflow-hidden rounded-lg border border-border-divider bg-nav-surface">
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
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <span className="truncate text-xs font-medium text-text">
                            {card.name}
                          </span>
                          <span
                            role="img"
                            title={t(statusLabelKey(installed))}
                            aria-label={t(statusLabelKey(installed))}
                            className={cn(
                              "h-1.5 w-1.5 shrink-0 rounded-full",
                              statusDot(installed),
                            )}
                          />
                        </div>
                        <div className="truncate text-11 text-text-tertiary">
                          {meta || "\u00a0"}
                        </div>
                        {showJob ? (
                          <div className="mt-1">
                            <InstallProgress job={showJob} />
                          </div>
                        ) : null}
                      </div>
                      <div className="flex shrink-0 items-center gap-1.5">
                        {showJob ? null : installed ? (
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
                              disabled={busy || installed.status !== "ready"}
                              onClick={() => void onOpen(installed)}
                              className="rounded-full bg-accent-strong px-3 py-1 text-[length:var(--ui-text-chrome)] font-medium text-white disabled:opacity-50"
                            >
                              {t("extensions.open")}
                            </button>
                          </>
                        ) : downloadable ? (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => void onInstall(card)}
                            className="rounded-full bg-accent-strong px-3 py-1 text-[length:var(--ui-text-chrome)] font-medium text-white disabled:opacity-50"
                          >
                            {t("extensions.install")}
                          </button>
                        ) : (
                          <span
                            className={cn(
                              "rounded px-1.5 py-0.5 text-10",
                              badgeClass("catalog_only"),
                            )}
                          >
                            {t("extensions.recommendedNoPackage")}
                          </span>
                        )}
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </OverlayScrollbar>

        {jobsByCard.has(LOCAL_INSTALL) && (
          <div className="shrink-0 border-t border-border-divider px-5 py-2">
            <InstallProgress job={jobsByCard.get(LOCAL_INSTALL)!} />
          </div>
        )}

        <footer className={DIALOG_ZONE_FOOTER_CLASS}>
          <span className="mr-auto text-[length:var(--ui-text-chrome)] text-text-tertiary">
            {t("extensions.galleryCount", { count: filtered.length })}
          </span>
          <button
            type="button"
            onClick={onClose}
            className="rounded-full px-3.5 py-1.5 text-[length:var(--ui-text-chrome)] font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
          >
            {t("common.close")}
          </button>
        </footer>
      </div>
    </div>
  );
}
