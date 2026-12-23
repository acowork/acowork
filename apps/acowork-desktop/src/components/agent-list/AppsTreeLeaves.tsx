/**
 * clean-style Apps L1 leaves — installed apps + Browse Gallery.
 *
 * Opening a leaf goes through `openHostedAppGuarded` (UI cache / install
 * prompt). Built-in tree-shell natives (pm / doc) stay out — they already
 * have their own L1 sections.
 */
import { useEffect, useMemo, useState } from "react";
import { PackagePlus } from "lucide-react";
import {
  listApps,
  readCachedInstalledApps,
  type AppDto,
} from "../../lib/apps-api";
import {
  deriveHostedUiState,
  fetchHostedAppIconDataUrl,
  type AppUiStatus,
} from "../../lib/appUiCache";
import { appUiAllowsOpen, openHostedAppGuarded } from "../../lib/ensureAppUi";
import {
  galleryIconMap,
  readCachedGalleryIndex,
} from "../../lib/appGallery";
import {
  hostedAppIconSrc,
  hostedAppLetter,
  isTreeShellNativeApp,
} from "../../lib/hostedNavApps";
import { useLayoutStore } from "../../stores/layoutStore";
import { useTranslation } from "../../i18n/useTranslation";
import { AVATAR_CSS } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";
import { TREE_NEST_CN } from "../common/sidebarGroupBanner";
import {
  SIDE_GUIDE_ROW,
  SIDE_GUIDE_ROW_PAD_CN,
  TREE_GUIDE_NEST_CN,
} from "../common/treeGuide";
import { SidebarEntityRow } from "../common/SidebarEntityRow";
import { RemoteArtwork } from "../common/RemoteArtwork";

/** Pure filter: which installed apps have a local UI that can feed AppFrame. */
export function appsWithLocalUi(
  apps: AppDto[],
  uiById: ReadonlyMap<string, Pick<AppUiStatus, "versions" | "hidden">>,
): AppDto[] {
  return apps.filter((a) => {
    if (a.enabled === false) return false;
    if (isTreeShellNativeApp(a.id)) return false;
    if (a.ui_mode !== "webview" || a.builtin) return true;
    return appUiAllowsOpen(deriveHostedUiState(a, uiById.get(a.id) ?? null));
  });
}

/** Installed apps that belong under the Apps L1 nest (not Docs/Projects). */
export function appsForTreeLeaves(apps: AppDto[]): AppDto[] {
  return apps
    .filter(
      (a) =>
        a.enabled !== false &&
        !isTreeShellNativeApp(a.id) &&
        !a.builtin,
    )
    .slice()
    .sort(
      (a, b) =>
        a.nav_order - b.nav_order ||
        (a.nav_label || a.name || a.id).localeCompare(
          b.nav_label || b.name || b.id,
        ),
    );
}

export function AppsTreeLeaves({
  onBrowseGallery,
}: {
  onBrowseGallery: () => void;
}) {
  const { t } = useTranslation();
  const hostedAppId = useLayoutStore((s) => s.hostedAppId);
  const hostedAppsEpoch = useLayoutStore((s) => s.hostedAppsEpoch);

  const [apps, setApps] = useState<AppDto[]>(
    () => readCachedInstalledApps() ?? [],
  );
  const [localIcons, setLocalIcons] = useState<Record<string, string>>({});

  const galleryIcons = useMemo(
    () => galleryIconMap(readCachedGalleryIndex()),
    [hostedAppsEpoch],
  );

  useEffect(() => {
    let cancelled = false;
    void listApps()
      .then((next) => {
        if (!cancelled) setApps(next);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [hostedAppsEpoch]);

  const leaves = useMemo(() => appsForTreeLeaves(apps), [apps]);
  const leafIdsKey = leaves.map((a) => a.id).join("|");

  useEffect(() => {
    let cancelled = false;
    void Promise.all(
      leaves.map(async (a) => {
        const url = await fetchHostedAppIconDataUrl(a.id).catch(() => null);
        return url ? ([a.id, url] as const) : null;
      }),
    ).then((pairs) => {
      if (cancelled) return;
      const next: Record<string, string> = {};
      for (const p of pairs) {
        if (p) next[p[0]] = p[1];
      }
      setLocalIcons(next);
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [leafIdsKey]);

  return (
    <div
      className={cn(TREE_NEST_CN, TREE_GUIDE_NEST_CN)}
      data-testid="tree-apps-leaves"
    >
      {leaves.map((app) => {
        const iconSrc = hostedAppIconSrc(app, galleryIcons, localIcons);
        const label = app.nav_label || app.name || app.id;
        return (
          <SidebarEntityRow
            key={app.id}
            /** Under the L1 `Apps` rail; `pl-4` so the turn clears the avatar. */
            guide={SIDE_GUIDE_ROW}
            className={SIDE_GUIDE_ROW_PAD_CN}
            testId={`tree-app-leaf-${app.id}`}
            selected={hostedAppId === app.id}
            title={label}
            avatar={
              <span
                className="flex shrink-0 items-center justify-center overflow-hidden rounded-md bg-black/[0.06] text-11 font-semibold text-text-tertiary dark:bg-white/10"
                style={{
                  width: AVATAR_CSS,
                  height: AVATAR_CSS,
                }}
              >
                {iconSrc ? (
                  <RemoteArtwork
                    src={iconSrc}
                    className="h-full w-full object-cover"
                    fallback={<span>{hostedAppLetter(app)}</span>}
                  />
                ) : (
                  <span>{hostedAppLetter(app)}</span>
                )}
              </span>
            }
            onClick={() => {
              void openHostedAppGuarded(app);
            }}
          />
        );
      })}

      {leaves.length === 0 && (
        <div className="px-2 py-2 text-11 text-text-tertiary">
          {t("extensions.installedEmpty")}
        </div>
      )}

      <SidebarEntityRow
        guide={SIDE_GUIDE_ROW}
        className={SIDE_GUIDE_ROW_PAD_CN}
        testId="tree-apps-browse-gallery"
        avatar={
          <span
            className="flex shrink-0 items-center justify-center rounded-md bg-black/[0.06] text-text-tertiary dark:bg-white/10"
            style={{
              width: AVATAR_CSS,
              height: AVATAR_CSS,
            }}
          >
            <PackagePlus className="h-3.5 w-3.5" />
          </span>
        }
        title={t("extensions.browseGallery")}
        meta={t("extensions.browseGalleryHint")}
        onClick={onBrowseGallery}
      />
    </div>
  );
}
