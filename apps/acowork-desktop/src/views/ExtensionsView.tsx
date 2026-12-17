/**
 * ExtensionsView — hosted Apps workbench (ADR-116) + App Gallery browser.
 *
 * Left: card list (gallery catalog merged with local installs).
 * Right: README + install / open / lifecycle actions (VS Code–style).
 * Nothing selected: the two Apps-home capsule shelves (components/apps/
 * AppsHome) — 推荐 above, 已安装 below.
 * Agents stay in Agent Library (PRD F7) — never mixed into this view.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { ArrowLeft, ExternalLink, Loader2, Search } from "lucide-react";
import { AppsHome } from "../components/apps/AppsHome";
import { badgeClass, installBadgeLabel, statusDot, statusLabelKey } from "../components/apps/appBadge";
import { InstallProgress } from "../components/apps/InstallProgress";
import { CAPSULE_PANE_CN } from "../components/common/capsule";
import { RemoteArtwork } from "../components/common/RemoteArtwork";
import { SplitHandle } from "../components/common/SplitHandle";
import { StyledInput } from "../components/common/StyledInput";
import { useDragResize } from "../hooks/useDragResize";
import {
    filterGalleryCards,
    fetchGalleryIndex,
    galleryAttributionLinks,
    declaredPlatforms,
    galleryPackages,
    pickPackage,
    installedCards,
    mergeGalleryCards,
    readCachedGalleryIndex,
    recommendedCards,
    RECOMMENDED_APP_IDS,
    type GalleryAttributionKind,
    type GalleryCard,
} from "../lib/appGallery";
import { sameCatalog } from "../lib/catalogCache";
import { isTreeShellNativeApp } from "../lib/hostedNavApps";
import {
    formatPlatformTokens,
    loadCurrentPlatformToken,
    loadHostPlatformToken,
} from "../lib/appPlatform";
import {
    installErrorText,
    installErrorMessage,
    installJobActive,
    listAppVersions,
    listApps,
    listInstallJobs,
    readCachedInstalledApps,
    rollbackApp,
    startAppInstallFromPackage,
    startAppInstallFromUrl,
    uninstallApp,
    type AppDto,
    type AppVersionInfo,
    type InstallJobDto,
} from "../lib/apps-api";
import {
    deriveHostedUiState,
    fetchAppUiCacheReport,
    getAppUiStatus,
    hasAppUiVersion,
    hostVersion,
    installAppUiFromPath,
    installAppUiFromUrl,
    readLocalAppPackage,
    uninstallAppUi,
    type AppUiStatus,
} from "../lib/appUiCache";
import { useLayoutStore } from "../stores/layoutStore";
import { openApp } from "../components/apps/openApp";
import { useSettingsStore } from "../stores/settingsStore";
import { cn } from "../lib/utils";
import { useTranslation } from "../i18n/useTranslation";

/** Sentinel id for an uploaded `.app`: the gateway assigns the real app id
 *  only after it unpacks the package, but the upload has an in-flight state
 *  to show exactly like a gallery install does. */
const LOCAL_INSTALL = "\0local";

/** How often the panel polls the Gateway while an install is running. */
const INSTALL_POLL_MS = 600;

/**
 * A just-installed app reports `starting` until its own process answers. Poll
 * the local list until it flips, bounded — an app that never comes up must not
 * be polled forever (it then keeps the amber dot, which is the truth).
 */
const LAUNCH_POLL_MS = 1500;
const LAUNCH_POLL_MAX = 20;

/**
 * Identity-preserving compare (repo convention): a poll that returns what is
 * already on screen must not produce a new array, or every card re-renders
 * twice a second for nothing.
 */
function sameJobs(a: InstallJobDto[], b: InstallJobDto[]): boolean {
    if (a.length !== b.length) return false;
    return a.every((job, i) => {
        const other = b[i];
        return (
            job.job_id === other.job_id &&
            job.phase === other.phase &&
            job.received_bytes === other.received_bytes &&
            job.total_bytes === other.total_bytes &&
            job.error === other.error &&
            job.app_id === other.app_id
        );
    });
}

/** Insert-or-replace one job by id, keeping the list newest-first. */
function upsertJob(jobs: InstallJobDto[], job: InstallJobDto): InstallJobDto[] {
    return [job, ...jobs.filter((j) => j.job_id !== job.job_id)];
}

function attributionKey(kind: GalleryAttributionKind): string {
    if (kind === "homepage") return "extensions.homepage";
    if (kind === "upstream") return "extensions.upstream";
    return "extensions.repository";
}

export function ExtensionsView({ hideSidebar = false }: { hideSidebar?: boolean } = {}) {
    const { t } = useTranslation();
    /** Local `.app` paths awaiting host-job `done` so we can `ui_install` the same file. */
    const localPackagePathByJob = useRef<Map<string, string>>(new Map());
    /** Dedup gate for `ui_install` (auto + manual must not overlap). */
    const uiInstallInFlight = useRef<Set<string>>(new Set());
    /** React-visible `ui_install` progress — drives the detail-pane button. */
    const [uiInstallingById, setUiInstallingById] = useState<Record<string, true>>({});
    const [query, setQuery] = useState("");
    const [selectedId, setSelectedId] = useState<string | null>(null);
    // Optimistic first paint (catalogCache.ts): the view remounts on every
    // entry, and without the seed every entry paid a skeleton + letter-tile
    // frame for the round trip. The network pass below still runs; its data
    // is applied only when it differs from what is already on screen.
    const [apps, setApps] = useState<AppDto[]>(() => readCachedInstalledApps() ?? []);
    const [cards, setCards] = useState<GalleryCard[]>(() =>
        mergeGalleryCards(readCachedGalleryIndex()?.apps ?? [], readCachedInstalledApps() ?? []),
    );
    const [galleryError, setGalleryError] = useState<string | null>(null);
    // The optimistic seed paints cards immediately, so the network pass is
    // invisible without a sign of its own: a thin spinner strip above the
    // list (the same shape as the chat history's load-more row) says
    // "fresh data is on the way" instead of looking frozen.
    const [syncing, setSyncing] = useState(true);
    const [busy, setBusy] = useState(false);
    const bumpHostedAppsEpoch = useLayoutStore((s) => s.bumpHostedAppsEpoch);
    const hostedAppsEpoch = useLayoutStore((s) => s.hostedAppsEpoch);
    // 顶栏「Apps」胶囊 → 回到卡片列表（详情页的选中项住在本视图的局部 state，
    // 所以请求走 layoutStore 的 seq 合同）。
    const extensionsHomeSeq = useLayoutStore((s) => s.extensionsHomeRequestSeq);
    const dockedAppIds = useLayoutStore((s) => s.dockedAppIds);
    const setAppDocked = useLayoutStore((s) => s.setAppDocked);
    const [actionError, setActionError] = useState<string | null>(null);
    /**
     * File name of a picked local `.app` that is still being read / uploaded.
     * The Gateway names the app only once it has unpacked the package, but the
     * detail page has to open the moment the file is picked — this stands in
     * as its card until the job carries a real id.
     */
    const [localPendingName, setLocalPendingName] = useState<string | null>(null);
    const [versions, setVersions] = useState<AppVersionInfo[]>([]);
    const [currentVersion, setCurrentVersion] = useState<string | null>(null);
    const [confirmUninstall, setConfirmUninstall] = useState(false);
    const [purgeData, setPurgeData] = useState(false);
    // Install jobs live on the Gateway (`/api/apps/install-jobs`), so this
    // panel is only a view of them: it refetches on mount — that is what makes
    // a running install survive switching panels — and polls while one is
    // active. The Gateway is also what refuses a duplicate submit for the same
    // card, so a re-click cannot start a second 17–77 MB download.
    const [jobs, setJobs] = useState<InstallJobDto[]>([]);
    // A package the host cannot run is not an install waiting to fail: the
    // catalog only ever carries the platforms its publisher built, so this is
    // the one thing that can be decided before a byte is downloaded. The token
    // comes from the Gateway, which is where the app will actually run.
    const [platformToken, setPlatformToken] = useState<string | null>(null);
    /** ADR-127: per-app client UI cache + local hide flag. */
    const [uiStatusById, setUiStatusById] = useState<Record<string, AppUiStatus>>({});
    const gatewayMode = useSettingsStore((s) => s.gatewayMode);
    // The initial catalog request can outlive the platform lookup. Keep its
    // completion path on the latest verdict instead of the null token captured
    // by the mount-time closure.
    const platformTokenRef = useRef(platformToken);
    platformTokenRef.current = platformToken;

    // `quiet` for the launch poll below: it must not wipe an install error the
    // user is still reading.
    const reloadLocal = async (quiet = false) => {
        if (typeof fetch !== "function") return [];
        try {
            const next = await listApps();
            setApps((prev) => (sameCatalog(prev, next) ? prev : next));
            if (!quiet) setActionError(null);
            return next;
        } catch {
            return [] as AppDto[];
        }
    };

    const reloadAll = async () => {
        setSyncing(true);
        const local = await reloadLocal();
        try {
            const index = await fetchGalleryIndex();
            setGalleryError(null);
            const merged = mergeGalleryCards(index.apps, local, platformTokenRef.current);
            setCards((prev) => (sameCatalog(prev, merged) ? prev : merged));
        } catch (e) {
            setGalleryError(e instanceof Error ? e.message : String(e));
            // Catalog unreachable: keep the cache-seeded cards (they are the
            // last known truth, and the banner above says so). Only a cold
            // machine with nothing cached falls back to local-only cards.
            setCards((prev) =>
                prev.length > 0 ? prev : mergeGalleryCards([], local, platformTokenRef.current),
            );
        } finally {
            setSyncing(false);
        }
    };

    useEffect(() => {
        // The installed set is Gateway state any surface can change (the Gallery
        // sheet, the nav, another window), so this panel cannot trust the one
        // snapshot it loaded on mount: an app installed through the Gallery sheet
        // left this panel — Apps home included — offering Install for an app the
        // nav already listed and could open. `hostedAppsEpoch` is the shared
        // invalidation signal, so it is a dependency here (see `AppsTreeLeaves`).
        void reloadAll();
    }, [hostedAppsEpoch]);

    // The install job's single `reloadAll()` lands before the spawned process
    // answers, so its dot used to stay amber until the panel was remounted.
    // While anything is mid-launch, ask again.
    const launching = apps.some((a) => a.status === "starting");
    useEffect(() => {
        if (!launching) return;
        let ticks = 0;
        const timer = setInterval(() => {
            if (++ticks > LAUNCH_POLL_MAX) {
                clearInterval(timer);
                return;
            }
            void reloadLocal(true);
        }, LAUNCH_POLL_MS);
        return () => clearInterval(timer);
    }, [launching]);

    /**
     * The platform an install is judged against.
     *
     * The Gateway answers for the machine it will unpack and spawn the app on,
     * which is exactly the value its `platform_unsupported` gate compares — so
     * that answer wins in both connection modes, and a remote catalog is no
     * longer shown without a verdict. Only a Gateway too old to report it falls
     * back, and then only a local one: on a remote connection this machine's
     * token would be a guess, and a wrong verdict is worse than none.
     */
    const resolveHostToken = async (): Promise<string | null> => {
        const reported = await loadHostPlatformToken();
        if (reported) return reported;
        return gatewayMode === "local" ? await loadCurrentPlatformToken() : null;
    };

    useEffect(() => {
        let active = true;
        void resolveHostToken().then((token) => {
            if (active) setPlatformToken(token);
        });
        return () => {
            active = false;
        };
    }, [gatewayMode]);

    useEffect(() => {
        setCards((prev) => {
            // Re-merge when local apps change but gallery entries are already loaded.
            // Two catalog rows for the same app (one per platform build) are
            // merged into one card carrying both builds, never one row winning.
            const byId = new Map<string, NonNullable<GalleryCard["gallery"]>>();
            for (const c of prev) {
                const g = c.gallery;
                if (!g) continue;
                const known = byId.get(g.id);
                if (!known) {
                    byId.set(g.id, g);
                    continue;
                }
                byId.set(g.id, {
                    ...known,
                    ...g,
                    package: g.package ?? known.package,
                    packages: { ...(known.packages ?? {}), ...(g.packages ?? {}) },
                });
            }
            return mergeGalleryCards([...byId.values()], apps, platformToken);
        });
    }, [apps, gatewayMode, platformToken]);

    // 顶栏「Apps」胶囊 → 收起详情，回到卡片列表。
    useEffect(() => {
        if (extensionsHomeSeq > 0) setSelectedId(null);
    }, [extensionsHomeSeq]);

    useEffect(() => {
        if (!selectedId) {
            setVersions([]);
            setCurrentVersion(null);
            return;
        }
        const app = apps.find((a) => a.id === selectedId);
        if (!app || app.builtin || !app.installed_version) {
            setVersions([]);
            setCurrentVersion(null);
            return;
        }
        void listAppVersions(selectedId)
            .then((v) => {
                setVersions(v.versions);
                setCurrentVersion(v.current);
            })
            .catch(() => {
                setVersions([]);
                setCurrentVersion(null);
            });
        void refreshUiStatus(selectedId);
    }, [selectedId, apps]);

    // Seed local UI statuses for every installed app so `ui_stale` can refresh
    // without waiting for the detail pane to open.
    useEffect(() => {
        let cancelled = false;
        void fetchAppUiCacheReport()
            .then((report) => {
                if (cancelled) return;
                const next: Record<string, AppUiStatus> = {};
                for (const row of report.apps) next[row.appId] = row;
                // Merge — never wipe a just-fetched empty status for an app
                // that has no cache dir yet (report only lists existing trees).
                setUiStatusById((prev) => ({ ...prev, ...next }));
            })
            .catch(() => {});
        return () => {
            cancelled = true;
        };
    }, [apps]);

    const sidebar = useDragResize({
        storageKey: "acowork-extensions-list-width",
        defaultWidth: 320,
        minWidth: 240,
        maxWidth: 480,
    });

    // pm/doc already have Projects / Docs L1 entries — keep them out of Apps.
    const appsCards = useMemo(
        () => cards.filter((c) => !isTreeShellNativeApp(c.id)),
        [cards],
    );
    const visible = useMemo(
        () => filterGalleryCards(appsCards, query),
        [appsCards, query],
    );
    /** Placeholder card for an in-flight local upload — no app exists yet. */
    const pendingCard: GalleryCard | null =
        selectedId === LOCAL_INSTALL && localPendingName
            ? {
                  id: LOCAL_INSTALL,
                  name: localPendingName,
                  summary: "",
                  icon: null,
                  publisherLabel: "",
                  versionLabel: "—",
                  badge: "catalog_only",
                  gallery: null,
                  installed: null,
                  package: null,
              }
            : null;
    const selected =
        visible.find((c) => c.id === selectedId) ??
        appsCards.find((c) => c.id === selectedId) ??
        pendingCard;

    // Home state (nothing selected): the recommended document apps. Derived
    // from `cards`, so icon / version / install state come from the same merge
    // the list uses — no second lookup, and no second truth.
    const recommended = useMemo(() => recommendedCards(appsCards), [appsCards]);
    /**
     * The home's "installed" shelf. Same merged cards, projected — an app that
     * is installed and recommended is genuinely on both shelves, and the
     * order (built-ins, then name) is the selector's business, not the
     * view's.
     */
    const installed = useMemo(() => installedCards(appsCards), [appsCards]);
    /** Recommended but not installed AND actually downloadable. */
    const installable = recommended.filter(
        (c) => !c.installed && c.badge !== "unsupported" && !!c.package,
    );
    const missingAny = recommended.some((c) => !c.installed);
    const allRecommendedInstalled =
        recommended.length === RECOMMENDED_APP_IDS.length && !missingAny;

    // Running jobs by card id. A finished job drops out immediately: the card
    // then shows its real badge again ( Installed / Update ), because the
    // install either landed or errored — see the completion effect below.
    const jobsByCard = useMemo(() => {
        const map = new Map<string, InstallJobDto>();
        for (const job of jobs) {
            if (job.hint_id && installJobActive(job)) map.set(job.hint_id, job);
        }
        return map;
    }, [jobs]);
    const selectedJob = selected ? jobsByCard.get(selected.id) : undefined;
    /** One of the recommended-missing apps already has a job running here. */
    const batchActive = installable.some((c) => jobsByCard.has(c.id));
    const polling = useMemo(() => jobs.some(installJobActive), [jobs]);

    /** After the first jobs snapshot, terminal jobs may drive UI side effects. */
    const [jobsBootstrapped, setJobsBootstrapped] = useState(false);
    const settledRef = useRef<ReadonlySet<string>>(new Set());

    // Reattach on entry: the Gateway, not this component, knows what is
    // running. Without this the panel came back showing a fresh Install
    // button while the download was still going.
    //
    // Seed `settledRef` from that first snapshot so already-done jobs do NOT
    // replay `ui_install` / selection side effects on every Extensions remount.
    // A FAILED job is deliberately left out of the seed: it has no done-side
    // effects to replay, and seeding it would swallow the only report of a
    // rejected package — the card falls back to "Install" and the reason the
    // last attempt died would never reach the screen.
    useEffect(() => {
        let cancelled = false;
        void listInstallJobs()
            .then((next) => {
                if (cancelled) return;
                settledRef.current = new Set(
                    next
                        .filter((j) => !installJobActive(j) && j.phase !== "failed")
                        .map((j) => j.job_id),
                );
                setJobs((prev) => (sameJobs(prev, next) ? prev : next));
            })
            .catch(() => {})
            .finally(() => {
                if (!cancelled) setJobsBootstrapped(true);
            });
        return () => {
            cancelled = true;
        };
    }, []);

    // Poll only while something is actually moving.
    useEffect(() => {
        if (!polling) return;
        const timer = setInterval(() => {
            void listInstallJobs()
                .then((next) => setJobs((prev) => (sameJobs(prev, next) ? prev : next)))
                .catch(() => {});
        }, INSTALL_POLL_MS);
        return () => clearInterval(timer);
    }, [polling]);

    const moveSelection = (key: string) => {
        if (visible.length === 0) return;
        const at = visible.findIndex((e) => e.id === selectedId);
        const next = key === "ArrowDown"
            ? Math.min(at < 0 ? 0 : at + 1, visible.length - 1)
            : Math.max(at < 0 ? 0 : at - 1, 0);
        setSelectedId(visible[next]?.id ?? visible[0].id);
    };

    const refreshUiStatus = async (appId: string) => {
        try {
            const status = await getAppUiStatus(appId);
            setUiStatusById((prev) => ({ ...prev, [appId]: status }));
        } catch {
            /* Tauri / browser-dev without the command — leave unset. */
        }
    };

    /**
     * Single flight for `ui_install` (host-job follow-up, manual, or
     * `ui_stale` refresh). Surfaces progress on the detail pane so the
     * Install interface button cannot be clicked mid-flight.
     */
    const runUiInstall = async (
        appId: string,
        work: () => Promise<unknown>,
        opts?: { silent?: boolean },
    ): Promise<boolean> => {
        if (uiInstallInFlight.current.has(appId)) return false;
        uiInstallInFlight.current.add(appId);
        setUiInstallingById((prev) => ({ ...prev, [appId]: true }));
        if (!opts?.silent) setActionError(null);
        // Let React paint the spinner before heavy IPC / extract work runs on
        // the same turn (otherwise the UI freezes for seconds with no feedback).
        await new Promise<void>((resolve) => {
            requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
        });
        try {
            await work();
            await refreshUiStatus(appId);
            bumpHostedAppsEpoch();
            return true;
        } catch (e) {
            if (!opts?.silent) {
                setActionError(e instanceof Error ? e.message : String(e));
            }
            return false;
        } finally {
            uiInstallInFlight.current.delete(appId);
            setUiInstallingById((prev) => {
                if (!prev[appId]) return prev;
                const next = { ...prev };
                delete next[appId];
                return next;
            });
        }
    };

    // One place where a job's terminal state becomes a UI effect, however the
    // job got here (started in this panel, or reattached on entry).
    useEffect(() => {
        if (!jobsBootstrapped) return;
        const settled = jobs.filter((job) => !installJobActive(job));
        const fresh = settled.filter((job) => !settledRef.current.has(job.job_id));
        if (fresh.length === 0) return;
        settledRef.current = new Set([...settledRef.current, ...fresh.map((j) => j.job_id)]);
        const done = fresh.filter((job) => job.phase === "done");
        const failed = fresh.filter((job) => job.phase === "failed");
        if (done.length > 0) {
            void reloadAll();
            bumpHostedAppsEpoch();
            const last = done[done.length - 1];
            if (last.app_id) {
                setSelectedId(last.app_id);
                // The placeholder did its job: the real card is on its way in.
                setLocalPendingName(null);
            }
            // ADR-127: after host install, pull the same package for the local
            // ui/ cache — gallery URL when known, else the stashed local `.app`.
            // `runUiInstall` owns the in-flight button state so the user cannot
            // click Install interface while this is still extracting.
            for (const job of done) {
                if (!job.app_id || !job.installed_version) continue;
                const appId = job.app_id;
                const version = job.installed_version;
                const localPath = localPackagePathByJob.current.get(job.job_id);
                localPackagePathByJob.current.delete(job.job_id);
                const card = cards.find((c) => c.id === appId || c.id === job.hint_id);
                const pkg = card?.package;
                if (!localPath && !pkg) continue;
                void (async () => {
                    // Remount must not show "Installing…" for an already-cached UI.
                    try {
                        if (await hasAppUiVersion(appId, version)) return;
                    } catch {
                        /* command missing in browser-dev — try install anyway */
                    }
                    await runUiInstall(appId, () =>
                        localPath
                            ? installAppUiFromPath(appId, version, localPath)
                            : installAppUiFromUrl(appId, version, pkg!.url, pkg!.sha256),
                    );
                })();
            }
        }
        if (failed.length > 0) {
            const last = failed[failed.length - 1];
            setActionError(installErrorText(last.error_code, last.error));
            // The error line lives in the detail pane, so bring the failing
            // card into view — otherwise the click just left a dead button.
            // A local upload has no card to bring: drop the placeholder and let
            // the home paint the reason.
            setLocalPendingName(null);
            if (last.hint_id && last.hint_id !== LOCAL_INSTALL) setSelectedId(last.hint_id);
        }
    }, [jobs, jobsBootstrapped]);

    // ADR-127 §3.2: when local UI lags the host version, keep the old tree and
    // refresh in the background whenever a package URL is still known.
    useEffect(() => {
        for (const app of apps) {
            if (app.builtin) continue;
            const local = uiStatusById[app.id];
            if (!local) continue;
            if (deriveHostedUiState(app, local) !== "ui_stale") continue;
            if (uiInstallInFlight.current.has(app.id)) continue;
            const card = cards.find((c) => c.id === app.id);
            const pkg = card?.package;
            const version = hostVersion(app);
            if (!pkg || !version) continue;
            void (async () => {
                try {
                    if (await hasAppUiVersion(app.id, version)) return;
                } catch {
                    /* fall through */
                }
                await runUiInstall(
                    app.id,
                    () => installAppUiFromUrl(app.id, version, pkg.url, pkg.sha256),
                    { silent: true },
                );
            })();
        }
    }, [apps, cards, uiStatusById]);

    /** ADR-127: download the same complete `.app`, keep only `ui/`. */
    const onInstallUi = async (card: GalleryCard, app: AppDto) => {
        if (uiInstallInFlight.current.has(app.id)) return;
        const token = await resolveHostToken();
        const pkg = card.gallery ? pickPackage(card.gallery, token) : card.package;
        if (!pkg) {
            setActionError(t("extensions.uiInstallNeedPackage"));
            return;
        }
        const version = hostVersion(app);
        if (!version) {
            setActionError(t("extensions.uiInstallNeedPackage"));
            return;
        }
        await runUiInstall(app.id, () =>
            installAppUiFromUrl(app.id, version, pkg.url, pkg.sha256),
        );
    };

    /**
     * ADR-127: ui_install from the same local `.app` the host used — avoids
     * pulling a gallery Release that may not match `installed_version`.
     * Native dialog → path → Rust `fs::read` (no plugin-fs temp write).
     */
    const onInstallUiLocal = async () => {
        const app = selected?.installed;
        if (!app || uiInstallInFlight.current.has(app.id)) return;
        const version = hostVersion(app);
        if (!version) {
            setActionError(t("extensions.uiInstallNeedPackage"));
            return;
        }
        const { open } = await import("@tauri-apps/plugin-dialog");
        const picked = await open({
            multiple: false,
            filters: [{ name: "App package", extensions: ["app"] }],
        });
        if (!picked || Array.isArray(picked)) return;
        await runUiInstall(app.id, () => installAppUiFromPath(app.id, version, picked));
    };

    const onUninstallUi = async (app: AppDto) => {
        if (uiInstallInFlight.current.has(app.id)) return;
        setBusy(true);
        setActionError(null);
        try {
            await uninstallAppUi(app.id);
            await refreshUiStatus(app.id);
            bumpHostedAppsEpoch();
        } catch (e) {
            setActionError(e instanceof Error ? e.message : String(e));
        } finally {
            setBusy(false);
        }
    };

    // Both starters only ACCEPT the work: the Gateway answers with the job it
    // now owns, and the polling effect above carries it from there.
    /** Local `.app`: dialog path → host upload → stash path for `ui_install` (no base64). */
    const onInstallLocalApp = async () => {
        setActionError(null);
        try {
            const { open } = await import("@tauri-apps/plugin-dialog");
            const path = await open({
                multiple: false,
                filters: [{ name: "App package", extensions: ["app"] }],
            });
            if (!path || Array.isArray(path)) return;
            // Open the detail page BEFORE the read + upload: those seconds (a
            // 200 MB file, or a remote Gateway) used to leave the home frozen
            // on a disabled button. The Gateway names the app only after it
            // unpacks, so a placeholder card stands in until the job lands.
            setLocalPendingName(path.split(/[\\/]/).pop() ?? path);
            setSelectedId(LOCAL_INSTALL);
            setBusy(true);
            const bytes = await readLocalAppPackage(path);
            const job = await startAppInstallFromPackage(new Blob([bytes]), LOCAL_INSTALL);
            // Same complete `.app` for the UI half once the host job lands.
            localPackagePathByJob.current.set(job.job_id, path);
            setJobs((prev) => upsertJob(prev, job));
        } catch (e) {
            setActionError(installErrorMessage(e));
            setLocalPendingName(null);
        } finally {
            setBusy(false);
        }
    };

    const onInstallUrl = async (card: GalleryCard) => {
        setActionError(null);
        // Refuse before the download, not after: a 17-77 MB fetch that ends in
        // "this package is not built for this machine" is the worst shape this
        // can take. The build is resolved again against a fresh verdict, so a
        // card painted before the Gateway answered cannot install a foreign
        // binary either.
        const token = await resolveHostToken();
        const pkg = card.gallery ? pickPackage(card.gallery, token) : card.package;
        if (!pkg) {
            // Two reasons end up here and only one is worth a message: an entry
            // with no downloadable package never renders this button, an entry
            // whose builds all target another host is a real dead end.
            if (card.gallery && galleryPackages(card.gallery).length > 0) {
                setActionError(
                    t("extensions.platformUnsupported", {
                        platforms: formatPlatformTokens(declaredPlatforms(card.gallery)),
                    }),
                );
            }
            return;
        }
        try {
            const job = await startAppInstallFromUrl(pkg.url, pkg.sha256, card.id);
            setJobs((prev) => upsertJob(prev, job));
        } catch (e) {
            setActionError(installErrorMessage(e));
        }
    };

    /**
     * One click installs every recommended app that is missing — never the ones
     * already there. Each POST only ACCEPTS the work, so the Gateway ends up
     * with N jobs running side by side and the tiles show their own progress.
     * The Gateway already refuses a duplicate job per card, so a double click
     * cannot start a second download; `ponytail:` the downloads do run
     * concurrently (17–77 MB each) — serialise them here if bandwidth ever
     * matters.
     */
    const onInstallRecommended = async () => {
        setActionError(null);
        for (const card of installable) {
            const pkg = card.package!;
            try {
                const job = await startAppInstallFromUrl(pkg.url, pkg.sha256, card.id);
                setJobs((prev) => upsertJob(prev, job));
            } catch (e) {
                setActionError(installErrorMessage(e));
            }
        }
    };

    const onRollback = async (version: string) => {
        if (!selected?.installed) return;
        setBusy(true);
        setActionError(null);
        try {
            await rollbackApp(selected.installed.id, version);
            await reloadLocal();
        } catch (e) {
            setActionError(installErrorMessage(e));
        } finally {
            setBusy(false);
        }
    };

    const onUninstall = async () => {
        if (!selected?.installed || selected.installed.builtin) return;
        setBusy(true);
        setActionError(null);
        try {
            const id = selected.installed.id;
            // Drop keep-alive canvas before host uninstall tears the process down.
            useLayoutStore.getState().quitHostedApp(id);
            await uninstallApp(id, purgeData);
            // Host uninstall is independent of other machines' UI caches, but
            // this machine's own ui/ is cleared with the host verb the user just
            // confirmed (ADR-127 §3.1 cross effects — local half of the pair).
            try {
                await uninstallAppUi(id);
            } catch {
                /* best-effort local clear */
            }
            setConfirmUninstall(false);
            setPurgeData(false);
            // Stay on the card: after the reload it is a plain catalog entry,
            // so the pane flips to its Install page instead of going blank
            // (the card itself may be gone for a local-only upload, and then
            // the pane falls back to the select-a-card hint on its own).
            await reloadAll();
            bumpHostedAppsEpoch();
        } catch (e) {
            setActionError(installErrorMessage(e));
        } finally {
            setBusy(false);
        }
    };

    const openInstalled = (app: AppDto) => {
        // ADR-127: no local ui/ → prompt install; do not mount an empty canvas.
        // Built-ins route to their dedicated main-nav views (same as the left rail).
        void openApp(app);
    };

    /**
     * Back to the home shelves.
     *
     * Selecting a card replaces the home in the right pane, and until now
     * nothing un-selected one: the detail page had no dismiss affordance at
     * all, so the only way back to 推荐 / 已安装 was to leave the Apps view and
     * re-enter it (which remounts the view and resets the selection). The
     * detail's own "uninstall confirm" state goes with it — leaving it armed
     * would greet the next selected card with someone else's dialog.
     */
    const backToHome = () => {
        setSelectedId(null);
        setConfirmUninstall(false);
    };

    return (
        <div className={cn("flex h-full min-h-0 flex-1", hideSidebar ? "min-w-0" : "w-full")}>
            {!hideSidebar && (
            <aside
                className={cn(CAPSULE_PANE_CN, "h-full shrink-0 bg-nav-surface text-xs")}
                style={{ width: sidebar.width }}
            >
                <div className="flex min-h-[var(--ui-list-header-h)] shrink-0 items-center gap-2 border-b border-border-divider px-3">
                    <div className="relative min-w-0 flex-1">
                        <Search
                            className="absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-text-tertiary"
                            aria-hidden="true"
                        />
                        <StyledInput
                            type="text"
                            value={query}
                            onChange={(e) => setQuery(e.target.value)}
                            placeholder={t("extensions.search")}
                            aria-label={t("extensions.search")}
                            className="rounded-md bg-input-bg pl-7 py-1.5 pr-2"
                        />
                    </div>
                    <button
                        type="button"
                        disabled={busy}
                        onClick={() => void onInstallLocalApp()}
                        className="inline-flex shrink-0 items-center gap-1 rounded-md btn-solid px-2 py-1 text-[11px] disabled:opacity-50"
                        title={t("extensions.installLocal")}
                    >
                        {jobsByCard.has(LOCAL_INSTALL) && (
                            <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                        )}
                        {t("extensions.installLocal")}
                    </button>
                </div>

                {galleryError && (
                    <div className="border-b border-border-divider px-3 py-2 text-[11px] text-warning-text">
                        {t("extensions.galleryUnavailable")}: {galleryError}
                    </div>
                )}

                {/* Sync-in-progress strip — same shape as the chat history's
                    load-more row (spinner + label, centered, quiet). It only
                    rides the network pass; the cache-seeded cards stay put
                    underneath, so nothing jumps when it appears or goes. */}
                {syncing && (
                    <div
                        role="status"
                        aria-live="polite"
                        className="flex items-center justify-center gap-1.5 py-2 text-10 text-text-tertiary"
                    >
                        <Loader2 className="h-3 w-3 animate-spin" />
                        {t("common.loading")}
                    </div>
                )}

                <div
                    role="listbox"
                    aria-label={t("extensions.list")}
                    aria-controls="extensions-detail"
                    tabIndex={-1}
                    onKeyDown={(e) => {
                        if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
                        e.preventDefault();
                        moveSelection(e.key);
                    }}
                    className="min-h-0 flex-1 space-y-1.5 overflow-y-auto overflow-x-hidden p-2"
                >
                    {visible.map((card) => {
                        const active = card.id === selectedId;
                        const job = jobsByCard.get(card.id);
                        return (
                            <button
                                key={card.id}
                                type="button"
                                role="option"
                                aria-selected={active}
                                onClick={() => {
                                    setSelectedId(card.id);
                                    setConfirmUninstall(false);
                                }}
                                className={cn(
                                    "list-row flex w-full gap-3 rounded-lg border px-3 py-2.5 text-left transition-colors duration-150",
                                    active
                                        ? "border-accent-strong/40 bg-accent-strong/10"
                                        : "border-border-divider bg-page-bg/40 hover:bg-page-bg/80",
                                )}
                            >
                                <div className="flex h-10 w-10 shrink-0 items-center justify-center overflow-hidden rounded-md border border-border-divider bg-nav-surface">
                                    {card.icon ? (
                                        <RemoteArtwork
                                            src={card.icon}
                                            className="h-full w-full object-cover"
                                            fallback={
                                                <span className="text-sm font-medium text-text-tertiary">
                                                    {card.name.slice(0, 1).toUpperCase()}
                                                </span>
                                            }
                                        />
                                    ) : (
                                        <span className="text-sm font-medium text-text-tertiary">
                                            {card.name.slice(0, 1).toUpperCase()}
                                        </span>
                                    )}
                                </div>
                                <div className="min-w-0 flex-1">
                                    <div className="flex items-center gap-2">
                                        <span className="truncate text-[12px] font-medium text-text-primary">
                                            {card.name}
                                        </span>
                                        <span
                                            role="img"
                                            title={t(statusLabelKey(card.installed))}
                                            aria-label={t(statusLabelKey(card.installed))}
                                            className={cn("h-1.5 w-1.5 shrink-0 rounded-full", statusDot(card.installed))}
                                        />
                                    </div>
                                    <div className="mt-0.5 truncate text-[11px] text-text-tertiary">
                                        {card.publisherLabel}
                                        {card.versionLabel && card.versionLabel !== "—"
                                            ? ` · ${card.versionLabel}`
                                            : ""}
                                    </div>
                                    <div className="mt-1 line-clamp-2 text-[11px] leading-snug text-text-secondary">
                                        {card.summary}
                                    </div>
                                    {job ? (
                                        <div className="mt-1.5">
                                            <InstallProgress job={job} />
                                        </div>
                                    ) : (
                                        <span
                                            className={cn(
                                                "mt-1.5 inline-block rounded px-1.5 py-0.5 text-[10px]",
                                                badgeClass(card.badge),
                                            )}
                                        >
                                            {installBadgeLabel(card.badge, t)}
                                        </span>
                                    )}
                                </div>
                            </button>
                        );
                    })}

                    {visible.length === 0 && (
                        <div className="px-3 py-8 text-center text-xs text-text-tertiary">
                            {t("extensions.empty")}
                        </div>
                    )}
                </div>
            </aside>
            )}

            {!hideSidebar && (
            <SplitHandle
                onMouseDown={sidebar.onHandleMouseDown}
                ariaLabel={t("extensions.resizeSidebar")}
            />
            )}

            <div
                id="extensions-detail"
                role="tabpanel"
                aria-label={t("extensions.detail")}
                className={cn(CAPSULE_PANE_CN, "min-w-0 flex-1 overflow-hidden bg-page-bg")}
            >
                {selected ? (
                    <div className="flex h-full min-h-0 flex-col">
                        <div className="shrink-0 border-b border-border-divider px-5 py-4">
                            <div className="flex gap-4">
                                <div className="flex h-14 w-14 shrink-0 items-center justify-center overflow-hidden rounded-xl border border-border-divider bg-nav-surface">
                                    {selected.icon ? (
                                        <RemoteArtwork
                                            src={selected.icon}
                                            className="h-full w-full object-cover"
                                            fallback={null}
                                        />
                                    ) : (
                                        <span className="text-lg text-text-tertiary">
                                            {selected.name.slice(0, 1).toUpperCase()}
                                        </span>
                                    )}
                                </div>
                                <div className="min-w-0 flex-1">
                                    <div className="text-base font-medium text-text-primary">{selected.name}</div>
                                    <div className="mt-0.5 text-xs text-text-tertiary">
                                        {selected.publisherLabel}
                                        {selected.gallery?.license ? ` · ${selected.gallery.license}` : ""}
                                    </div>
                                    <div className="mt-2 text-xs text-text-secondary">{selected.summary}</div>
                                </div>
                                {/* The way home. Without it the detail page
                                    was a one-way door — see backToHome. */}
                                <button
                                    type="button"
                                    onClick={backToHome}
                                    className="inline-flex shrink-0 items-center gap-1 self-start rounded-md btn-solid px-2.5 py-1 text-xs"
                                >
                                    <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
                                    {t("extensions.back")}
                                </button>
                            </div>

                            {selectedJob && (
                                <div className="mt-3">
                                    <InstallProgress job={selectedJob} />
                                </div>
                            )}
                            {/* Read + upload, before the Gateway answers a job:
                                the same wait with no bytes to count. */}
                            {localPendingName && !selectedJob && (
                                <div
                                    role="status"
                                    aria-live="polite"
                                    className="mt-3 flex items-center gap-1.5 text-11 text-text-tertiary"
                                >
                                    <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                                    {t("extensions.uploading")}
                                </div>
                            )}
                            {jobsByCard.has(LOCAL_INSTALL) && !selectedJob && (
                                <div className="mt-3">
                                    <InstallProgress job={jobsByCard.get(LOCAL_INSTALL)!} />
                                </div>
                            )}
                            {actionError && (
                                <div className="mt-3 text-xs text-danger-text">{actionError}</div>
                            )}

                            {selected.badge === "unsupported" && selected.gallery && (
                                <div className="mt-3 text-xs text-warning-text">
                                    {t("extensions.platformUnsupported", {
                                        platforms: formatPlatformTokens(
                                            declaredPlatforms(selected.gallery),
                                        ),
                                    })}
                                </div>
                            )}

                            <div className="mt-4 flex flex-wrap items-center gap-2">
                                {/* A catalog entry with no downloadable package
                                    cannot be installed: showing a button for it
                                    was a dead click (badge `update` does not
                                    imply a `package`). */}
                                {(selected.badge === "available" || selected.badge === "update") &&
                                selected.package ? (
                                    <button
                                        type="button"
                                        disabled={busy || !!selectedJob}
                                        aria-busy={!!selectedJob}
                                        onClick={() => void onInstallUrl(selected)}
                                        className={cn(
                                            "inline-flex items-center gap-1.5 rounded-md btn-accent px-3 py-1.5 text-xs text-white",
                                            busy && !selectedJob && "opacity-50",
                                        )}
                                    >
                                        {selectedJob ? (
                                            <>
                                                <Loader2
                                                    className="h-3.5 w-3.5 animate-spin"
                                                    aria-hidden="true"
                                                />
                                                {selectedJob.phase === "download"
                                                    ? t("extensions.downloading")
                                                    : t("extensions.installing")}
                                            </>
                                        ) : selected.badge === "update" ? (
                                            t("extensions.update")
                                        ) : (
                                            t("extensions.install")
                                        )}
                                    </button>
                                ) : null}

                                {selected.badge === "catalog_only" && selected.gallery?.repository ? (
                                    <a
                                        href={selected.gallery.repository}
                                        target="_blank"
                                        rel="noreferrer"
                                        className="inline-flex items-center gap-1 rounded-md btn-solid px-3 py-1.5 text-xs"
                                    >
                                        {t("extensions.openRepo")}
                                        <ExternalLink className="h-3 w-3" aria-hidden />
                                    </a>
                                ) : null}

                                {selected.installed && (
                                    <>
                                        {/* Hide/show-on-this-client parked for now — little use. */}
                                        {(() => {
                                            const appId = selected.installed.id;
                                            if (uiInstallingById[appId]) {
                                                return (
                                                    <button
                                                        type="button"
                                                        disabled
                                                        className="inline-flex items-center gap-1.5 rounded-md btn-solid px-3 py-1.5 text-xs opacity-70"
                                                    >
                                                        <Loader2
                                                            className="h-3.5 w-3.5 animate-spin"
                                                            aria-hidden="true"
                                                        />
                                                        {t("extensions.installingUi")}
                                                    </button>
                                                );
                                            }
                                            const uiState = deriveHostedUiState(
                                                selected.installed,
                                                uiStatusById[appId],
                                            );
                                            const localUiBtn = (
                                                <button
                                                    type="button"
                                                    disabled={busy}
                                                    onClick={() => void onInstallUiLocal()}
                                                    className="rounded-md btn-solid px-3 py-1.5 text-xs disabled:opacity-50"
                                                    title={t("extensions.installUiLocalHint")}
                                                >
                                                    {uiState === "ui_stale"
                                                        ? t("extensions.updateUiLocal")
                                                        : t("extensions.installUiLocal")}
                                                </button>
                                            );
                                            // Gallery UI install only when the catalog has a
                                            // package for this app — local-only installs must
                                            // not show a dead gallery button.
                                            const canGalleryUi = !!selected.package;
                                            if (uiState === "backend_only") {
                                                return (
                                                    <>
                                                        {canGalleryUi ? (
                                                            <button
                                                                type="button"
                                                                disabled={busy}
                                                                onClick={() =>
                                                                    void onInstallUi(
                                                                        selected,
                                                                        selected.installed!,
                                                                    )
                                                                }
                                                                className="rounded-md btn-solid px-3 py-1.5 text-xs disabled:opacity-50"
                                                            >
                                                                {t("extensions.installUi")}
                                                            </button>
                                                        ) : null}
                                                        {localUiBtn}
                                                    </>
                                                );
                                            }
                                            if (uiState === "ui_stale") {
                                                return (
                                                    <>
                                                        {canGalleryUi ? (
                                                            <button
                                                                type="button"
                                                                disabled={busy}
                                                                onClick={() =>
                                                                    void onInstallUi(
                                                                        selected,
                                                                        selected.installed!,
                                                                    )
                                                                }
                                                                className="rounded-md btn-solid px-3 py-1.5 text-xs disabled:opacity-50"
                                                            >
                                                                {t("extensions.updateUi")}
                                                            </button>
                                                        ) : null}
                                                        {localUiBtn}
                                                        <button
                                                            type="button"
                                                            disabled={busy}
                                                            onClick={() =>
                                                                void onUninstallUi(
                                                                    selected.installed!,
                                                                )
                                                            }
                                                            className="rounded-md btn-solid px-3 py-1.5 text-xs disabled:opacity-50"
                                                        >
                                                            {t("extensions.uninstallUi")}
                                                        </button>
                                                    </>
                                                );
                                            }
                                            if (
                                                uiState === "ready" ||
                                                uiState === "hidden"
                                            ) {
                                                return (
                                                    <button
                                                        type="button"
                                                        disabled={busy}
                                                        onClick={() =>
                                                            void onUninstallUi(
                                                                selected.installed!,
                                                            )
                                                        }
                                                        className="rounded-md btn-solid px-3 py-1.5 text-xs disabled:opacity-50"
                                                    >
                                                        {t("extensions.uninstallUi")}
                                                    </button>
                                                );
                                            }
                                            return null;
                                        })()}
                                        <button
                                            type="button"
                                            disabled={
                                                !!uiInstallingById[selected.installed.id] ||
                                                (uiStatusById[selected.installed.id]?.hidden ??
                                                    false) ||
                                                selected.installed.status !== "ready"
                                            }
                                            onClick={() => openInstalled(selected.installed!)}
                                            className="rounded-md btn-accent px-3 py-1.5 text-xs text-white disabled:opacity-50"
                                        >
                                            {t("extensions.open")}
                                        </button>
                                        {/* Dock is a rail preference, so it stays
                                            available while the app is disabled —
                                            only apps that can own a slot at all
                                            (non-builtin webview) get the toggle. */}
                                        {!selected.installed.builtin &&
                                        selected.installed.ui_mode === "webview" ? (
                                            <button
                                                type="button"
                                                aria-pressed={dockedAppIds.includes(
                                                    selected.installed.id,
                                                )}
                                                onClick={() =>
                                                    setAppDocked(
                                                        selected.installed!.id,
                                                        !dockedAppIds.includes(
                                                            selected.installed!.id,
                                                        ),
                                                    )
                                                }
                                                className="rounded-md btn-solid px-3 py-1.5 text-xs"
                                            >
                                                {dockedAppIds.includes(selected.installed.id)
                                                    ? t("extensions.undock")
                                                    : t("extensions.dock")}
                                            </button>
                                        ) : null}
                                        {!selected.installed.builtin && !confirmUninstall && (
                                            <button
                                                type="button"
                                                disabled={busy}
                                                onClick={() => setConfirmUninstall(true)}
                                                className="rounded-md btn-solid px-3 py-1.5 text-xs disabled:opacity-50"
                                            >
                                                {t("extensions.uninstall")}
                                            </button>
                                        )}
                                    </>
                                )}

                                {selected.gallery
                                    ? galleryAttributionLinks(selected.gallery)
                                          .filter(
                                              (link) =>
                                                  selected.badge !== "catalog_only" ||
                                                  link.kind !== "repository",
                                          )
                                          .map((link) => (
                                              <a
                                                  key={link.kind}
                                                  href={link.href}
                                                  target="_blank"
                                                  rel="noreferrer"
                                                  className="inline-flex items-center gap-1 text-[11px] text-text-tertiary hover:text-text-secondary"
                                              >
                                                  {t(attributionKey(link.kind))}
                                                  <ExternalLink className="h-3 w-3" aria-hidden />
                                              </a>
                                          ))
                                    : null}
                            </div>

                            {!selected.installed?.builtin && confirmUninstall && (
                                <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-2 text-xs">
                                    <span className="text-text-secondary">{t("extensions.uninstallConfirm")}</span>
                                    <label className="flex items-center gap-1.5 text-text-tertiary">
                                        <input
                                            type="checkbox"
                                            checked={purgeData}
                                            onChange={(e) => setPurgeData(e.target.checked)}
                                        />
                                        {t("extensions.purgeData")}
                                    </label>
                                    <div className="flex gap-2">
                                        <button
                                            type="button"
                                            onClick={() => setConfirmUninstall(false)}
                                            className="rounded-md btn-solid px-2.5 py-1"
                                        >
                                            {t("extensions.cancel")}
                                        </button>
                                        <button
                                            type="button"
                                            disabled={busy}
                                            onClick={() => void onUninstall()}
                                            className="rounded-md btn-accent px-2.5 py-1 text-white disabled:opacity-50"
                                        >
                                            {t("extensions.uninstall")}
                                        </button>
                                    </div>
                                </div>
                            )}
                        </div>

                        <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
                            {selected.gallery?.readme_md ? (
                                <div className="prose prose-sm prose-zinc dark:prose-invert max-w-none text-text-secondary">
                                    <ReactMarkdown remarkPlugins={[remarkGfm]}>
                                        {selected.gallery.readme_md}
                                    </ReactMarkdown>
                                </div>
                            ) : selected.installed ? (
                                <dl className="grid grid-cols-[120px_1fr] gap-y-2 text-xs text-text-secondary">
                                    <dt className="text-text-tertiary">{t("extensions.status")}</dt>
                                    <dd className="flex items-center gap-2">
                                        <span
                                            role="img"
                                            title={t(statusLabelKey(selected.installed))}
                                            aria-label={t(statusLabelKey(selected.installed))}
                                            className={cn("h-1.5 w-1.5 rounded-full", statusDot(selected.installed))}
                                        />
                                        {t(statusLabelKey(selected.installed))}
                                        {selected.installed.port ? ` · port ${selected.installed.port}` : ""}
                                    </dd>
                                    <dt className="text-text-tertiary">{t("extensions.version")}</dt>
                                    <dd>{selected.installed.installed_version || selected.installed.version}</dd>
                                    <dt className="text-text-tertiary">{t("extensions.runtime")}</dt>
                                    <dd>
                                        {selected.installed.runtime}
                                        {selected.installed.builtin ? ` · ${t("extensions.builtin")}` : ""}
                                    </dd>
                                    <dt className="text-text-tertiary">MCP</dt>
                                    <dd className="break-all">{selected.installed.mcp_gateway_path}</dd>
                                    <dt className="text-text-tertiary">{t("extensions.appUi")}</dt>
                                    <dd className="break-all">
                                        /api/apps/{selected.installed.id}{selected.installed.ui_path}
                                    </dd>
                                </dl>
                            ) : (
                                <div className="text-xs text-text-tertiary">{t("extensions.noReadme")}</div>
                            )}

                            {versions.length > 0 && (
                                <div className="mt-6 rounded-md border border-border-divider p-3 text-xs">
                                    <div className="mb-2 text-text-tertiary">{t("extensions.versions")}</div>
                                    <ul className="space-y-1">
                                        {versions.map((v) => (
                                            <li key={v.version} className="flex items-center gap-2">
                                                <span className="min-w-0 flex-1 font-mono">
                                                    {v.version}
                                                    {v.current || v.version === currentVersion
                                                        ? ` · ${t("extensions.current")}`
                                                        : ""}
                                                </span>
                                                {!v.current && v.version !== currentVersion && (
                                                    <button
                                                        type="button"
                                                        disabled={busy}
                                                        onClick={() => void onRollback(v.version)}
                                                        className="rounded-md btn-solid px-2 py-0.5 text-[11px] disabled:opacity-50"
                                                    >
                                                        {t("extensions.rollback")}
                                                    </button>
                                                )}
                                            </li>
                                        ))}
                                    </ul>
                                </div>
                            )}
                        </div>
                    </div>
                ) : (
                    /* Home: Recommended → Installed → Gallery (2 rows, search, page). */
                    <AppsHome
                        recommended={recommended}
                        installed={installed}
                        catalog={appsCards}
                        jobsByCard={jobsByCard}
                        missingCount={installable.length}
                        allRecommendedInstalled={allRecommendedInstalled}
                        catalogIncomplete={recommended.length < RECOMMENDED_APP_IDS.length}
                        busy={busy}
                        batchActive={batchActive}
                        error={actionError}
                        actions={{
                            onSelect: (cardId) => {
                                setSelectedId(cardId);
                                setConfirmUninstall(false);
                            },
                            onOpen: openInstalled,
                            onInstallMissing: () => void onInstallRecommended(),
                            onInstallLocal: () => void onInstallLocalApp(),
                        }}
                    />
                )}
            </div>
        </div>
    );
}
