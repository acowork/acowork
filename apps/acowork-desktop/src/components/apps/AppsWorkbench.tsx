/**
 * Apps workbench — Home tab + keep-alive app tabs (one iframe per app).
 *
 * Mounted for both `extensions` and `app` nav views so opening an app does
 * not unmount the home shelves; CSS hide keeps Wasm sessions alive when the
 * user flips to chat/docs or back to Home.
 */
import { useEffect, useMemo, useState } from "react";
import { cn } from "../../lib/utils";
import { CAPSULE_PANE_CN } from "../common/capsule";
import { ExtensionsView } from "../../views/ExtensionsView";
import { HostedAppCanvas } from "./HostedAppCanvas";
import { AppsTabBar } from "./AppsTabBar";
import { listApps, readCachedInstalledApps, type AppDto } from "../../lib/apps-api";
import { fetchHostedAppIconDataUrl } from "../../lib/appUiCache";
import { galleryIconMap, readCachedGalleryIndex } from "../../lib/appGallery";
import { useHostedAppDocumentStore } from "../../stores/hostedAppDocumentStore";
import { useLayoutStore } from "../../stores/layoutStore";

export function AppsWorkbench({
  /** Which workbench surface the shell wants — Home vs focused app iframe. */
  surface,
}: {
  surface: "home" | "app";
}) {
  const hostedAppId = useLayoutStore((s) => s.hostedAppId);
  const aliveHostedAppIds = useLayoutStore((s) => s.aliveHostedAppIds);
  const hostedAppsEpoch = useLayoutStore((s) => s.hostedAppsEpoch);
  const setHostedAppId = useLayoutStore((s) => s.setHostedAppId);
  const quitHostedApp = useLayoutStore((s) => s.quitHostedApp);
  const requestNavView = useLayoutStore((s) => s.requestNavView);
  const requestQuitHostedDoc = useHostedAppDocumentStore((s) => s.requestQuit);

  const [apps, setApps] = useState<AppDto[]>(() => readCachedInstalledApps() ?? []);
  const [localIcons, setLocalIcons] = useState<Record<string, string>>({});
  const galleryIcons = useMemo(() => galleryIconMap(readCachedGalleryIndex()), [hostedAppsEpoch]);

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
  }, [hostedAppsEpoch, aliveHostedAppIds.join("|")]);

  const openApps = useMemo(() => {
    const byId = new Map(apps.map((a) => [a.id, a]));
    return aliveHostedAppIds
      .map((id) => byId.get(id))
      .filter((a): a is AppDto => !!a);
  }, [apps, aliveHostedAppIds]);

  const openAppIdsKey = openApps.map((a) => a.id).join("|");
  useEffect(() => {
    let cancelled = false;
    void Promise.all(
      openApps.map(async (a) => {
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
    // openApps identity changes with DTO refresh; key is the stable id set.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openAppIdsKey]);

  // Shell `extensions` (or any non-app view) always shows Home; alive iframes
  // stay mounted underneath. Only `surface === "app"` focuses a tab.
  const homeActive = surface !== "app" || !hostedAppId;

  const selectHome = () => {
    setHostedAppId(null);
    requestNavView("extensions");
  };

  const selectApp = (appId: string) => {
    setHostedAppId(appId);
    requestNavView("app");
  };

  const closeApp = (appId: string) => {
    if (requestQuitHostedDoc(appId) === "ok") {
      quitHostedApp(appId);
    }
  };

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-chat-body">
      <AppsTabBar
        homeActive={homeActive}
        openApps={openApps}
        focusedAppId={hostedAppId}
        galleryIcons={galleryIcons}
        localIcons={localIcons}
        onSelectHome={selectHome}
        onSelectApp={selectApp}
        onCloseApp={closeApp}
      />
      <div className="relative min-h-0 min-w-0 flex-1 overflow-hidden">
        <div
          className={cn(
            "absolute inset-0",
            // Keep below TitleBar (z-20) — only order Home vs app iframes.
            homeActive ? "z-[1]" : "invisible pointer-events-none z-0",
          )}
          aria-hidden={!homeActive}
        >
          <ExtensionsView hideSidebar />
        </div>
        {openApps.map((app) => {
          const focused = !homeActive && hostedAppId === app.id;
          return (
            <div
              key={app.id}
              className={cn(
                CAPSULE_PANE_CN,
                "absolute inset-0 overflow-hidden",
                focused ? "z-[1]" : "invisible pointer-events-none z-0",
              )}
              aria-hidden={!focused}
            >
              <HostedAppCanvas app={app} />
            </div>
          );
        })}
        {!homeActive &&
          hostedAppId &&
          !openApps.some((a) => a.id === hostedAppId) && (
            <div className="flex h-full items-center justify-center text-xs text-text-tertiary">
              {`Opening ${hostedAppId}…`}
            </div>
          )}
      </div>
    </div>
  );
}
